//! 策略处理器 trait
//!
//! 每个责任链节点都实现此 trait，负责处理传入的请求参数和动态上下文。

/// 策略处理器 trait
///
/// 泛型参数：
/// - `T` - 请求参数类型（Parameter）
/// - `D` - 动态上下文类型（Dynamic Context）
/// - `R` - 返回结果类型（Result）
pub trait StrategyHandler<T, D, R>: Send + Sync {
    /// 执行当前节点的处理逻辑
    ///
    /// # Arguments
    /// * `parameter` - 请求参数（消费所有权）
    /// * `context` - 动态上下文（消费所有权）
    ///
    /// # Returns
    /// * 处理后的结果
    fn apply(&self, parameter: T, context: D) -> R;
}

/// 为 MultiThreadStrategyRouter 类型自动生成 StrategyHandler impl 的宏。
///
/// 由于 Rust trait 继承链中默认实现不会自动传递给父 trait，
/// 即使 MultiThreadStrategyRouter 提供了 apply 默认实现，
/// 也不会被 Rust 认为是 StrategyHandler::apply 的实现。
/// 使用此宏可以在节点 struct 上一次性生成两个 impl。
#[macro_export]
macro_rules! impl_strategy_handler_for_multi_thread_router {
    ($ty:ty, $t:ty, $d:ty, $r:ty) => {
        impl $crate::framework::chain_of_responsibility::StrategyHandler<$t, $d, $r> for $ty {
            fn apply(&self, parameter: $t, context: $d) -> $r {
                $crate::framework::chain_of_responsibility::MultiThreadStrategyRouter::multi_thread(self, &parameter, &context);
                $crate::framework::chain_of_responsibility::MultiThreadStrategyRouter::do_apply(self, parameter, context)
            }
        }
    };
}

/// 默认终止处理器
///
/// 当责任链路由到此节点时，返回 `None` 表示链路终止。
pub struct DefaultHandler;

impl<T, D> StrategyHandler<T, D, Option<T>> for DefaultHandler {
    fn apply(&self, _parameter: T, _context: D) -> Option<T> {
        None
    }
}

/// 常用类型别名：线程安全的策略处理器 trait object
pub type BoxHandler<T, D, R> = Box<dyn StrategyHandler<T, D, R>>;
