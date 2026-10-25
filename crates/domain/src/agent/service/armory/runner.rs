//! AgentRunner — Domain 层的 Agent 统一接口
//!
//! 实现者：
//! - EventAgent(event/agent_decorator.rs) — 装饰 rig 原生 Agent,产出事件流
//! - SequentialWorkflowRunner / LoopWorkflowRunner / ParallelWorkflowRunner — 工作流 runners
//!
//! 两个方法:
//! - run():非流式,传 message → 等完整 String 返回
//! - run_stream():流式,返回 AgentEvent 的 stream,逐个 yield 事件
//!
//! 调用方根据 streaming flag 一个 if 选择调哪个:
//!   if streaming { runner.run_stream(...) } else { runner.run(...).await }
//!
//! 事件下沉不在本层:实现者只负责产出 AgentEvent 流(sequence=0 占位),
//! 序列号分配与 sink 下沉由 runtime 层 SinkService 在消费侧统一处理。
//! trait 不带默认实现 —— 每个 AgentRunner 实现者必须明确写 run_stream。

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use futures::{SinkExt, Stream, StreamExt};

use crate::agent::service::armory::event::types::{AgentEvent, AgentEventKind, AgentKind};
use crate::agent::service::context::ContextMessage;

/// 流式 run 返回的事件 stream 类型(所有权的 'static stream)
pub type AgentEventStream = Pin<Box<dyn Stream<Item = AgentEvent> + Send>>;

/// Domain 层统一 Agent 运行接口
#[async_trait]
pub trait AgentRunner: Send + Sync {
    /// 非流式入口:传 message,等完整 String 返回
    ///
    /// terminal_session_id:SSH 终端会话 ID(对齐 Java ChatRequestDTO.terminalSessionId),
    /// 由 HTTP 层从请求 DTO 传入,经 case 层透传到 agent 执行期。当前仅传导,实际
    /// 绑定到 SSH 工具的逻辑(Java AiCallNode.setCurrentTerminalSession)属 case 层,
    /// 后续实现。
    async fn run(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> anyhow::Result<String>;

    /// 流式入口:传 message,返回事件 stream(逐个 yield AgentEvent)
    /// 实现者需在 spawn task 里同步发 sink + 推 mpsc channel 给上层
    fn run_stream(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> AgentEventStream;

    /// 带历史消息的流式入口 — 在 prompt 前注入剪裁后的会话历史。
    ///
    /// 为"上下文压缩/会话历史自管"预留的官方入口:调用方把持久化存储里
    /// 加载并剪裁后的活动窗口作为 `history` 传入,经 rig 的
    /// [`AgentRunner::history`](rig::agent::AgentRunner::history) 注入,
    /// 显式 history 一旦传入即完全 bypass rig 原生记忆系统(不 load 不 save)。
    ///
    /// 默认实现忽略 history 退化为 `run_stream`,保证 workflow runner 等
    /// 不需要外部历史的实现者零改动;只有真正调 rig 的 `EventAgent` override
    /// 此方法才会把 history 映射为 `rig::completion::Message` 并经 `.history()` 喂给 rig。
    fn run_stream_with_history(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
        history: &[ContextMessage],
    ) -> AgentEventStream {
        let _ = history;
        self.run_stream(user_id, session_id, terminal_session_id, message)
    }
}

/// Agent 入口 — 可能是单个 Agent 或一个 Workflow
#[derive(Clone)]
pub enum AgentEntry {
    /// 单个 Agent(EventAgent 装饰后的 rig Agent)
    Single(Arc<dyn AgentRunner>),
    /// 子 Workflow
    Workflow(Arc<dyn AgentRunner>),
}

/// 黑盒消费事件流:收集执行输出(StepComplete/WorkflowComplete 的 output),
/// 遇到 Error 事件转为 Err。不产出 sink 事件——子代理内部过程黑盒化,
/// 后续需要可见性时在此处/派发工具处扩展。
pub async fn collect_stream_output(mut stream: AgentEventStream) -> anyhow::Result<String> {
    let mut output = String::new();
    while let Some(ev) = stream.next().await {
        match ev.kind {
            AgentEventKind::StepComplete | AgentEventKind::WorkflowComplete => {
                if let Some(o) = ev.output {
                    output = o;
                }
            }
            AgentEventKind::Error => {
                anyhow::bail!(ev.error.unwrap_or_else(|| "agent 执行失败".to_string()));
            }
            _ => {}
        }
    }
    Ok(output)
}

/// 派发标记: 子代理事件打标字段(只填充缺失字段, 不覆盖深层派发已有标记 —— D4)
#[derive(Debug, Clone)]
pub struct SubAgentMark {
    /// 派发批次 id(派发工具生成, 一次工具调用一个)
    pub dispatch_id: String,
    /// 直接父级 agent 名
    pub parent_agent_name: String,
    /// 批量/计划内的子任务 id; 单派发为 None
    pub task_id: Option<String>,
}

/// 子代理事件流转发消费 —— 替代 collect_stream_output 在派发路径的角色:
/// 每条事件先 enrich(agent_kind=Sub + dispatch_id/parent/task_id),
/// 经 event_tx 转发进根事件流(seq 分配/sink 下沉/SSE 出口由既有链路
/// SinkService.attach → 控制器自动完成),
/// 同时照常收集 StepComplete/WorkflowComplete 的 output、遇 Error 中止。
///
/// - `event_tx` 为 None 时退化为纯黑盒收集(兼容无注入场景);
/// - `forward_stream_chunks` 控制子代理流式文本是否透出(默认 false 降噪);
/// - 转发失败(根流已断/客户端断开)不阻断 output 收集 —— 工具结果仍正常返回给模型;
/// - enrich 只打标未打标事件(`dispatch_id.is_none()`), 嵌套派发时深层事件
///   已带自身归属, 不被上层覆盖(D4)。
pub async fn forward_stream_output(
    mut stream: AgentEventStream,
    event_tx: Option<futures::channel::mpsc::Sender<AgentEvent>>,
    mark: &SubAgentMark,
    forward_stream_chunks: bool,
) -> anyhow::Result<String> {
    let mut output = String::new();
    while let Some(mut ev) = stream.next().await {
        // enrich: 仅打标未打标事件(D4)
        if ev.dispatch_id.is_none() {
            ev.agent_kind = AgentKind::Sub;
            ev.dispatch_id = Some(mark.dispatch_id.clone());
            ev.parent_agent_name = Some(mark.parent_agent_name.clone());
            ev.task_id = mark.task_id.clone();
        }
        // 转发(流式文本默认丢弃, 见配置 forward-stream-chunks)
        let drop_chunk =
            matches!(ev.kind, AgentEventKind::StreamChunk) && !forward_stream_chunks;
        if !drop_chunk {
            if let Some(tx) = &event_tx {
                let mut tx = tx.clone();
                if tx.send(ev.clone()).await.is_err() {
                    // 根流已断(客户端断开): 停止转发, 继续收集 output
                }
            }
        }
        match ev.kind {
            AgentEventKind::StepComplete | AgentEventKind::WorkflowComplete => {
                if let Some(o) = ev.output {
                    output = o;
                }
            }
            AgentEventKind::Error => {
                anyhow::bail!(ev.error.unwrap_or_else(|| "agent 执行失败".to_string()));
            }
            _ => {}
        }
    }
    Ok(output)
}

#[async_trait]
impl AgentRunner for AgentEntry {
    async fn run(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> anyhow::Result<String> {
        match self {
            AgentEntry::Single(r) => r.run(user_id, session_id, terminal_session_id, message).await,
            AgentEntry::Workflow(r) => r.run(user_id, session_id, terminal_session_id, message).await,
        }
    }

    fn run_stream(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> AgentEventStream {
        match self {
            AgentEntry::Single(r) => r.run_stream(user_id, session_id, terminal_session_id, message),
            AgentEntry::Workflow(r) => r.run_stream(user_id, session_id, terminal_session_id, message),
        }
    }

    fn run_stream_with_history(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
        history: &[ContextMessage],
    ) -> AgentEventStream {
        match self {
            AgentEntry::Single(r) => r.run_stream_with_history(user_id, session_id, terminal_session_id, message, history),
            AgentEntry::Workflow(r) => r.run_stream_with_history(user_id, session_id, terminal_session_id, message, history),
        }
    }
}

// ============================================================================
// AgentRegistry
// ============================================================================

#[derive(Default)]
pub struct AgentRegistry {
    map: parking_lot::RwLock<HashMap<String, crate::agent::model::valobj::agent_register::AiAgentRegisterVO>>,
}

impl AgentRegistry {
    pub fn new() -> Self { Self { map: parking_lot::RwLock::new(HashMap::new()) } }
    pub fn register(&self, id: &str, vo: crate::agent::model::valobj::agent_register::AiAgentRegisterVO) { self.map.write().insert(id.to_string(), vo); }
    pub fn get(&self, id: &str) -> Option<crate::agent::model::valobj::agent_register::AiAgentRegisterVO> { self.map.read().get(id).cloned() }
    pub fn len(&self) -> usize { self.map.read().len() }
    pub fn is_empty(&self) -> bool { self.len() == 0 }

    /// 返回所有已注册 agent 的克隆快照
    pub fn list_all(&self) -> Vec<(String, crate::agent::model::valobj::agent_register::AiAgentRegisterVO)> {
        self.map.read().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: AgentEventKind) -> AgentEvent {
        AgentEvent::new(kind, "sub-agent", "u1", "s1", 0)
    }

    fn stream_of(events: Vec<AgentEvent>) -> AgentEventStream {
        Box::pin(futures::stream::iter(events))
    }

    fn mark() -> SubAgentMark {
        SubAgentMark {
            dispatch_id: "disp-1".to_string(),
            parent_agent_name: "root-agent".to_string(),
            task_id: Some("task-1".to_string()),
        }
    }

    /// enrich 未打标事件(D4)+ 收集 output + 转发进 tx
    #[test]
    fn forward_enriches_unmarked_events_and_collects_output() {
        let (tx, mut rx) = futures::channel::mpsc::channel::<AgentEvent>(128);
        let mut start = ev(AgentEventKind::StepStart);
        start.input = Some("子任务描述".to_string());
        let mut done = ev(AgentEventKind::StepComplete);
        done.output = Some("最终产出".to_string());

        let out = futures::executor::block_on(forward_stream_output(
            stream_of(vec![start, done]),
            Some(tx),
            &mark(),
            false,
        ))
        .expect("应成功");

        assert_eq!(out, "最终产出");

        let mut forwarded = Vec::new();
        while let Ok(e) = rx.try_recv() {
            forwarded.push(e);
        }
        assert_eq!(forwarded.len(), 2);
        for e in &forwarded {
            assert_eq!(e.agent_kind, AgentKind::Sub);
            assert_eq!(e.dispatch_id.as_deref(), Some("disp-1"));
            assert_eq!(e.parent_agent_name.as_deref(), Some("root-agent"));
            assert_eq!(e.task_id.as_deref(), Some("task-1"));
        }
    }

    /// D4: 深层(嵌套派发)事件已带标记, 不被上层覆盖
    #[test]
    fn forward_keeps_deep_markers() {
        let (tx, mut rx) = futures::channel::mpsc::channel::<AgentEvent>(128);
        let mut deep = ev(AgentEventKind::ToolCall);
        deep.dispatch_id = Some("deep-disp".to_string());
        deep.parent_agent_name = Some("mid-agent".to_string());
        deep.task_id = Some("deep-task".to_string());
        deep.tool_name = Some("read_file".to_string());

        futures::executor::block_on(forward_stream_output(
            stream_of(vec![deep]),
            Some(tx),
            &mark(),
            false,
        ))
        .expect("应成功");

        let got = rx.try_recv().ok().expect("应有 1 条转发事件");
        assert_eq!(got.dispatch_id.as_deref(), Some("deep-disp"));
        assert_eq!(got.parent_agent_name.as_deref(), Some("mid-agent"));
        assert_eq!(got.task_id.as_deref(), Some("deep-task"));
    }

    /// StreamChunk 默认不透出; 开启 forward_stream_chunks 后透出
    #[test]
    fn forward_stream_chunk_gating() {
        let m = mark();
        let mut chunk = ev(AgentEventKind::StreamChunk);
        chunk.content = Some("hello".to_string());

        let (tx, mut rx) = futures::channel::mpsc::channel::<AgentEvent>(128);
        futures::executor::block_on(forward_stream_output(
            stream_of(vec![chunk.clone()]),
            Some(tx),
            &m,
            false,
        ))
        .expect("应成功");
        assert!(
            rx.try_recv().is_err(),
            "默认应丢弃子代理流式文本"
        );

        let (tx, mut rx) = futures::channel::mpsc::channel::<AgentEvent>(128);
        futures::executor::block_on(forward_stream_output(
            stream_of(vec![chunk]),
            Some(tx),
            &m,
            true,
        ))
        .expect("应成功");
        assert!(
            rx.try_recv().is_ok(),
            "开启后应透出子代理流式文本"
        );
    }

    /// 子代理 Error 事件 → 中止并返回 Err
    #[test]
    fn forward_error_aborts_with_err() {
        let (tx, _rx) = futures::channel::mpsc::channel::<AgentEvent>(128);
        let mut err = ev(AgentEventKind::Error);
        err.error = Some("boom".to_string());

        let res = futures::executor::block_on(forward_stream_output(
            stream_of(vec![err]),
            Some(tx),
            &mark(),
            false,
        ));
        let msg = res.expect_err("应以 Err 中止").to_string();
        assert!(msg.contains("boom"), "实际错误: {msg}");
    }

    /// 根流已断(rx drop)不 panic, output 照常收集
    #[test]
    fn forward_tx_disconnected_still_collects_output() {
        let (tx, rx) = futures::channel::mpsc::channel::<AgentEvent>(128);
        drop(rx);
        let mut done = ev(AgentEventKind::StepComplete);
        done.output = Some("still-collected".to_string());

        let out = futures::executor::block_on(forward_stream_output(
            stream_of(vec![done]),
            Some(tx),
            &mark(),
            false,
        ))
        .expect("tx 断开不应影响收集");
        assert_eq!(out, "still-collected");
    }

    /// event_tx 为 None 时退化为纯黑盒收集
    #[test]
    fn forward_without_tx_degrades_to_blackbox() {
        let mut done = ev(AgentEventKind::StepComplete);
        done.output = Some("bb".to_string());

        let out = futures::executor::block_on(forward_stream_output(
            stream_of(vec![done]),
            None,
            &mark(),
            false,
        ))
        .expect("应成功");
        assert_eq!(out, "bb");
    }
}
