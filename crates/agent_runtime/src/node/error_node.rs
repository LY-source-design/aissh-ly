//! ErrorNode — ReAct 责任链的异常终止处理节点（留白）
//!
//! 由 SessionHandleNode 收尾 task 在异常标记存在时经 NodeRegistry 真实调用
//! （不走同步链：router 执行完毕时异常标记尚未产生）。
//!
//! 当前最小语义（处理流程留白，仅脚手架）：
//! - `UpstreamStreamError`：客户端在流式循环中已收到上游 Error 事件（SSE "error"）
//!   → 不重复补发，空流（仅打日志），避免双 error 事件；
//! - `ClientDisconnected` / `StreamIdleTimeout`：补发一条 AgentEventKind::Error 事件，
//!   error = flag.reason_text()（ClientDisconnected 时客户端已不在，发送自然失败，无害）；
//! - `None`：不应到达（仅异常时被调用），空流。
//!
//! 后续扩展留白：告警通知、指标上报、补偿重试建议等。

use std::sync::Arc;

use domain::agent::service::armory::event::{AgentEvent, AgentEventKind};
use domain::agent::service::armory::runner::AgentEventStream;
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;
use futures::channel::mpsc;
use futures::SinkExt;

use crate::context::{AbnormalTermination, ReActContext};
use crate::request::ReActRequest;

pub struct ErrorNode {
    #[allow(unused)]
    registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
}

impl ErrorNode {
    pub fn new(
        registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
        default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ReActRequest, ReActContext, AgentEventStream> for ErrorNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>> {
        self.default.clone()
    }
}

impl StrategyMapper<ReActRequest, ReActContext, AgentEventStream> for ErrorNode {
    fn get(
        &self,
        _parameter: &ReActRequest,
        _context: &ReActContext,
    ) -> Option<Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>> {
        // 终止节点：无下一个节点（"直接返回"）
        None
    }
}

impl MultiThreadStrategyRouter<ReActRequest, ReActContext, AgentEventStream> for ErrorNode {
    fn do_apply(&self, req: ReActRequest, ctx: ReActContext) -> AgentEventStream {
        // SessionHandleNode 注入的同一单元格（经 with_abnormal_termination 克隆）
        let flag = ctx.abnormal_termination.lock().clone();
        let reason = match &flag {
            Some(t) => t.reason_text(),
            None => "未知异常终止".to_string(),
        };
        tracing::warn!(
            "[ReAct:ErrorNode] 异常终止处理,session_id={}: {}",
            req.session_id,
            reason
        );

        // 是否补发 Error 事件：上游错误已由流式循环转发给客户端，不重复补发
        let need_resend = !matches!(
            flag,
            Some(AbnormalTermination::UpstreamStreamError { .. }) | None
        );

        let (mut tx, rx) = mpsc::channel::<AgentEvent>(1);
        if need_resend {
            let agent_id = req.agent_id.clone();
            let user_id = req.user_id.clone();
            let session_id = req.session_id.clone();
            tokio::spawn(async move {
                let mut err = AgentEvent::new(
                    AgentEventKind::Error,
                    &agent_id,
                    &user_id,
                    &session_id,
                    0,
                );
                err.error = Some(reason);
                let _ = tx.send(err).await;
            });
        }
        Box::pin(rx)
    }
}

impl_strategy_handler_for_multi_thread_router!(ErrorNode, ReActRequest, ReActContext, AgentEventStream);
