//! ParallelWorkflowRunner — 所有 sub_agents 并行跑,结果拼接
//!
//! 事件:run() 头尾发 WorkflowStart / WorkflowComplete(无论成功失败都发 Complete,
//! 失败时 error 字段填上,便于前端感知工作流结束态)。
//!
//! 错误传播(改动 B):任一 sub_agent 失败 → 整体返回 Err(与 Sequential 行为一致)。
//! partial output 仍带在错误信息里便于排查。前端能通过 WorkflowComplete.error 感知失败。

use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::{FuturesUnordered, StreamExt};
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
pub struct ParallelWorkflowRunner {
    name: String,
    sub_agents: Vec<AgentEntry>,
    sink: Arc<dyn AgentEventSink>,
    seq: Arc<EventSequence>,
}

impl ParallelWorkflowRunner {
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

    /// 执行并行 sub_agents,任一失败即返回 Err(带 partial output 便于排查)
    async fn run_inner(&self, user_id: &str, session_id: &str, terminal_session_id: Option<&str>, message: String) -> anyhow::Result<String> {
        let mut futs = FuturesUnordered::new();
        for (i, agent) in self.sub_agents.iter().enumerate() {
            let a = agent.clone();
            let msg = message.clone();
            let tid = terminal_session_id.map(|s| s.to_string());
            futs.push(async move { (i, a.run(user_id, session_id, tid.as_deref(), msg).await) });
        }

        let mut results: Vec<(usize, anyhow::Result<String>)> = Vec::new();
        while let Some(r) = futs.next().await {
            results.push(r);
        }
        results.sort_by_key(|(i, _)| *i);

        // 错误聚合:任一失败即 Err,partial output 仍带在错误信息里
        let mut outputs: Vec<String> = Vec::with_capacity(results.len());
        let mut first_err: Option<anyhow::Error> = None;
        for (i, r) in results {
            match r {
                Ok(text) => outputs.push(format!("[Agent {}]\n{}", i, text)),
                Err(e) => {
                    if first_err.is_none() { first_err = Some(e); }
                    outputs.push(format!("[Agent {} ERROR]", i));
                }
            }
        }
        let joined = outputs.join("\n\n");
        match first_err {
            Some(e) => Err(anyhow::anyhow!("parallel sub-agent failed: {e}\npartial:\n{joined}")),
            None    => Ok(joined),
        }
    }
}

#[async_trait]
impl AgentRunner for ParallelWorkflowRunner {
    async fn run(&self, user_id: &str, session_id: &str, terminal_session_id: Option<&str>, message: String) -> anyhow::Result<String> {
        tracing::info!("[Parallel:{}] start, {} agents", self.name, self.sub_agents.len());

        // WorkflowStart
        let mut start_ev = AgentEvent::new(
            AgentEventKind::WorkflowStart, &self.name, user_id, session_id, 0,
        );
        start_ev.input = Some(message.clone());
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

    /// 真流式并行:FuturesUnordered merge 所有 sub_agent.run_stream 的事件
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

            // 2. FuturesUnordered merge 所有 sub_agent 的 stream
            use futures::stream::FuturesUnordered;
            let mut stream_set = FuturesUnordered::new();
            for (i, agent) in this.sub_agents.iter().enumerate() {
                let stream = agent.run_stream(&user_id, &session_id, terminal_session_id.as_deref(), message.clone());
                stream_set.push(async move { (i, stream) });
            }

            // 逐个 sub_agent 消费其 run_stream,所有事件 forward
            let mut outputs: Vec<(usize, String)> = Vec::new();
            let mut first_error: Option<String> = None;
            let mut started = std::collections::HashSet::new();

            while let Some((idx, sub_stream)) = stream_set.next().await {
                // 记录已开始的 sub_agent,防止重复
                if !started.insert(idx) { continue; }

                let mut sub_stream = Box::pin(sub_stream);
                while let Some(ev) = sub_stream.next().await {
                    if tx.send(ev.clone()).await.is_err() { return; }

                    // 跟踪 StepComplete 用来收集最终 output
                    if let AgentEventKind::StepComplete = &ev.kind {
                        if let Some(output) = &ev.output {
                            outputs.push((idx, output.clone()));
                        }
                    }
                    if let AgentEventKind::Error = &ev.kind {
                        if first_error.is_none() {
                            first_error = ev.error.clone();
                        }
                    }
                }
            }

            // 3. WorkflowComplete — 聚合所有 sub_agent output
            outputs.sort_by_key(|(i, _)| *i);
            let joined = outputs.iter()
                .map(|(i, o)| format!("[Agent {}]\n{}", i, o))
                .collect::<Vec<_>>()
                .join("\n\n");

            let mut end = AgentEvent::new(
                AgentEventKind::WorkflowComplete, &this.name, &user_id, &session_id, 0,
            );
            match first_error {
                Some(e) => end.error = Some(format!("parallel sub-agent failed: {}\npartial:\n{}", e, joined)),
                None    => end.output = Some(joined),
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

pub struct ParallelWorkflowNode {
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
}

impl ParallelWorkflowNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for ParallelWorkflowNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        self.default.clone()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for ParallelWorkflowNode {
    fn get(
        &self,
        _parameter: &ArmoryCommandEntity,
        _context: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        self.registry.get("agentWorkFlowNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for ParallelWorkflowNode {
    fn do_apply(
        &self,
        _cmd: ArmoryCommandEntity,
        mut ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - ParallelWorkflowNode");

        let wf = ctx.current_agent_workflow.clone()
            .expect("ParallelWorkflowNode: current_agent_workflow 未设置");

        let sub_agents = ctx.query_agent_list(&wf.sub_agents);

        // 注入 module 级统一 sink + 全局序列号,使 runner 能发 WorkflowStart/Complete
        let runner = ParallelWorkflowRunner::new(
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

impl_strategy_handler_for_multi_thread_router!(ParallelWorkflowNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
