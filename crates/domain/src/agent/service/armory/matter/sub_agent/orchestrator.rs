//! sub_agent/orchestrator — 批量任务 DAG 分层并行执行器
//!
//! 对应设计文档 .trae/documents/sub-agent-dispatch-design.md 第 3.2 节。
//! 父 agent 一次性给出带依赖的任务列表,由本执行器:
//! 1. Kahn 算法按 depends-on 分层;
//! 2. 层内 FuturesUnordered 并行派发到各子 agent runner(EventAgent),
//!    默认走 run_stream 黑盒消费(collect_stream_output);传入 DispatchEvents
//!    时改走 forward_stream_output,子代理事件透出进根事件流(task_id 归组);
//! 3. 下游任务 prompt 注入上游 output("[Previous output of task {id}]: ...");
//! 4. 环依赖/未知 agent/空任务 → anyhow::Err(由工具层转为 success=false 结构化输出)。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::channel::mpsc::Sender;
use futures::stream::{FuturesUnordered, StreamExt};
use serde::Deserialize;

use super::SubAgentDispatchService;
use crate::agent::service::armory::event::AgentEvent;
use crate::agent::service::armory::runner::{
    SubAgentMark, collect_stream_output, forward_stream_output,
};

/// 计划中的单个任务(对应 JSON `{id, agent, task, dependsOn?}`)
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanTask {
    /// 任务唯一标识(结果聚合与依赖引用用)
    pub id: String,
    /// 执行该任务的子 agent 名
    pub agent: String,
    /// 任务内容(派发给子 agent 的 prompt)
    pub task: String,
    /// 依赖的上游任务 id 列表(默认空)
    #[serde(default, rename = "dependsOn")]
    pub depends_on: Vec<String>,
}

/// 子代理事件透出上下文(设计文档 5.4.3,由 dispatch_batch/dispatch_dynamic_plan 生成)
///
/// `event_tx` 为 None 时退化为纯黑盒收集(execute 旧行为);否则层内每个 task 的
/// run_stream 改走 forward_stream_output,mark 共享 dispatch_id、
/// task_id = Some(task.id) 供客户端按子任务归组。
#[derive(Debug, Clone)]
pub struct DispatchEvents {
    /// 根 agent 事件流发送端
    pub event_tx: Option<Sender<AgentEvent>>,
    /// 父 agent 名(写入子代理事件的 parent_agent_name)
    pub parent_agent_name: String,
    /// 派发批次 id(一次派发工具调用一个)
    pub dispatch_id: String,
    /// 子代理流式文本是否透出(默认 false 降噪)
    pub forward_stream_chunks: bool,
}

/// 动态编排执行器 — 每个父 agent 一份(持有 agent_id + service)
pub struct DynamicAgentOrchestrator {
    service: Arc<SubAgentDispatchService>,
    agent_id: String,
}

impl DynamicAgentOrchestrator {
    pub fn new(service: Arc<SubAgentDispatchService>, agent_id: impl Into<String>) -> Self {
        Self {
            service,
            agent_id: agent_id.into(),
        }
    }

    /// DAG 执行入口:返回聚合后的 Markdown 文本(每任务一段,含成功/失败标记)
    ///
    /// 失败场景(均返回 Err):
    /// - 任务列表为空;
    /// - 任务 id 重复 / 引用不存在的 agent / 悬空 depends-on / 环依赖;
    /// - 单个子 agent runner 执行失败( Err 信息聚合进对应任务段落 )。
    ///
    /// `terminal_session_id`: 透传给子 agent 的 SSH 终端会话标识(无则为 None),
    /// 使子 agent 内的 executeCommand 能拿到真实会话。
    ///
    /// 黑盒模式(无事件透出):等价改造前行为,子代理内部过程不产 sink 事件。
    pub async fn execute(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        tasks: Vec<PlanTask>,
    ) -> anyhow::Result<String> {
        self.execute_with_events(user_id, session_id, terminal_session_id, tasks, None)
            .await
    }

    /// DAG 执行入口(事件透出版,设计文档 5.4.3)
    ///
    /// `events` 为 Some 且 `event_tx` 非空时:层内每个 task 的 run_stream 走
    /// forward_stream_output 转发进根事件流(mark 共享 dispatch_id,
    /// task_id = Some(task.id) 归组,流式文本按 forward_stream_chunks 门控);
    /// 否则退化为 execute 的黑盒收集。派发生命周期事件
    /// (SubAgentStart/SubAgentComplete)由工具层负责,orchestrator 只转发任务事件。
    pub async fn execute_with_events(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        tasks: Vec<PlanTask>,
        events: Option<DispatchEvents>,
    ) -> anyhow::Result<String> {
        if tasks.is_empty() {
            anyhow::bail!("任务列表为空");
        }

        // 1. 前置校验:id 唯一 + agent 可解析 + depends_on 引用存在
        let mut id_set: HashSet<&str> = HashSet::new();
        for t in &tasks {
            if t.id.trim().is_empty() {
                anyhow::bail!("存在空白任务 id");
            }
            if !id_set.insert(t.id.as_str()) {
                anyhow::bail!("任务 id 重复: {}", t.id);
            }
            if self
                .service
                .catalog()
                .get(&self.agent_id, &t.agent)
                .is_none()
            {
                anyhow::bail!("任务 {} 引用了不存在的 agent: {}", t.id, t.agent);
            }
            for dep in &t.depends_on {
                if !tasks.iter().any(|t2| &t2.id == dep) {
                    anyhow::bail!("任务 {} 的依赖 {} 不存在(悬空依赖)", t.id, dep);
                }
            }
        }

        // 2. Kahn 分层:层内任务并行,层间串行
        //    remaining: 尚未就绪的任务索引集合
        let mut remaining: HashSet<usize> = (0..tasks.len()).collect();
        //    outputs: 已完成任务的 id → output
        let mut outputs: HashMap<String, String> = HashMap::new();
        //    layers: 每层的任务索引列表
        let mut layers: Vec<Vec<usize>> = Vec::new();

        while !remaining.is_empty() {
            // 本层:依赖全部已完成(不在 remaining)的任务
            let current: Vec<usize> = remaining
                .iter()
                .copied()
                .filter(|&i| {
                    tasks[i]
                        .depends_on
                        .iter()
                        .all(|dep| !remaining.contains(&index_of(&tasks, dep)))
                })
                .collect();

            if current.is_empty() {
                // 剩余任务互相依赖且无就绪项 → 环依赖
                let names: Vec<&str> = remaining.iter().map(|&i| tasks[i].id.as_str()).collect();
                anyhow::bail!("检测到环依赖,涉及任务: {:?}", names);
            }

            for &i in &current {
                remaining.remove(&i);
            }
            layers.push(current);
        }

        // 3. 逐层执行:层内 FuturesUnordered 并行
        //    events 透出上下文(Option<Arc> 便于 clone 进各 task future)
        let events = events.map(Arc::new);
        for layer in &layers {
            let mut futs = FuturesUnordered::new();
            for &i in layer {
                let task = &tasks[i];
                let runner = self
                    .service
                    .catalog()
                    .get(&self.agent_id, &task.agent)
                    .expect("前置校验已确认 agent 存在");
                // 下游任务注入上游 output 上下文
                let prompt = build_task_prompt(task, &outputs);
                let events = events.clone();
                futs.push(async move {
                    // 透出模式:forward_stream_output 转发(task_id 归组);
                    // 否则黑盒收集(collect_stream_output),不产 sink 事件
                    let result = match events.as_deref() {
                        Some(ev) if ev.event_tx.is_some() => {
                            forward_stream_output(
                                runner.run_stream(
                                    user_id,
                                    session_id,
                                    terminal_session_id,
                                    prompt,
                                ),
                                ev.event_tx.clone(),
                                &SubAgentMark {
                                    dispatch_id: ev.dispatch_id.clone(),
                                    parent_agent_name: ev.parent_agent_name.clone(),
                                    task_id: Some(task.id.clone()),
                                },
                                ev.forward_stream_chunks,
                            )
                            .await
                        }
                        _ => {
                            collect_stream_output(runner.run_stream(
                                user_id,
                                session_id,
                                terminal_session_id,
                                prompt,
                            ))
                            .await
                        }
                    };
                    (task.id.clone(), task.agent.clone(), result)
                });
            }
            while let Some((id, agent, result)) = futs.next().await {
                match result {
                    Ok(output) => {
                        outputs.insert(id, output);
                    }
                    Err(e) => {
                        tracing::warn!("[orchestrator] 任务 {} (agent={}) 执行失败: {}", id, agent, e);
                        // 单任务失败不阻断其他并行任务,标记为失败文本继续下层层级
                        outputs.insert(id, format!("[任务执行失败] {e}"));
                    }
                }
            }
        }

        // 4. 聚合输出(按原始任务顺序,便于父 agent 阅读)
        let mut report = String::new();
        for t in &tasks {
            let output = outputs.get(&t.id).cloned().unwrap_or_default();
            let status = if output.starts_with("[任务执行失败]") {
                "failed"
            } else {
                "ok"
            };
            report.push_str(&format!(
                "## Task {} (agent: {}, status: {})\n{}\n\n",
                t.id, t.agent, status, output
            ));
        }
        Ok(report)
    }
}

/// 查任务 id 对应索引(调用方保证 id 存在)
fn index_of(tasks: &[PlanTask], id: &str) -> usize {
    tasks
        .iter()
        .position(|t| t.id == id)
        .expect("依赖 id 已由前置校验确认存在")
}

/// 构造派发给子 agent 的 prompt:无依赖时原样;有依赖时前置上游 output 块
fn build_task_prompt(task: &PlanTask, outputs: &HashMap<String, String>) -> String {
    if task.depends_on.is_empty() {
        return task.task.clone();
    }
    let mut prompt = String::new();
    for dep in &task.depends_on {
        if let Some(out) = outputs.get(dep) {
            prompt.push_str(&format!("[Previous output of task {dep}]: {out}\n"));
        }
    }
    prompt.push_str(&format!("\n请基于以上上游结果完成你的任务:\n{}", task.task));
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::service::armory::event::types::{AgentEvent, AgentEventKind, AgentKind};
    use crate::agent::service::armory::runner::{AgentEventStream, AgentRunner};
    use async_trait::async_trait;
    use parking_lot::Mutex;

    /// 记录收到的 message 并回显的 mock runner
    ///
    /// 黑盒消费模式(orchestrator 走 run_stream + collect_stream_output):
    /// run_stream 记录 message 并 yield 带 output 的 StepComplete;run() 保留
    /// 不被调用,仅为满足 trait。
    struct MockRunner {
        received: Mutex<Vec<String>>,
    }

    impl MockRunner {
        fn new() -> Self {
            Self {
                received: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl AgentRunner for MockRunner {
        async fn run(
            &self,
            _user_id: &str,
            _session_id: &str,
            _terminal_session_id: Option<&str>,
            _message: String,
        ) -> anyhow::Result<String> {
            unreachable!("黑盒消费模式下不应调用 run()")
        }

        fn run_stream(
            &self,
            user_id: &str,
            session_id: &str,
            _terminal_session_id: Option<&str>,
            message: String,
        ) -> AgentEventStream {
            self.received.lock().push(message.clone());
            let mut ev = AgentEvent::new(
                AgentEventKind::StepComplete, "mock", user_id, session_id, 0,
            );
            ev.output = Some(format!("output-of({message})"));
            Box::pin(futures::stream::once(async move { ev }))
        }
    }

    fn task(id: &str, agent: &str, depends_on: &[&str]) -> PlanTask {
        PlanTask {
            id: id.to_string(),
            agent: agent.to_string(),
            task: format!("task-{id}"),
            depends_on: depends_on.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// 注册两个 mock agent,返回 service
    fn service_with_two_agents() -> (Arc<SubAgentDispatchService>, Arc<MockRunner>, Arc<MockRunner>) {
        let service = Arc::new(SubAgentDispatchService::new());
        let a = Arc::new(MockRunner::new());
        let b = Arc::new(MockRunner::new());
        service.catalog().register("app", "agentA", a.clone());
        service.catalog().register("app", "agentB", b.clone());
        (service, a, b)
    }

    #[test]
    fn cycle_dependency_returns_err() {
        let (service, _, _) = service_with_two_agents();
        let orch = DynamicAgentOrchestrator::new(service, "app");
        let err = futures::executor::block_on(orch.execute("u", "s", None, vec![
            task("t1", "agentA", &["t2"]),
            task("t2", "agentB", &["t1"]),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("环依赖"), "实际错误: {err}");
    }

    #[test]
    fn dangling_dependency_returns_err() {
        let (service, _, _) = service_with_two_agents();
        let orch = DynamicAgentOrchestrator::new(service, "app");
        let err = futures::executor::block_on(orch.execute("u", "s", None, vec![
            task("t1", "agentA", &[]),
            task("t2", "agentB", &["tX"]),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("悬空依赖"), "实际错误: {err}");
    }

    #[test]
    fn unknown_agent_returns_err() {
        let (service, _, _) = service_with_two_agents();
        let orch = DynamicAgentOrchestrator::new(service, "app");
        let err = futures::executor::block_on(orch.execute("u", "s", None, vec![
            task("t1", "ghost", &[]),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("不存在的 agent"), "实际错误: {err}");
    }

    #[test]
    fn empty_tasks_returns_err() {
        let (service, _, _) = service_with_two_agents();
        let orch = DynamicAgentOrchestrator::new(service, "app");
        let err = futures::executor::block_on(orch.execute("u", "s", None, vec![])).unwrap_err();
        assert!(err.to_string().contains("为空"), "实际错误: {err}");
    }

    #[test]
    fn layered_execution_injects_upstream_output() {
        let (service, a, b) = service_with_two_agents();
        let orch = DynamicAgentOrchestrator::new(service, "app");
        // t1/t2 无依赖(同层并行),t3 依赖两者(下一层)
        let report = futures::executor::block_on(orch.execute("u", "s", None, vec![
            task("t1", "agentA", &[]),
            task("t2", "agentB", &[]),
            task("t3", "agentA", &["t1", "t2"]),
        ]))
        .expect("执行应成功");

        // 三个任务全部执行
        assert_eq!(a.received.lock().len(), 2);
        assert_eq!(b.received.lock().len(), 1);

        // 聚合报告按原始任务顺序含三段,status 均为 ok
        assert!(report.contains("## Task t1 (agent: agentA, status: ok)"));
        assert!(report.contains("## Task t2 (agent: agentB, status: ok)"));
        assert!(report.contains("## Task t3 (agent: agentA, status: ok)"));
        let pos_t1 = report.find("## Task t1").unwrap();
        let pos_t2 = report.find("## Task t2").unwrap();
        let pos_t3 = report.find("## Task t3").unwrap();
        assert!(pos_t1 < pos_t2 && pos_t2 < pos_t3, "报告应按原始任务顺序聚合");

        // t3 收到的 prompt 注入了 t1/t2 的上游 output
        let t3_msg = &a.received.lock()[1];
        assert!(t3_msg.contains("[Previous output of task t1]: output-of(task-t1)"));
        assert!(t3_msg.contains("[Previous output of task t2]: output-of(task-t2)"));
        assert!(t3_msg.contains("task-t3"), "t3 自身任务描述应保留");
    }

    #[test]
    fn single_task_failure_does_not_block_others() {
        let service = Arc::new(SubAgentDispatchService::new());
        let ok_runner = Arc::new(MockRunner::new());
        // 永远失败的 runner
        struct FailingRunner;
        #[async_trait]
        impl AgentRunner for FailingRunner {
            async fn run(
                &self,
                _user_id: &str,
                _session_id: &str,
                _terminal_session_id: Option<&str>,
                _message: String,
            ) -> anyhow::Result<String> {
                unreachable!("黑盒消费模式下不应调用 run()")
            }
            fn run_stream(
                &self,
                user_id: &str,
                session_id: &str,
                _terminal_session_id: Option<&str>,
                _message: String,
            ) -> AgentEventStream {
                let mut ev = AgentEvent::new(
                    AgentEventKind::Error, "failing", user_id, session_id, 0,
                );
                ev.error = Some("模拟执行失败".to_string());
                Box::pin(futures::stream::once(async move { ev }))
            }
        }
        service.catalog().register("app", "okAgent", ok_runner.clone());
        service.catalog().register("app", "badAgent", Arc::new(FailingRunner));

        let orch = DynamicAgentOrchestrator::new(service, "app");
        let report = futures::executor::block_on(orch.execute("u", "s", None, vec![
            task("t1", "badAgent", &[]),
            task("t2", "okAgent", &[]),
        ]))
        .expect("单任务失败不阻断,整体应返回 Ok");

        assert!(report.contains("## Task t1 (agent: badAgent, status: failed)"));
        assert!(report.contains("[任务执行失败] 模拟执行失败"));
        assert!(report.contains("## Task t2 (agent: okAgent, status: ok)"));
        assert_eq!(ok_runner.received.lock().len(), 1, "正常任务应照常执行");
    }

    // ---- P2 事件透出(设计文档 5.4.3) ----

    /// 产出完整事件序列的 mock runner:StepStart → StreamChunk → ToolCall → StepComplete
    struct RichRunner;

    #[async_trait]
    impl AgentRunner for RichRunner {
        async fn run(
            &self,
            _user_id: &str,
            _session_id: &str,
            _terminal_session_id: Option<&str>,
            _message: String,
        ) -> anyhow::Result<String> {
            unreachable!("透出模式不应调用 run()")
        }

        fn run_stream(
            &self,
            user_id: &str,
            session_id: &str,
            _terminal_session_id: Option<&str>,
            message: String,
        ) -> AgentEventStream {
            let user_id = user_id.to_string();
            let session_id = session_id.to_string();
            let mut events = Vec::new();
            let mut start =
                AgentEvent::new(AgentEventKind::StepStart, "rich", &user_id, &session_id, 0);
            start.input = Some(message.clone());
            events.push(start);
            let mut chunk =
                AgentEvent::new(AgentEventKind::StreamChunk, "rich", &user_id, &session_id, 0);
            chunk.content = Some("chunk-text".to_string());
            events.push(chunk);
            let mut call =
                AgentEvent::new(AgentEventKind::ToolCall, "rich", &user_id, &session_id, 0);
            call.tool_name = Some("executeCommand".to_string());
            call.tool_args = Some("{}".to_string());
            events.push(call);
            let mut done =
                AgentEvent::new(AgentEventKind::StepComplete, "rich", &user_id, &session_id, 0);
            done.output = Some(format!("output-of({message})"));
            events.push(done);
            Box::pin(futures::stream::iter(events))
        }
    }

    /// 关闭接收端并同步取空(测试用)
    fn drain(mut rx: futures::channel::mpsc::Receiver<AgentEvent>) -> Vec<AgentEvent> {
        rx.close();
        futures::executor::block_on(async {
            let mut v = Vec::new();
            while let Some(e) = rx.next().await {
                v.push(e);
            }
            v
        })
    }

    fn dispatch_events(
        tx: futures::channel::mpsc::Sender<AgentEvent>,
        forward_stream_chunks: bool,
    ) -> DispatchEvents {
        DispatchEvents {
            event_tx: Some(tx),
            parent_agent_name: "parent".to_string(),
            dispatch_id: "d-1".to_string(),
            forward_stream_chunks,
        }
    }

    /// 透出模式:事件被 enrich(agent_kind=Sub + dispatch_id/parent/task_id),
    /// StreamChunk 按 forward_stream_chunks=false 门控丢弃
    #[test]
    fn forward_events_marks_task_id_and_drops_chunks() {
        let service = Arc::new(SubAgentDispatchService::new());
        service
            .catalog()
            .register("app", "rich", Arc::new(RichRunner));
        let orch = DynamicAgentOrchestrator::new(service, "app");
        let (tx, rx) = futures::channel::mpsc::channel::<AgentEvent>(128);

        let report = futures::executor::block_on(orch.execute_with_events(
            "u",
            "s",
            None,
            vec![task("t1", "rich", &[])],
            Some(dispatch_events(tx, false)),
        ))
        .expect("执行应成功");

        assert!(report.contains("## Task t1 (agent: rich, status: ok)"));
        let events = drain(rx);
        // StepStart + ToolCall + StepComplete 透出; StreamChunk 被门控丢弃
        assert_eq!(events.len(), 3, "StreamChunk 默认不透出,实际: {events:?}");
        for e in &events {
            assert_eq!(e.agent_kind, AgentKind::Sub, "透出事件应打 Sub 标");
            assert_eq!(e.dispatch_id.as_deref(), Some("d-1"));
            assert_eq!(e.parent_agent_name.as_deref(), Some("parent"));
            assert_eq!(e.task_id.as_deref(), Some("t1"), "task_id 应归组到子任务");
        }
        assert!(matches!(events[0].kind, AgentEventKind::StepStart));
        assert!(matches!(events[1].kind, AgentEventKind::ToolCall));
        assert!(matches!(events[2].kind, AgentEventKind::StepComplete));
    }

    /// forward_stream_chunks=true 时 StreamChunk 一并透出
    #[test]
    fn forward_stream_chunks_gate_on() {
        let service = Arc::new(SubAgentDispatchService::new());
        service
            .catalog()
            .register("app", "rich", Arc::new(RichRunner));
        let orch = DynamicAgentOrchestrator::new(service, "app");
        let (tx, rx) = futures::channel::mpsc::channel::<AgentEvent>(128);

        futures::executor::block_on(orch.execute_with_events(
            "u",
            "s",
            None,
            vec![task("t1", "rich", &[])],
            Some(dispatch_events(tx, true)),
        ))
        .expect("执行应成功");

        let events = drain(rx);
        assert_eq!(events.len(), 4, "开启后 StreamChunk 也应透出");
        assert!(events
            .iter()
            .any(|e| matches!(e.kind, AgentEventKind::StreamChunk)
                && e.content.as_deref() == Some("chunk-text")));
    }

    /// 并行两层任务:事件共享 dispatch_id、按各自 task_id 归组
    #[test]
    fn forward_events_shares_dispatch_id_across_tasks() {
        let service = Arc::new(SubAgentDispatchService::new());
        service
            .catalog()
            .register("app", "rich", Arc::new(RichRunner));
        let orch = DynamicAgentOrchestrator::new(service, "app");
        let (tx, rx) = futures::channel::mpsc::channel::<AgentEvent>(128);

        futures::executor::block_on(orch.execute_with_events(
            "u",
            "s",
            None,
            vec![
                task("t1", "rich", &[]),
                task("t2", "rich", &[]),
                task("t3", "rich", &["t1", "t2"]),
            ],
            Some(dispatch_events(tx, false)),
        ))
        .expect("执行应成功");

        let events = drain(rx);
        assert_eq!(events.len(), 9, "3 个任务 × 3 条透出事件(StepStart/ToolCall/StepComplete)");
        let ids: HashSet<&str> = events.iter().map(|e| e.task_id.as_deref().unwrap()).collect();
        assert_eq!(ids, HashSet::from(["t1", "t2", "t3"]));
        assert!(events.iter().all(|e| e.dispatch_id.as_deref() == Some("d-1")));
    }
}
