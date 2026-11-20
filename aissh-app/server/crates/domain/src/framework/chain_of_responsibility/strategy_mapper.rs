//! 策略路由映射 trait
//!
//! 决定当前节点路由到哪个下一个策略处理器。
//! 每个节点根据参数和上下文条件选择不同的下游节点，支持分支决策树。

use crate::framework::chain_of_responsibility::strategy_handler::StrategyHandler;
use std::sync::Arc;

/// 策略路由映射 trait
///
/// 根据请求参数和动态上下文，返回下一个要执行的策略处理器。
///
/// # 返回值
/// - `Some(handler)` - 路由到指定的下一个节点
/// - `None` - 路由终止，使用默认处理器处理
///
/// 对应 Java `cn.bugstack.wrench.design.framework.tree.StrategyMapper`
pub trait StrategyMapper<T, D, R> {
    /// 获取下一个策略处理器
    ///
    /// # Arguments
    /// * `parameter` - 请求参数的引用
    /// * `context` - 动态上下文的引用
    ///
    /// # Returns
    /// * `Some(Arc<dyn StrategyHandler>)` - 指定下一个节点
    /// * `None` - 终止链路，使用默认处理器
    fn get(&self, parameter: &T, context: &D) -> Option<Arc<dyn StrategyHandler<T, D, R>>>;
}
