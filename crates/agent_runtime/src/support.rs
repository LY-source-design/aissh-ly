//! AbstractAIAgentReActSupport — ReAct 责任链节点的抽象基类 trait
//!
//! 对应 Java AbstractAIAgentReActSupport，提供：
//! - 节点共享的 NodeRegistry 引用
//! - 默认终止 handler
//! - next() 通过注册表查找下一个节点
//!
//! ReActNodeBase 是该 trait 的一个标准实现，节点 struct 可直接持有它
//! 或自己实现该 trait。

use std::sync::Arc;

use domain::agent::service::armory::runner::AgentEventStream;
use domain::framework::chain_of_responsibility::{NodeRegistry, StrategyHandler};

use crate::context::ReActContext;
use crate::request::ReActRequest;

/// ReAct 责任链节点的抽象基类 trait
///
/// 节点实现此 trait 后，再实现 `StrategyRouter` + `MultiThreadStrategyRouter`，
/// 即可被 NodeRegistry 注册并参与责任链路由。
pub trait AbstractAIAgentReActSupport: Send + Sync {
    /// 节点共享的注册表（用于查找下一个节点）
    fn registry(&self) -> &Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>;

    /// 默认终止处理器（中间节点通常返回 panic_handler）
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>;

    /// 查找下一个节点（默认实现：从注册表按名字查）
    fn next(&self, name: &str) -> Option<Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>> {
        // StrategyRouter 是 StrategyHandler 的子 trait，
        // 这里用 trait upcast 把 Arc<dyn StrategyRouter> 转为 Arc<dyn StrategyHandler>
        self.registry().get(name).map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

/// 标准基类：持 NodeRegistry + default handler
///
/// 节点 struct 可直接把此结构体作为字段嵌入，或参考其实现。
pub struct ReActNodeBase {
    pub registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    pub default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
}

impl ReActNodeBase {
    pub fn new(
        registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
        default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl AbstractAIAgentReActSupport for ReActNodeBase {
    fn registry(&self) -> &Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>> {
        &self.registry
    }

    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>> {
        self.default.clone()
    }
}
