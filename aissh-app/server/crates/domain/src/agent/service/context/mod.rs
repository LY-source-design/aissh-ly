//! context — 上下文处理服务
//!
//! 统一承载上下文相关能力，当前包含：
//! - 提示词富化(provider 模块)：在 LLM 调用前为 prompt 注入环境信息
//! - 上下文剪裁/压缩(reducer 模块)：预留，后续实现历史压缩
//! - 里程碑跟踪(tracker 模块)：会话里程碑采集与快照
//!
//! 对外 re-export：
//! - ContextProvider trait + EnrichContext
//! - ContextService（聚合服务，主入口 build_prompt_context）
//! - SystemInfoContextProvider（系统信息富化实现）
//! - SessionMemoryMessage / SessionMemoryRepository / SessionMeta（会话记忆，迁移自本模块的
//!   `memory` 子模块，现位于 `agent::service::memory::sessionmemory`，此处 re-export 保持
//!   下游引用路径不变）
//!
//! agent_runtime 层的 AiCallNode 通过 ContextService::build_prompt_context
//! 完成消息富化，实现 agent 链路层与业务层的隔离。

pub mod provider;
pub mod reducer;
pub mod service;
pub mod tracker;

pub use crate::agent::service::memory::sessionmemory::{
    SessionMemoryMessage, SessionMemoryRepository, SessionMeta,
};
pub use provider::intent::IntentContextProvider;
pub use provider::long_memory::LongMemoryContextProvider;
pub use provider::milestone::MileStoneProvider;
pub use provider::recent_user::RecentUserMessagesProvider;
pub use provider::system_info::SystemInfoContextProvider;
pub use provider::{ContextProvider, EnrichContext};
pub use reducer::ContextMessage;
pub use service::{ArcContextService, ContextService};
pub use tracker::{MileStone, MileStoneEntry, MileStoneTracker, MileStoneType, TriggerSource};
