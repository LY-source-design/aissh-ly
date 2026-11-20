//! service::connection_service — SSH 连接领域服务（对齐 Java SshConnectionService）
//!
//! 编排仓储端口 + 会话端口，承载连接管理的业务规则：
//! 创建默认值、更新时凭据留空保留原值、连接/断开时的状态流转。

use std::sync::Arc;

use anyhow::{anyhow, Result};
use uuid::Uuid;

use crate::ssh::entity::{ConnectionStatus, SshConnection, SshConnectionConfig};
use crate::ssh::port::{SshConnectionRepository, SshSessionPort};

/// SSH 连接领域服务
///
/// 端口以 `Arc<dyn Trait>` 注入，业务层不感知基础设施实现（rusqlite/russh）。
pub struct SshConnectionService {
    repository: Arc<dyn SshConnectionRepository>,
    session_port: Arc<dyn SshSessionPort>,
}

impl SshConnectionService {
    pub fn new(
        repository: Arc<dyn SshConnectionRepository>,
        session_port: Arc<dyn SshSessionPort>,
    ) -> Self {
        SshConnectionService {
            repository,
            session_port,
        }
    }

    /// 创建连接（对齐 Java SshConnectionService#createConnection）
    pub async fn create_connection(
        &self,
        mut entity: SshConnection,
        config: Option<SshConnectionConfig>,
    ) -> Result<()> {
        // 1. 校验必填字段
        entity.validate()?;

        // 2. 生成连接ID（无横线 UUID）
        if entity.connection_id.trim().is_empty() {
            entity.connection_id = Uuid::new_v4().simple().to_string();
        }

        // 3. 默认值
        entity.status = ConnectionStatus::Disconnected;
        if entity.port == 0 {
            entity.port = 22;
        }
        if entity.user_id.trim().is_empty() {
            entity.user_id = "default".to_string();
        }

        // 4. 保存连接
        self.repository.save_connection(&entity).await?;

        // 5. 保存高级配置
        if let Some(mut cfg) = config {
            cfg.connection_id = entity.connection_id.clone();
            cfg.with_defaults();
            self.repository.save_connection_config(&cfg).await?;
        }

        tracing::info!("SSH连接创建成功 connectionId={}", entity.connection_id);
        Ok(())
    }

    /// 更新连接（对齐 Java SshConnectionService#updateConnection）
    pub async fn update_connection(
        &self,
        mut entity: SshConnection,
        config: Option<SshConnectionConfig>,
    ) -> Result<()> {
        // 1. 校验必填字段
        entity.validate()?;

        // 2. 检查连接是否存在，并获取原有数据
        let existing = self
            .repository
            .query_connection_by_id(&entity.connection_id)
            .await?
            .ok_or_else(|| anyhow!("连接不存在"))?;

        // 3. 密码/私钥留空则保留原值；encrypted 保留原值
        if entity.password.as_deref().unwrap_or("").is_empty() {
            entity.password = existing.password;
        }
        if entity.private_key.as_deref().unwrap_or("").is_empty() {
            entity.private_key = existing.private_key;
        }
        entity.encrypted = existing.encrypted;

        // 4. 更新连接
        self.repository.update_connection(&entity).await?;

        // 5. 更新高级配置
        if let Some(mut cfg) = config {
            cfg.connection_id = entity.connection_id.clone();
            cfg.with_defaults();
            self.repository.save_connection_config(&cfg).await?;
        }

        tracing::info!("SSH连接更新成功 connectionId={}", entity.connection_id);
        Ok(())
    }

    /// 删除连接（对齐 Java SshConnectionService#deleteConnection）
    pub async fn delete_connection(&self, connection_id: &str) -> Result<()> {
        if connection_id.trim().is_empty() {
            return Err(anyhow!("连接ID不能为空"));
        }
        self.repository.delete_connection(connection_id).await?;
        tracing::info!("SSH连接删除成功 connectionId={}", connection_id);
        Ok(())
    }

    /// 查询单个连接
    pub async fn get_connection(&self, connection_id: &str) -> Result<Option<SshConnection>> {
        self.repository.query_connection_by_id(connection_id).await
    }

    /// 查询用户的连接列表（userId 为空按 default 处理，对齐 Java）
    pub async fn get_connection_list(&self, user_id: &str) -> Result<Vec<SshConnection>> {
        let user_id = if user_id.trim().is_empty() {
            "default"
        } else {
            user_id
        };
        self.repository
            .query_connection_list_by_user_id(user_id)
            .await
    }

    /// 查询高级配置
    pub async fn get_connection_config(
        &self,
        connection_id: &str,
    ) -> Result<Option<SshConnectionConfig>> {
        self.repository
            .query_connection_config_by_id(connection_id)
            .await
    }

    /// 建立 SSH 连接并落库状态（对齐 Java SshConnectionService#connect）
    ///
    /// 返回 `Ok(false)` 表示连接失败（状态已落库为 FAILED）。
    pub async fn connect(&self, connection_id: &str) -> Result<bool> {
        // 1. 查询连接信息
        let entity = self
            .repository
            .query_connection_by_id(connection_id)
            .await?
            .ok_or_else(|| anyhow!("连接不存在"))?;

        // 2. 状态置为连接中
        self.repository
            .update_status(connection_id, ConnectionStatus::Connecting)
            .await?;

        // 3. 建立 SSH 连接
        match self.session_port.connect(&entity).await {
            Ok(()) => {
                self.repository
                    .update_status(connection_id, ConnectionStatus::Connected)
                    .await?;
                tracing::info!("SSH连接建立成功 connectionId={}", connection_id);
                Ok(true)
            }
            Err(e) => {
                self.repository
                    .update_status(connection_id, ConnectionStatus::Failed)
                    .await?;
                tracing::warn!("SSH连接建立失败 connectionId={} err={}", connection_id, e);
                Ok(false)
            }
        }
    }

    /// 断开 SSH 连接并落库状态（对齐 Java SshConnectionService#disconnect）
    pub async fn disconnect(&self, connection_id: &str) -> Result<()> {
        // 1. 断开 SSH 连接
        self.session_port.disconnect(connection_id).await?;

        // 2. 更新连接状态
        if self
            .repository
            .query_connection_by_id(connection_id)
            .await?
            .is_some()
        {
            self.repository
                .update_status(connection_id, ConnectionStatus::Disconnected)
                .await?;
        }
        Ok(())
    }

    /// 连接是否存活（透传会话端口）
    pub async fn is_connected(&self, connection_id: &str) -> bool {
        self.session_port.is_connected(connection_id).await
    }
}
