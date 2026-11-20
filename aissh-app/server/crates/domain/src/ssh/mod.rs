// ssh 领域：SSH 连接管理 + 终端会话
// DDD 分层：entity（实体）+ port（端口）+ service（领域服务）
// domain 定义契约，infrastructure 负责 rusqlite(SQLite) 读写与 russh 会话实现
//
// mod.rs 仅声明子模块 + 对外 re-export，具体定义见同名 .rs 文件

pub mod entity;
pub mod port;
pub mod service;

pub use entity::{
    AuthType, CommandExecResult, ConnectionStatus, DiskInfo, FileContent, FileEntry, MemUsage,
    NetInfo, ProcInfo, ServerStats, SshConnection, SshConnectionConfig, TerminalSession,
};
pub use port::{
    SshConnectionRepository, SshExecPort, SshFilePort, SshSessionPort, TerminalSessionPort,
};
pub use service::{
    apply_edit, build_stats_command, CommandGuard, DangerPathRule, DangerRule, EditError, FileGuard,
    GuardMode, GuardModeStore, GuardVerdict, parse_server_stats, SshConnectionService,
    SshFileService, SshTerminalService,
};
