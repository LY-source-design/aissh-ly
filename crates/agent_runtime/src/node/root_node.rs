//! RootNode — ReAct 责任链入口节点
//!
//! 职责：接收 ReActRequest + 空 ReActContext，做必要的初始化（占位），
//! 然后路由到下一个节点 AiCallNode。

use std::sync::Arc;

use domain::agent::service::armory::runner::AgentEventStream;
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;

use crate::context::ReActContext;
use crate::request::ReActRequest;

pub struct RootNode {
    registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
}

impl RootNode {
    pub fn new(
        registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
        default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ReActRequest, ReActContext, AgentEventStream> for RootNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>> {
        self.default.clone()
    }
}

impl StrategyMapper<ReActRequest, ReActContext, AgentEventStream> for RootNode {
    fn get(
        &self,
        _parameter: &ReActRequest,
        _context: &ReActContext,
    ) -> Option<Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>> {
        // 路由到 AiCallNode
        self.registry.get("aiCallNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ReActRequest, ReActContext, AgentEventStream> for RootNode {
    fn do_apply(&self, req: ReActRequest, mut ctx: ReActContext) -> AgentEventStream {
        tracing::info!(
            "[ReAct:RootNode] agent_id={} session_id={}",
            req.agent_id,
            req.session_id
        );

        // 初始化上下文数据占位：
        // - enriched_message / pruned_history 已由 ReActContext::new 置空
        // - history_message 初始化为空数组：AiCallNode 后续会把每个流式片段
        //   聚合成 HistoryMessage（role + message + tool_info）追加到此数组
        // - 留白：后续可在此注入运行期公共数据（如 trace_id、客户端版本、限流信息等）
        ctx.enriched_message = None;
        ctx.pruned_history.clear();
        ctx.history_message = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));

        // 路由到下一个节点（AiCallNode）
        self.router(req, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(RootNode, ReActRequest, ReActContext, AgentEventStream);
