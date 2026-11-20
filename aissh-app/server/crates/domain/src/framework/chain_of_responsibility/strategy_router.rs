//! 策略路由器
//!
//! 提供责任链的核心路由逻辑，对应 Java 的 `AbstractStrategyRouter`
//! 和 `AbstractMultiThreadStrategyRouter`。

use crate::framework::chain_of_responsibility::strategy_handler::StrategyHandler;
use crate::framework::chain_of_responsibility::strategy_mapper::StrategyMapper;
use std::sync::Arc;

// ============================================================================
// 基础路由 trait
// ============================================================================

/// 策略路由器 trait
///
/// 提供 `router` 方法实现责任链路由：
/// 1. 调用 `get` 获取下一个节点处理器
/// 2. 如果有下一个节点，调用其 `apply` 继续链路
/// 3. 如果没有下一个节点，调用默认处理器终止链路
///
/// 继承 `StrategyHandler`，使节点可直接作为 handler 被调用。
/// 普通节点只需实现 `apply` 和 `get` + `default_handler`。
///
/// # 默认 apply 实现
/// StrategyRouter 为 StrategyHandler::apply 提供默认实现（调用 router）。
/// MultiThreadStrategyRouter 会覆盖 apply（先 multi_thread 再 do_apply）。
/// 这样 Rust trait 继承链上的默认实现可以正确传递给子 trait 实现者。
pub trait StrategyRouter<T, D, R>: StrategyMapper<T, D, R> + StrategyHandler<T, D, R> {
    /// 获取默认终止处理器
    fn default_handler(&self) -> Arc<dyn StrategyHandler<T, D, R>>;

    /// 默认 apply 实现：直接路由到下一个节点。
    /// 如果实现了 MultiThreadStrategyRouter，会被覆盖为 multi_thread + do_apply。
    fn apply(&self, parameter: T, context: D) -> R {
        self.router(parameter, context)
    }

    /// 路由到下一个节点并执行
    ///
    /// # 路由规则
    /// - `get()` 返回 `Some(handler)` → 调用该 handler 的 `apply`
    /// - `get()` 返回 `None` → 调用 `default_handler` 的 `apply`
    fn router(&self, parameter: T, context: D) -> R {
        if let Some(next) = self.get(&parameter, &context) {
            next.apply(parameter, context)
        } else {
            self.default_handler().apply(parameter, context)
        }
    }
}

// ============================================================================
// 多线程/异步路由 trait
// ============================================================================

/// 多线程策略路由器 trait
///
/// 在基础路由之上增加了"预加载钩子"和"两阶段执行"的能力：
/// - `multi_thread()` 预加载：可用于后台异步准备数据
/// - `do_apply()` 核心处理：真正的业务逻辑
/// - 重写 `apply()` 先执行 `multi_thread()` 再执行 `do_apply()`
pub trait MultiThreadStrategyRouter<T, D, R>: StrategyRouter<T, D, R> {
    /// 多线程预加载钩子
    ///
    /// 默认空实现。用户可以重写此方法，在另一个线程中预加载数据。
    /// Java 版本中通过 `ExecutoreService.submit` 实现，
    /// Rust 中可结合 `tokio::spawn` 或 `std::thread::spawn` 使用。
    fn multi_thread(&self, _parameter: &T, _context: &D) {
        // 默认空实现，子类可覆盖
    }

    /// 核心处理逻辑（对应 Java 的 doApply）
    ///
    /// 与普通 StrategyHandler::apply 不同，这里将 apply 拆分为两阶段，
    /// 便于在 apply 之前插入预加载逻辑。
    fn do_apply(&self, parameter: T, context: D) -> R;

    /// 两阶段 apply：先 multi_thread 再 do_apply
    fn apply(&self, parameter: T, context: D) -> R {
        self.multi_thread(&parameter, &context);
        self.do_apply(parameter, context)
    }
}

// ============================================================================
// 默认终止处理器工厂
// ============================================================================

/// 创建一个返回 `Option<R>::None` 的默认终止处理器
///
/// 适用于结果类型为 `Option<R>` 的责任链。
pub fn none_handler<T, D, R>() -> Arc<dyn StrategyHandler<T, D, Option<R>>> {
    Arc::new(NoneHandler)
}

struct NoneHandler;

impl<T, D, R> StrategyHandler<T, D, Option<R>> for NoneHandler {
    fn apply(&self, _parameter: T, _context: D) -> Option<R> {
        None
    }
}

/// 创建一个直接返回固定值的默认终止处理器
pub fn value_handler<T, D, R>(value: R) -> Arc<dyn StrategyHandler<T, D, R>>
where
    R: Clone + Send + Sync + 'static,
{
    Arc::new(ValueHandler { value })
}

struct ValueHandler<R> {
    value: R,
}

impl<T, D, R> StrategyHandler<T, D, R> for ValueHandler<R>
where
    R: Clone + Send + Sync + 'static,
{
    fn apply(&self, _parameter: T, _context: D) -> R {
        self.value.clone()
    }
}

/// 创建一个 panic 的默认终止处理器（用于永远不会走到的分支）
pub fn panic_handler<T: 'static, D: 'static, R: 'static>() -> Arc<dyn StrategyHandler<T, D, R>> {
    Arc::new(PanicHandler)
}

struct PanicHandler;

impl<T, D, R> StrategyHandler<T, D, R> for PanicHandler {
    fn apply(&self, _parameter: T, _context: D) -> R {
        panic!("default_handler should never be called for intermediate nodes")
    }
}

// ============================================================================
// 简洁 Router 实现：一个结构体持有 default handler
// ============================================================================

/// 通用路由器
///
/// 一个轻量的路由器结构体，持有默认终止处理器。
/// 用户的节点 struct 可以组合持有它，或者自己实现 `default_handler`。
pub struct Router<T, D, R> {
    default: Arc<dyn StrategyHandler<T, D, R>>,
}

impl<T, D, R> Router<T, D, R> {
    pub fn new(default: Arc<dyn StrategyHandler<T, D, R>>) -> Self {
        Self { default }
    }

    pub fn default_handler(&self) -> Arc<dyn StrategyHandler<T, D, R>> {
        self.default.clone()
    }
}