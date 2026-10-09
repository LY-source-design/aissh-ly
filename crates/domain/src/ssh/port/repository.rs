//! port::repository — SSH 连接仓储端口（对齐 Java ISshConnectionRepository）
//!
//! DDD：domain 定义契约，infrastructure 用 rusqlite(SQLite) 实现。
//! 密码/私钥的加解密由实现方负责，实体层只持有明文。

use async_trait::async_trait;

use crate::ssh::entity::{ConnectionStatus, SshConnection, SshConnectionConfig};

/// SSH 连接仓储端口
#[async_trait]
pub trait SshConnectionRepository: Send + Sync {
    /// 保存 SSH 连接（插入）
    async fn save_connection(&self, entity: &SshConnection) -> anyhow::Result<()>;

    /// 更新 SSH 连接（按 connection_id 更新可变字段）
    async fn update_connection(&self, entity: &SshConnection) -> anyhow::Result<()>;

    /// 仅更新连接状态（连接/断开后落库，避免整体更新互相覆盖）
    async fn update_status(
        &self,
        connection_id: &str,
        status: ConnectionStatus,
    ) -> anyhow::Result<()>;

    /// 删除（逻辑删除）
    async fn delete_connection(&self, connection_id: &str) -> anyhow::Result<()>;

    /// 按连接ID查询
    async fn query_connection_by_id(
        &self,
        connection_id: &str,
    ) -> anyhow::Result<Option<SshConnection>>;

    /// 查询用户的所有连接（按创建时间倒序）
    async fn query_connection_list_by_user_id(
        &self,
        user_id: &str,
    ) -> anyhow::Result<Vec<SshConnection>>;

    /// 保存/更新高级配置
    async fn save_connection_config(&self, entity: &SshConnectionConfig) -> anyhow::Result<()>;

    /// 按连接ID查询高级配置
    async fn query_connection_config_by_id(
        &self,
        connection_id: &str,
    ) -> anyhow::Result<Option<SshConnectionConfig>>;
}
