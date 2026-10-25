//! interaction — 人机交互(方案选择)领域契约
//!
//! 模型在给出多个可行方案时,通过 choose 工具把方案列表推给前端,等待用户
//! 选择后再继续执行。本模块只定义值对象与端口契约,具体 WebSocket 承载由
//! trigger 层实现,避免 domain 反向依赖 axum。

pub mod model;
pub mod port;

pub use model::{
    ChooseRequest, ChooseResponse, ToolEventTx, ToolParentAgentName, ToolSessionId,
    ToolTerminalSessionId, ToolUserId,
};
pub use port::UiChoiceChannel;
