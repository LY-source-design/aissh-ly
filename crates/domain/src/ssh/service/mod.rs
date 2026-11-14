//! service：SSH 领域服务（connection / terminal）
//!
//! mod.rs 仅声明子模块 + 对外 re-export，具体定义见同名 .rs 文件

pub mod command_guard;
pub mod connection_service;
pub mod file_guard;
pub mod file_service;
pub mod system_stats;
pub mod terminal_service;

pub use command_guard::{
    CommandGuard, CommandGuardConfig, DangerRule, DangerRuleConfig, GuardMode, GuardModeStore,
    GuardVerdict,
};
pub use connection_service::SshConnectionService;
pub use file_guard::{
    DangerPathRule, DangerPathRuleConfig, FileGuard, FileGuardConfig,
};
pub use file_service::{apply_edit, EditError, SshFileService};
pub use system_stats::{build_stats_command, parse_server_stats};
pub use terminal_service::{generate_session_id, SshTerminalService};
