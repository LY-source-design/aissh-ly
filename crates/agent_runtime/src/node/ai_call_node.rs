//! AiCallNode — ReAct 责任链的第二节点
//!
//! 职责：
//! 1. 富化消息（留白，暂未实现）
//! 2. 剪裁历史消息（留白，暂未实现）
//! 3. 调用 domain 业务层 runner.run_stream()，把返回的 stream 注入 ctx.inner_stream
//! 4. 路由到 UserFeedbackNode 做后处理

use std::sync::Arc;

use domain::agent::service::armory::runner::AgentEventStream;
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;

use crate::context::ReActContext;
use crate::request::ReActRequest;

pub struct AiCallNode {
    registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
}

impl AiCallNode {
    pub fn new(
        registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
        default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ReActRequest, ReActContext, AgentEventStream> for AiCallNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>> {
        self.default.clone()
    }
}

impl StrategyMapper<ReActRequest, ReActContext, AgentEventStream> for AiCallNode {
    fn get(
        &self,
        _parameter: &ReActRequest,
        _context: &ReActContext,
    ) -> Option<Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>> {
        // 路由到 UserFeedbackNode
        self.registry.get("userFeedbackNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ReActRequest, ReActContext, AgentEventStream> for AiCallNode {
    fn do_apply(&self, req: ReActRequest, mut ctx: ReActContext) -> AgentEventStream {
        tracing::info!(
            "[ReAct:AiCallNode] agent_id={} session_id={}",
            req.agent_id,
            req.session_id
        );

        // ===== 1. 富化消息（留白）=====
        // 富化逻辑：基于 req.message + 上下文（系统提示词、用户偏好、终端会话状态等）
        // 组装出最终的 LLM 输入消息，写入 ctx.enriched_message。
        // 当前直接使用 req.message 作为最终消息，未做任何富化。
        let final_message = req.message.clone();
        ctx.enriched_message = Some(final_message.clone());

        // ===== 2. 剪裁历史消息（留白）=====
        // 剪裁逻辑：从持久化存储加载会话历史，按 token 上限/相关性筛选，
        // 写入 ctx.pruned_history（Vec<String>）。
        // 当前留空，由 domain 层自行管理历史（runner 内部维护）。
        // ctx.pruned_history.push(...);

        // ===== 3. 调用 domain 业务层 run_stream =====
        // 把富化后的消息传给 runner，拿到 AgentEvent stream 注入 ctx.inner_stream
        let stream = ctx.runner.run_stream(
            &req.user_id,
            &req.session_id,
            req.terminal_session_id.as_deref(),
            final_message,
        );
        ctx.inner_stream = Some(stream);

        // ===== 4. 路由到 UserFeedbackNode（后处理 + 最终返回）=====
        self.router(req, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AiCallNode, ReActRequest, ReActContext, AgentEventStream);
