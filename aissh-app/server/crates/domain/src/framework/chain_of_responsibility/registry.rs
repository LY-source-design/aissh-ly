//! 节点注册表
//!
//! 解决责任链中节点循环引用的问题。
//! Java 版本中通过 `ApplicationContext.getBean(name)` 实现，
//! Rust 版本用 `HashMap<String, Arc<dyn StrategyRouter>>` 模拟。
//!
//! # 使用场景
//! ReAct 循环中 AiCallNode ↔ LoopDecisionNode 互相引用，
//! 直接用 `Arc<Node>` 会导致循环依赖。用 NodeRegistry + 名字查找即可解决。
//!
//! 内部用 RwLock 实现 Arc<NodeRegistry> 即可注册/查找节点（运行时可变性）。

use crate::framework::chain_of_responsibility::strategy_router::StrategyRouter;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;

/// 节点注册表
///
/// 一个 `HashMap<String, Arc<dyn StrategyRouter>>` 的简单封装，
/// 通过字符串名注册和查找路由节点。
/// 内部 RwLock 允许 Arc<NodeRegistry> 在运行时注册节点。
pub struct NodeRegistry<T, D, R> {
    routers: RwLock<HashMap<String, Arc<dyn StrategyRouter<T, D, R>>>>,
}

impl<T, D, R> NodeRegistry<T, D, R> {
    /// 创建空注册表
    pub fn new() -> Self {
        Self {
            routers: RwLock::new(HashMap::new()),
        }
    }

    /// 注册一个具体类型的路由节点
    pub fn register<H>(&self, name: impl Into<String>, handler: Arc<H>)
    where
        H: StrategyRouter<T, D, R> + Send + Sync + 'static,
    {
        self.routers.write().insert(name.into(), handler);
    }

    /// 注册一个已有的 Arc<dyn StrategyRouter>
    pub fn register_dyn(
        &self,
        name: impl Into<String>,
        handler: Arc<dyn StrategyRouter<T, D, R>>,
    ) {
        self.routers.write().insert(name.into(), handler);
    }

    /// 根据名字查找路由节点
    pub fn get(&self, name: &str) -> Option<Arc<dyn StrategyRouter<T, D, R>>> {
        self.routers.read().get(name).cloned()
    }

    /// 移除一个节点
    pub fn remove(&self, name: &str) {
        self.routers.write().remove(name);
    }

    /// 注册节点数量
    pub fn len(&self) -> usize {
        self.routers.read().len()
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.routers.read().is_empty()
    }
}

impl<T, D, R> Default for NodeRegistry<T, D, R> {
    fn default() -> Self {
        Self::new()
    }
}
