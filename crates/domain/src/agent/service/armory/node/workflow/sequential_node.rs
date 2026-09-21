//! SequentialWorkflowRunner — 按顺序跑 sub_agents,上一个 output 传给下一个 input
//!
//! run_stream() 是**真正的流式串联**:逐个 sub_agent 调 run_stream(),
//! 把每个 AgentEvent 都 forward 到上层 channel(包括 ToolCall/ToolResult/StreamChunk 等)。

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
pub struct SequentialWorkflowRunner {
    name: String,
    sub_agents: Vec<AgentEntry>,
    sink: Arc<dyn AgentEventSink>,
    seq: Arc<EventSequence>,
}

impl SequentialWorkflowRunner {
    pub fn new(
        name: impl Into<String>,
        sub_agents: Vec<AgentEntry>,
        sink: Arc<dyn AgentEventSink>,
        seq: Arc<EventSequence>,
    ) -> Self {
        Self { name: name.into(), sub_agents, sink, seq }
    }

    async fn emit(&self, mut ev: AgentEvent) {
        ev.sequence = self.seq.next();
        self.sink.on_event(ev).await;
    }

    async fn run_inner(&self, user_id: &str, session_id: &str, terminal_session_id: Option<&str>, message: String) -> anyhow::Result<String> {
        let mut current_input = message;
        let mut last_output = String::new();

        for (i, agent) in self.sub_agents.iter().enumerate() {
            tracing::info!("[Sequential:{}] step {}/{}", self.name, i + 1, self.sub_agents.len());
            let output = agent.run(user_id, session_id, terminal_session_id, current_input.clone()).await?;
            last_output = output.clone();
            current_input = if i + 1 < self.sub_agents.len() {
                format!("{}\n\n[Previous output]:\n{}", current_input, output)
            } else {
                output
            };
        }
        Ok(last_output)
    }
}

#[async_trait]
impl AgentRunner for SequentialWorkflowRunner {
    async fn run(&self, user_id: &str, session_id: &str, terminal_session_id: Option<&str>, message: String) -> anyhow::Result<String> {
        tracing::info!("[Sequential:{}] start, {} agents", self.name, self.sub_agents.len());

        let mut start_ev = AgentEvent::new(
            AgentEventKind::WorkflowStart, &self.name, user_id, session_id, 0,
        );
        start_ev.input = Some(message.clone());
        self.emit(start_ev).await;

        let result = self.run_inner(user_id, session_id, terminal_session_id, message).await;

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

    /// 真流式串联:逐个 sub_agent 调 run_stream(),每个事件 forward 到上层 channel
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
            start.input = Some(message.clone());
            start.sequence = this.seq.next();
            this.sink.on_event(start.clone()).await;
            if tx.send(start).await.is_err() { return; }

            // 2. 逐个 sub_agent 跑 run_stream,把事件全部 forward
            let mut current_input = message;
            let mut last_output = String::new();
            let mut first_error: Option<String> = None;

            for (i, agent) in this.sub_agents.iter().enumerate() {
                tracing::info!("[Sequential:{}] stream step {}/{}", this.name, i + 1, this.sub_agents.len());

                let sub_stream = agent.run_stream(&user_id, &session_id, terminal_session_id.as_deref(), current_input.clone());
                let mut sub_stream = Box::pin(sub_stream);

                while let Some(ev) = sub_stream.next().await {
                    // 如果上层已 drop,中止
                    if tx.send(ev.clone()).await.is_err() { return; }

                    // 跟踪 StepComplete 的 output 传给下一个
                    if let AgentEventKind::StepComplete = &ev.kind {
                        if let Some(output) = &ev.output {
                            last_output = output.clone();
                        }
                    }
                    // 跟踪 Error
                    if let AgentEventKind::Error = &ev.kind {
                        if first_error.is_none() {
                            first_error = ev.error.clone();
                        }
                    }
                }

                // 用 sub_agent 的 StepComplete output 作为下一个的 input
                if i + 1 < this.sub_agents.len() {
                    current_input = format!("{}\n\n[Previous output]:\n{}", current_input, last_output);
                } else {
                    current_input = last_output.clone();
                }

                // 如果出错了就提前退出循环
                if first_error.is_some() { break; }
            }

            // 3. WorkflowComplete
            let mut end = AgentEvent::new(
                AgentEventKind::WorkflowComplete, &this.name, &user_id, &session_id, 0,
            );
            match first_error {
                Some(e) => end.error = Some(e),
                None    => end.output = Some(last_output),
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

pub struct SequentialWorkflowNode {
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
}

impl SequentialWorkflowNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for SequentialWorkflowNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        self.default.clone()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for SequentialWorkflowNode {
    fn get(
        &self,
        _parameter: &ArmoryCommandEntity,
        _context: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        self.registry.get("agentWorkFlowNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for SequentialWorkflowNode {
    fn do_apply(
        &self,
        _cmd: ArmoryCommandEntity,
        mut ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - SequentialWorkflowNode");

        let wf = ctx.current_agent_workflow.clone()
            .expect("SequentialWorkflowNode: current_agent_workflow 未设置");

        let sub_agents = ctx.query_agent_list(&wf.sub_agents);

        let runner = SequentialWorkflowRunner::new(
            wf.name.clone(),
            sub_agents,
            ctx.event_sink.clone(),
            ctx.event_sequence.clone(),
        );

        ctx.agent_group.insert(
            wf.name.clone(),
            AgentEntry::Workflow(Arc::new(runner)),
        );

        ctx.add_current_step_index();
        self.router(_cmd, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(SequentialWorkflowNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
