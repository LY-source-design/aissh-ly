//! port::session_port — SSH 会话端口（对齐 Java ISshSessionPort）
//!
//! DDD：domain 定义契约，infrastructure 用 russh 实现（RusshSessionPort）。

use async_trait::async_trait;

use crate::ssh::entity::SshConnection;

/// SSH 会话端口：建立/断开/探活一条 SSH 连接
///
/// 实现方以 connection_id 为键缓存已建立的 SSH 会话（对齐 Java sessionCache）。
#[async_trait]
pub trait SshSessionPort: Send + Sync {
    /// 建立 SSH 连接（已连接时幂等返回 Ok）
    async fn connect(&self, conn: &SshConnection) -> anyhow::Result<()>;

    /// 断开 SSH 连接（未连接时幂等返回 Ok）
    async fn disconnect(&self, connection_id: &str) -> anyhow::Result<()>;

    /// 连接是否存活
    async fn is_connected(&self, connection_id: &str) -> bool;
}
