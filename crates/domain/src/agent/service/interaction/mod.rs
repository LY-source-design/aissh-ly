//! interaction — 人机交互(方案选择 + 命令审批)领域契约
//!
//! 模型在给出多个可行方案时,通过 choose 工具把方案列表推给前端,等待用户
//! 选择后再继续执行;AI 命令守卫命中拦截策略时,通过命令审批帧把危险命令
//! 推给前端,等待用户批准/拒绝。本模块只定义值对象与端口契约,具体 WebSocket
//! 承载由 trigger 层实现,避免 domain 反向依赖 axum。

pub mod model;
pub mod port;

pub use model::{
    CommandApprovalRequest, CommandApprovalResponse, ChooseRequest, ChooseResponse, InteractionResult,
    ToolEventTx, ToolParentAgentName, ToolSessionId, ToolTerminalSessionId, ToolUserId,
};
pub use port::UiChoiceChannel;
