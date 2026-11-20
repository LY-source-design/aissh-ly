//! 责任链设计模式框架
//!
//! 参考 Java `cn.bugstack.wrench.design.framework.tree` 包实现。
//!
//! # 核心组件
//! - [`StrategyHandler`] - 策略处理器 trait，每个节点实现 apply 方法
//! - [`StrategyMapper`] - 策略路由 trait，决定路由到哪个下一个节点
//! - [`StrategyRouter`] - 路由器 trait，提供 router 默认实现
//! - [`MultiThreadStrategyRouter`] - 多线程版本路由器，拆分 multiThread + doApply
//! - [`NodeRegistry`] - 节点注册表，解决循环引用问题
//!
//! # 使用示例
//! ```ignore
//! // 1. 定义节点 struct
//! struct RootNode { default: Arc<dyn StrategyHandler<..., ..., ...>> }
//! // 2. 实现 StrategyHandler::apply（节点处理逻辑）
//! // 3. 实现 StrategyMapper::get（路由逻辑）
//! // 4. 实现 StrategyRouter::default_handler
//! // 5. 调用 root_node.router(parameter, context) 启动链路
//! ```

pub mod strategy_handler;
pub mod strategy_mapper;
pub mod strategy_router;
pub mod registry;

pub use strategy_handler::{BoxHandler, DefaultHandler, StrategyHandler};
pub use strategy_mapper::StrategyMapper;
pub use strategy_router::{
    MultiThreadStrategyRouter, Router, StrategyRouter, none_handler, panic_handler, value_handler,
};
pub use registry::NodeRegistry;
