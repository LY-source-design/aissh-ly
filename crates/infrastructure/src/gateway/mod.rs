//! gateway — 基础设施网关层
//!
//! 与 SSH 传输协议（SFTP subsystem）直接交互的实现，向上由 adapter 端口封装，
//! 不对外暴露协议细节。

pub mod dto;
pub mod sftp;

pub use sftp::SftpGateway;
