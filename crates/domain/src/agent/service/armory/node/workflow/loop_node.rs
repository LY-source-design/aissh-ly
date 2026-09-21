//! LoopWorkflowRunner — 循环跑单个 sub_agent,直到输出包含 finish 或达 max_iterations
//!
//! 事件:run() 头尾发 WorkflowStart / WorkflowComplete(无论成功失败都发 Complete,
//! 失败时 error 字段填上,便于前端感知工作流结束态)。

use std::sync::Arc;

use async_trait::async_trait;
use futures::{SinkExt, StreamExt};

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::agent::service::armory::event::{AgentEventSink, EventSequence};
use crate::agent::service::armory::event::types::{AgentEvent, AgentEventKind};
use crate::agent::service::armory::factory::ArmoryDynamicContext;
use crate::agent::service::armory::runner::{AgentEntry, AgentRunner, AgentEventStream};
use crate::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use crate::impl_strategy_handler_for_multi_thread_router;

// ============================================================================
// Runner — 实际执行逻辑
// ============================================================================

#[derive(Clone)]
pub struct LoopWorkflowRunner {
    name: String,
    sub_agent: AgentEntry,
    max_iterations: u32,
    sink: Arc<dyn AgentEventSink>,
    seq: Arc<EventSequence>,
}

impl LoopWorkflowRunner {
    pub fn new(
        name: impl Into<String>,
        sub_agent: AgentEntry,
        max_iterations: u32,
        sink: Arc<dyn AgentEventSink>,
        seq: Arc<EventSequence>,
    ) -> Self {
        Self {
            name: name.into(),
            sub_agent,
            max_iterations: if max_iterations == 0 { 5 } else { max_iterations },
            sink,
            seq,
        }
    }

    async fn emit(&self, mut ev: AgentEvent) {
        ev.sequence = self.seq.next();
        self.sink.on_event(ev).await;
    }

    async fn run_inner(&self, user_id: &str, session_id: &str, terminal_session_id: Option<&str>, message: String) -> anyhow::Result<String> {
        let mut current_input = message;
        let mut last_output = String::new();

        for i in 0..self.max_iterations {
            tracing::info!("[Loop:{}] iteration {}", self.name, i + 1);
            let output = self.sub_agent.run(user_id, session_id, terminal_session_id, current_input.clone()).await?;
            last_output = output.clone();

            let lower = output.to_lowercase();
            if lower.contains("finish") || lower.contains("{\"action\":\"finish\"}") {
                tracing::info!("[Loop:{}] finish at iter {}", self.name, i + 1);
                let cleaned = output
                    .lines()
                    .filter(|line| !line.trim().to_lowercase().contains("finish"))
                    .collect::<Vec<_>>()
                    .join("\n");
                return Ok(cleaned);
            }
            current_input = output;
        }
        Ok(last_output)
    }
}

#[async_trait]
impl AgentRunner for LoopWorkflowRunner {
    async fn run(&self, user_id: &str, session_id: &str, terminal_session_id: Option<&str>, message: String) -> anyhow::Result<String> {
        tracing::info!("[Loop:{}] start, max={}", self.name, self.max_iterations);

        // WorkflowStart(把 max_iterations 带进 input,便于前端展示)
        let mut start_ev = AgentEvent::new(
            AgentEventKind::WorkflowStart, &self.name, user_id, session_id, 0,
        );
        start_ev.input = Some(format!("max_iterations={}\n{}", self.max_iterations, message));
        self.emit(start_ev).await;

        let result = self.run_inner(user_id, session_id, terminal_session_id, message).await;

        // WorkflowComplete(无论成功失败都发,error 字段填上)
        let mut end_ev = AgentEvent::new(
            AgentEventKind::WorkflowComplete, &self.name, user_id, session_id, 0,
        );
        match &result {
            Ok(o)  => end_ev.output = Some(o.clone()),
            Err(e) => end_ev.error  = Some(e.to_string()),
        }
        self.emit(end_ev).await;

        result
    }

    /// 真流式循环:每次迭代都调 run_stream,事件逐个 forward
    fn run_stream(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> AgentEventStream {
        let this = self.clone();
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let terminal_session_id = terminal_session_id.map(|s| s.to_string());
        let (mut tx, rx) = futures::channel::mpsc::channel::<AgentEvent>(256);

        tokio::spawn(async move {
            // 1. WorkflowStart
            let mut start = AgentEvent::new(
                AgentEventKind::WorkflowStart, &this.name, &user_id, &session_id, 0,
            );
            start.input = Some(format!("max_iterations={}\n{}", this.max_iterations, message));
            start.sequence = this.seq.next();
            this.sink.on_event(start.clone()).await;
            if tx.send(start).await.is_err() { return; }

            // 2. 循环跑 sub_agent.run_stream(),每次迭代事件全部 forward
            let mut current_input = message;
            let mut last_output = String::new();
            let mut first_error: Option<String> = None;
            let mut finished = false;

            for i in 0..this.max_iterations {
                tracing::info!("[Loop:{}] stream iteration {}", this.name, i + 1);

                let sub_stream = this.sub_agent.run_stream(&user_id, &session_id, terminal_session_id.as_deref(), current_input.clone());
                let mut sub_stream = Box::pin(sub_stream);

                while let Some(ev) = sub_stream.next().await {
                    if tx.send(ev.clone()).await.is_err() { return; }

                    if let AgentEventKind::StepComplete = &ev.kind {
                        if let Some(output) = &ev.output {
                            last_output = output.clone();
                            // 判断 finish 条件
                            let lower = output.to_lowercase();
                            if lower.contains("finish") || lower.contains("{\"action\":\"finish\"}") {
                                finished = true;
                            }
                        }
                    }
                    if let AgentEventKind::Error = &ev.kind {
                        if first_error.is_none() {
                            first_error = ev.error.clone();
                        }
                    }
                }

                // finish 或出错就退出循环
                if finished || first_error.is_some() { break; }

                current_input = last_output.clone();
            }

            // 3. WorkflowComplete
            let final_output = if finished {
                // 从 last_output 中清理掉 finish 标记
                last_output.lines()
                    .filter(|line| !line.trim().to_lowercase().contains("finish"))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                last_output
            };

            let mut end = AgentEvent::new(
                AgentEventKind::WorkflowComplete, &this.name, &user_id, &session_id, 0,
            );
            match first_error {
                Some(e) => end.error = Some(e),
                None    => end.output = Some(final_output),
            }
            end.sequence = this.seq.next();
            this.sink.on_event(end.clone()).await;
            let _ = tx.send(end).await;
        });

        Box::pin(rx)
    }
}

// ============================================================================
// Node — 责任链装配节点
// ============================================================================

pub struct LoopWorkflowNode {
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
}

impl LoopWorkflowNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for LoopWorkflowNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        self.default.clone()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for LoopWorkflowNode {
    fn get(
        &self,
        _parameter: &ArmoryCommandEntity,
        _context: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        // 循环 workflow 装配完后继续遍历剩余 workflows
        self.registry.get("agentWorkFlowNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for LoopWorkflowNode {
    fn do_apply(
        &self,
        _cmd: ArmoryCommandEntity,
        mut ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - LoopWorkflowNode");

        // 从 current_agent_workflow 读配置，构建 LoopWorkflowRunner
        let wf = ctx.current_agent_workflow.clone()
            .expect("LoopWorkflowNode: current_agent_workflow 未设置");

        let sub_agent_names = &wf.sub_agents;
        let sub_agent = ctx.query_agent_list(sub_agent_names)
            .into_iter()
            .next()
            .expect("Loop workflow 需要至少一个 sub_agent");

        let max_iterations = if wf.max_iterations == 0 { 5 } else { wf.max_iterations };

        // 注入 module 级统一 sink + 全局序列号,使 runner 能发 WorkflowStart/Complete
        let runner = LoopWorkflowRunner::new(
            wf.name.clone(),
            sub_agent,
            max_iterations,
            ctx.event_sink.clone(),
            ctx.event_sequence.clone(),
        );

        ctx.agent_group.insert(
            wf.name.clone(),
            AgentEntry::Workflow(Arc::new(runner)),
        );

        // 递增索引，继续下一个 workflow
        ctx.add_current_step_index();
        self.router(_cmd, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(LoopWorkflowNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
