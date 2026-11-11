//! sessionmemory — 会话记忆(长期记忆与里程碑快照持久化值对象与端口)
//!
//! 承载跨请求/跨重启的会话记忆:
//! - 会话记忆(`SessionMemoryMessage`):按 session 追加存储用户原信息(富化前)+ ai 回复(含工具调用),
//!   重启后由 RootNode 加载最近 N 条结构化历史喂剪裁器/rig。
//! - 里程碑快照:基于当前 `MileStoneTracker` 内存里该 session 全部里程碑的全量覆盖落库,
//!   重启后回填内存,快速续接。
//!
//! domain 自洽:本模块的类型不依赖 agent_runtime(`HistoryMessage`),跨层映射在
//! agent_runtime 边界完成(参见 `agent_runtime::context` 的 `mem_to_ctx`/`hist_to_mem`)。
//!
//! > 迁移说明:原位于 `agent::service::context::memory`,`MemoryMessage` 更名为
//! > `SessionMemoryMessage`;`context` 侧保留 re-export,下游引用路径不变。

pub mod model;
pub mod port;

pub use model::{SessionMemoryMessage, SessionMeta};
pub use port::SessionMemoryRepository;
