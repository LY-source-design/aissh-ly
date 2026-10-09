//! adapter::port::ssh::session_port — 基于 russh 的 SSH 会话端口（对齐 Java ISshSessionPort 实现）
//!
//! 职责：
//! - connect：TCP 连接 + 密钥交换 + 认证（密码 / 私钥），成功后以 connection_id 为键缓存会话
//! - disconnect：优雅发送 SSH_MSG_DISCONNECT 并移除缓存
//! - is_connected：会话存在且 russh 会话未关闭
//!
//! 主机密钥策略：接受任意服务端主机密钥（对齐 Java strictHostKeyCheck=false 的默认行为）。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use parking_lot::Mutex;
use russh::client::{self, AuthResult, Handle};
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use ssh_key::Algorithm;

use domain::ssh::entity::{AuthType, SshConnection};
use domain::ssh::port::SshSessionPort;

/// TCP 连接/握手的默认超时（秒），与配置表 connect_timeout 默认值 10 对齐
const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 10;

/// 心跳间隔：每 30s 发送 keepalive，连续 3 次无响应判定掉线（由 russh 内部执行）
const KEEPALIVE_INTERVAL_SECS: u64 = 30;

/// keepalive 无响应最大次数
const KEEPALIVE_MAX: usize = 3;

/// russh 客户端回调
///
/// 这里只实现 `check_server_key`：与 Java 默认策略一致，接受任意服务端主机密钥，
/// 不做 known_hosts 校验（配置表 strict_host_key_check 预留，暂未接入）。
///
/// 设为 `pub(crate)`：`get_handle` 跨模块（terminal_port）返回 `Handle<ClientHandler>`，
/// 类型至少要保持与返回值一致的可见性。
pub(crate) struct ClientHandler;

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// 构造 russh 客户端配置
fn client_config() -> Arc<client::Config> {
    let mut config = client::Config::default();
    config.keepalive_interval = Some(Duration::from_secs(KEEPALIVE_INTERVAL_SECS));
    config.keepalive_max = KEEPALIVE_MAX;
    // 不设置 inactivity_timeout：SSH 长连接空闲时不会被 russh 主动回收
    Arc::new(config)
}

/// 解析 OpenSSH PEM 私钥；加密私钥使用 password 字段作为口令解密
fn parse_private_key(pem: &str, passphrase: Option<&str>) -> Result<PrivateKey> {
    let key = PrivateKey::from_openssh(pem)
        .context("私钥解析失败，仅支持 OpenSSH PEM 格式私钥")?;
    if key.is_encrypted() {
        match passphrase {
            Some(p) if !p.is_empty() => Ok(key
                .decrypt(p)
                .context("私钥口令错误，解密失败")?),
            _ => bail!("私钥已加密，请在 password 字段提供私钥口令"),
        }
    } else {
        Ok(key)
    }
}

/// russh SSH 会话端口
pub struct RusshSessionPort {
    /// connection_id -> 已认证的 russh 会话句柄（对齐 Java sessionCache）
    ///
    /// 句柄包在 `Arc` 中共享：终端端口需要通过同一句柄打开 channel。
    sessions: Mutex<HashMap<String, Arc<Handle<ClientHandler>>>>,
}

impl Default for RusshSessionPort {
    fn default() -> Self {
        Self::new()
    }
}

impl RusshSessionPort {
    pub fn new() -> Self {
        RusshSessionPort {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// 获取指定连接的会话句柄（终端端口开 channel 用）
    pub(crate) fn get_handle(
        &self,
        connection_id: &str,
    ) -> Option<Arc<Handle<ClientHandler>>> {
        let sessions = self.sessions.lock();
        sessions.get(connection_id).map(Arc::clone)
    }
}

#[async_trait]
impl SshSessionPort for RusshSessionPort {
    /// 建立 SSH 连接（已连接时幂等返回 Ok）
    async fn connect(&self, conn: &SshConnection) -> Result<()> {
        // 幂等：已缓存且会话存活时直接返回
        if self.is_connected(&conn.connection_id).await {
            return Ok(());
        }

        conn.validate().context("连接参数不合法")?;

        let addr = format!("{}:{}", conn.host.trim(), conn.port);
        let mut handle = tokio::time::timeout(
            Duration::from_secs(DEFAULT_CONNECT_TIMEOUT_SECS),
            client::connect(client_config(), addr.as_str(), ClientHandler),
        )
        .await
        .context("SSH 连接超时")?
        .with_context(|| format!("SSH 连接失败: {addr}"))?;

        // 认证
        let username = conn.username.trim();
        let auth_result = match conn.auth_type {
            AuthType::Password => {
                let password = conn.password.clone().unwrap_or_default();
                handle
                    .authenticate_password(username, password)
                    .await
                    .context("SSH 密码认证请求失败")?
            }
            AuthType::PrivateKey => {
                let pem = conn
                    .private_key
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| anyhow::anyhow!("私钥认证需要提供私钥内容"))?;
                let key = parse_private_key(pem, conn.password.as_deref())?;
                // RSA 密钥需选择哈希算法：优先采用服务端 server-sig-algs 通告的值，缺省 sha512
                let hash_alg = if matches!(key.algorithm(), Algorithm::Rsa { .. }) {
                    match handle.best_supported_rsa_hash().await {
                        Ok(Some(alg)) => alg,
                        _ => Some(HashAlg::Sha512),
                    }
                } else {
                    None
                };
                handle
                    .authenticate_publickey(
                        username,
                        PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
                    )
                    .await
                    .context("SSH 公钥认证请求失败")?
            }
        };

        match auth_result {
            AuthResult::Success => {
                tracing::info!(
                    "SSH 连接建立成功 connectionId={} addr={}",
                    conn.connection_id,
                    addr
                );
            }
            AuthResult::Failure { .. } => {
                bail!("SSH 认证失败：用户名或凭据错误({addr})");
            }
        }

        // 缓存会话；若并发场景下已有旧会话，替换之（旧句柄 drop 时底层连接随之断开）
        let mut sessions = self.sessions.lock();
        sessions.insert(conn.connection_id.clone(), Arc::new(handle));
        Ok(())
    }

    /// 断开 SSH 连接（未连接时幂等返回 Ok）
    async fn disconnect(&self, connection_id: &str) -> Result<()> {
        let handle = self.sessions.lock().remove(connection_id);
        if let Some(handle) = handle {
            // 优雅断开；会话可能已死，忽略发送阶段的错误
            let _ = handle
                .disconnect(
                    russh::Disconnect::ByApplication,
                    "aissh closed the connection",
                    "",
                )
                .await;
            tracing::info!("SSH 连接已断开 connectionId={}", connection_id);
        }
        Ok(())
    }

    /// 连接是否存活
    async fn is_connected(&self, connection_id: &str) -> bool {
        let sessions = self.sessions.lock();
        match sessions.get(connection_id) {
            Some(handle) => !handle.is_closed(),
            None => false,
        }
    }
}
