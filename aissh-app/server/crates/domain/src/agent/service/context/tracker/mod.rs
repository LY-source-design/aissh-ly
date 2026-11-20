//! tracker — 里程碑跟踪模块
//!
//! 承载里程碑的检测、记录与按会话隔离存储：
//! - `MileStoneTracker`：有状态单例，按 sessionId 隔离维护每会话最多 5 条里程碑，
//!   提供主入口 `detect_and_record_milestone`（写入）与 `get_milestones`（读取）
//! - 数据结构 `MileStone` / `MileStoneEntry` / `MileStoneType` / `TriggerSource`
//! - 检测规则 `rules`：按 role 对标不同子串模式
//!
//! AiCallNode（agent_runtime）每轮调 detect 写入；MileStoneProvider（domain）
//! 每轮调 get 读取注入 prompt。两者共享同一 Arc<MileStoneTracker> 实例。

pub mod model;
pub mod rules;
pub mod tracker;

pub use model::{MileStone, MileStoneEntry, MileStoneType, TriggerSource};
pub use tracker::MileStoneTracker;
