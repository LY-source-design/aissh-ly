//! agent_runtime — 介于 domain 和 trigger 之间的运行时层
//!
//! 职责：
//! - 复用 domain 的 AgentRunner/AgentRegistry/AgentEvent 等类型，不另造模型
//! - 提供 AIAgentReActService：封装 domain 业务层 chat/chat_stream
//!   - chat()：直接调 runner.run()（不走责任链）
//!   - chat_stream()：走责任链（RootNode → AiCallNode → SessionHandleNode → UserFeedbackNode；
//!     异常终止时 SessionHandleNode 收尾 task 内经 NodeRegistry 真实调用 ErrorNode）
//! - 责任链节点基于 AbstractAIAgentReActSupport trait 设计
//! - 目标：把 agent 整体编排逻辑（富化/剪裁/后处理等）从 domain 业务层抽到 runtime 层，
//!   domain 更关注每个业务点实现，runtime 关注整体编排

pub mod context;
pub mod node;
pub mod request;
pub mod service;
pub mod sink;
pub mod support;

pub use context::ReActContext;
pub use request::ReActRequest;
pub use service::AIAgentReActService;
pub use sink::{DomainSinkHandle, SinkHandle, SinkService};
pub use support::{AbstractAIAgentReActSupport, ReActNodeBase};
