//! SequentialWorkflowRunner — 按顺序跑 sub_agents,上一个 output 传给下一个 input
//!
//! 事件:run() 头尾发 WorkflowStart / WorkflowComplete(无论成功失败都发 Complete,
//! 失败时 error 字段填上,便于前端感知工作流结束态)。

use std::sync::Arc;

use async_trait::async_trait;
use futures::SinkExt;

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

    async fn run_inner(&self, user_id: &str, session_id: &str, message: String) -> anyhow::Result<String> {
        let mut current_input = message;
        let mut last_output = String::new();

        for (i, agent) in self.sub_agents.iter().enumerate() {
            tracing::info!("[Sequential:{}] step {}/{}", self.name, i + 1, self.sub_agents.len());
            let output = agent.run(user_id, session_id, current_input.clone()).await?;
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
    async fn run(&self, user_id: &str, session_id: &str, message: String) -> anyhow::Result<String> {
        tracing::info!("[Sequential:{}] start, {} agents", self.name, self.sub_agents.len());

        // WorkflowStart
        let mut start_ev = AgentEvent::new(
            AgentEventKind::WorkflowStart, &self.name, user_id, session_id, 0,
        );
        start_ev.input = Some(message.clone());
        self.emit(start_ev).await;

        let result = self.run_inner(user_id, session_id, message).await;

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

    /// 流式入口(退化版):
    /// spawn task 调 run_inner,事件同时发 sink + 推 channel
    /// 注:当前实现只产出 WorkflowStart / WorkflowComplete 两个事件,
    /// sub_agent 内部的流式 chunk 不会逐个 forward(因为 sub_agent 是 dyn AgentRunner,
    /// 不能 clone 进 spawn task 同时调其 run_stream 真流式串联)
    /// 真流式串联需要在 sub_agent.run_stream 返回的 stream 上 stream::flatten —— 后续优化
    fn run_stream(
        &self,
        user_id: &str,
        session_id: &str,
        message: String,
    ) -> AgentEventStream {
        let this = self.clone();  // SequentialWorkflowRunner: Clone
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let (mut tx, rx) = futures::channel::mpsc::channel::<AgentEvent>(8);

        tokio::spawn(async move {
            // WorkflowStart → sink + tx
            let mut start = AgentEvent::new(
                AgentEventKind::WorkflowStart, &this.name, &user_id, &session_id, 0,
            );
            start.input = Some(message.clone());
            start.sequence = this.seq.next();
            this.sink.on_event(start.clone()).await;
            if tx.send(start).await.is_err() { return; }

            // 调 run_inner(同步等结果,事件本身在 run_inner 内不会发 sink,
            // 因为 run_inner 调 sub_agent.run() 会触发 EventAgent.emit)
            // 注:sub_agent 的 EventAgent.run() 内部仍会发 sink,
            // 但那些事件不会推到当前 tx(因为没有 sink 路径连到 tx)
            // —— 这是退化版的局限,真流式串联后续优化
            let result = this.run_inner(&user_id, &session_id, message).await;

            // WorkflowComplete → sink + tx
            let mut end = AgentEvent::new(
                AgentEventKind::WorkflowComplete, &this.name, &user_id, &session_id, 0,
            );
            match &result {
                Ok(o)  => end.output = Some(o.clone()),
                Err(e) => end.error  = Some(e.to_string()),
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

        // 注入 module 级统一 sink + 全局序列号,使 runner 能发 WorkflowStart/Complete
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
