//! UserFeedbackNode — ReAct 责任链的终节点
//!
//! 职责：从 ctx.inner_stream 取出原始事件流，做后处理（留白，暂未实现），
//! 返回给上层（trigger SSE 层）。

use std::sync::Arc;

use domain::agent::service::armory::event::AgentEvent;
use domain::agent::service::armory::runner::AgentEventStream;
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;

use crate::context::ReActContext;
use crate::request::ReActRequest;

pub struct UserFeedbackNode {
    #[allow(unused)]
    registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
}

impl UserFeedbackNode {
    pub fn new(
        registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
        default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ReActRequest, ReActContext, AgentEventStream> for UserFeedbackNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>> {
        self.default.clone()
    }
}

impl StrategyMapper<ReActRequest, ReActContext, AgentEventStream> for UserFeedbackNode {
    fn get(
        &self,
        _parameter: &ReActRequest,
        _context: &ReActContext,
    ) -> Option<Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>> {
        // 终止节点：无下一个节点
        None
    }
}

impl MultiThreadStrategyRouter<ReActRequest, ReActContext, AgentEventStream> for UserFeedbackNode {
    fn do_apply(&self, _req: ReActRequest, mut ctx: ReActContext) -> AgentEventStream {
        tracing::info!("[ReAct:UserFeedbackNode] 后处理输出流");

        // 取出 AiCallNode 注入的 inner_stream
        let inner = ctx.inner_stream.take().unwrap_or_else(|| {
            // 兜底：AiCallNode 未注入 stream，返回空 stream
            Box::pin(futures::stream::empty::<AgentEvent>())
        });

        // ===== 后处理逻辑（留白）=====
        // 可在此对 inner stream 做 map/chain/filter：
        // - 把 StreamChunk 合并/拆分
        // - 注入自定义事件（如 "userFeedback" 标记）
        // - 持久化到 RecordingSink/DB
        // 当前直接返回 inner stream（不处理）

        inner
    }
}

impl_strategy_handler_for_multi_thread_router!(UserFeedbackNode, ReActRequest, ReActContext, AgentEventStream);
