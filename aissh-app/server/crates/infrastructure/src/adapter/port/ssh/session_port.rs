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

/// 从私钥文件路径加载 PEM 私钥；加密私钥使用 password 字段作为口令解密
///
/// 连接实体的 private_key 现为服务端密钥文件路径（私钥内容不落库），
/// 连接时读取该文件并解析。
fn parse_private_key(key_path: &str, passphrase: Option<&str>) -> Result<PrivateKey> {
    let pem = std::fs::read_to_string(key_path)
        .with_context(|| format!("读取私钥文件失败: {key_path}"))?;
    let key = load_pem_private_key(&pem)?;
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

/// 解析 PEM 私钥，兼容三类常见来源：
/// - OpenSSH 原生格式（`-----BEGIN OPENSSH PRIVATE KEY-----`，ssh-keygen 默认输出）
/// - PKCS#1 RSA（`-----BEGIN RSA PRIVATE KEY-----`，openssl genrsa -traditional / ssh-keygen -m PEM）
/// - PKCS#8 RSA（`-----BEGIN PRIVATE KEY-----`，openssl genpkey / openssl 3.x genrsa 默认输出）
fn load_pem_private_key(pem: &str) -> Result<PrivateKey> {
    use ssh_key::private::{KeypairData, RsaKeypair};

    // OpenSSH 原生格式直接解析（加密私钥的解密由调用方处理）
    if pem.contains("BEGIN OPENSSH PRIVATE KEY") {
        return PrivateKey::from_openssh(pem)
            .context("私钥解析失败，需为合法的 OpenSSH 格式私钥");
    }

    // PKCS#1 / PKCS#8：解出 DER 后按 RSA 算法构造 ssh-key 私钥
    let (label, der) = pem_rfc7468::decode_vec(pem.as_bytes())
        .context("PEM 解析失败，需为 OpenSSH / PKCS#1 RSA / PKCS#8 RSA 格式私钥")?;
    let key_data = match label {
        "RSA PRIVATE KEY" => {
            use rsa::pkcs1::DecodeRsaPrivateKey;
            let private = rsa::RsaPrivateKey::from_pkcs1_der(&der)
                .context("PKCS#1 RSA 私钥解析失败")?;
            KeypairData::Rsa(RsaKeypair::try_from(private)?)
        }
        "PRIVATE KEY" => {
            use rsa::pkcs8::PrivateKeyInfoRef;
            let pki = PrivateKeyInfoRef::try_from(der.as_slice())
                .context("PKCS#8 私钥解析失败")?;
            let private = rsa::RsaPrivateKey::try_from(pki)
                .context("PKCS#8 私钥解析失败（仅支持 RSA 算法）")?;
            KeypairData::Rsa(RsaKeypair::try_from(private)?)
        }
        other => bail!(
            "不支持的私钥 PEM 类型（{other}），仅支持 OpenSSH / PKCS#1 RSA / PKCS#8 RSA 格式"
        ),
    };
    PrivateKey::new(key_data, "").context("私钥构造失败")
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
                // private_key 为服务端私钥文件路径（私钥内容不落库）
                let key_path = conn
                    .private_key
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| anyhow::anyhow!("私钥认证需要提供私钥文件路径"))?;
                let key = parse_private_key(key_path, conn.password.as_deref())?;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// PKCS#1 RSA 测试私钥（ssh-keygen -m PEM / openssl genrsa -traditional 生成的常见格式，2048 位）
    const PKCS1_KEY_PEM: &str = "-----BEGIN RSA PRIVATE KEY-----\nMIIEoQIBAAKCAQEAuOEW+r0Ee6hCAoJ0sZRoLB97fd3iHYZvY3PcHANLC25lpGzm\ner6SiZdUqglzOfjQJtxpZ4IsrmaV3o9l3Orn68RAg8g9Gu5/0xbI0ESGKeH1uJ7w\n0WawsWlB9UjGY44EjK29mUK34+zzNA+rxuB3YUX4uJrl52sMrf+NykseaXpbDkhJ\nII9VqL1q/GyON/CfhtHfWoPumi1yCcqtQHjuYKIVi1fp4eRxMHH6yGAMHCszUYc0\n4tII6ZYyw5GKj06rA6njDBih5rqIthoAWivfiLnzc42Ln7lDN/hSSwPamjwnupNP\nY4NY+nooUSImD4sRVZiV952N5hc/fbQ8nivYDQIDAQABAoIBAQCDU1i4aXX6xM2G\n7NYpokrRNNfK08cfw/PxyEYNHAW9rADFaJnbjO2YkQeR9T6FaompYR36acyFYdeJ\njYEFCVQO9IwDUESfkdT4xBGHZ3WJ4LlkGHrltDVFAIjazIQoCaSPrYaljHAFlrY3\nP/58OcxzK3n+4AD5fuA15Pb6QJvsvckS7hkhpRsRgjxcjz15zPfHlGPRlNpiJBxg\nwkkRA6nd/aqN4jz0UhppMlI/qXtxz+mb52SqHpMmxdLiMmNDLBrfoWxpPM/9zXPO\nr1rJauGcHe75TMVj9qnOqu8ILbO/7pGpJ1ZzBg5GGf9Iy7teOsw+9L3OFfHFLa1p\niYHeqrs9AoGBAOGkbHxdbNRc3aI7xGs/hfZnN3t2BRsuojDWT9GnFtbnAsVKW7Yh\n+CIg/hCKwy3N1UWfHTvpkvOG95AZ+zq/4NF4cKPepFenQ1YrYvdmE/wQtcc8znjz\nPBHGtAJyt62WodK9NyOlXWJ1h8/qBcOOtw5n3lj8al+IbW2NQDDUdCKfAoGBANHA\ntH9UqXGaot8MDT+e2aguGnIdCJb36r/V1PpotOA9CoxxrlBMSZpJWVA4w5evUOOV\nx7Okvuzh5CP5T84fKJ2h7BxN18BLPJywvYx/uRbaPQcJ4WwNYKYFkA7qk/vMj37Y\nTTLwabGgKQa9/b+Ta3RLShXP4oP23bZABTWTIVHTAoGAVdnAaQUGzjnTHdHNptyR\ndLHK20+JG9F/ZkN0NRl0yCk21ae4AzEjfqC86cBSCJBjD809SzlQbxWwBYTNIIo2\n2JwRh1fDgZIjPZreWbDd867L6tVI3Z32AfFvNes91W8VfN//JbHaOQbsuH+a18/p\n+DIu1/6Z3mVC9Uaj4LBEy5MCgYAeb95BU+G6sHvN7gvGHaDr/LSttnTWo2cXK0pa\ng/MrTvBG7QAkes17bAVf1LzdN/1+6O8vrEpgSW83oSfpezADn8mJWepi5wgGnMcE\nqkwLeuO8L7zcVxydOtVqtLOAqHByMaUSLTzJH7qUVeGKeTPwjjRT8fSmvZ3yoluf\nKJh/LQJ/Otorvcuc7VOzmAb+ArcGXWe+dbytyWH2I/wtFIJZjKVSDh1HsGXiBI/Y\nounjGTFTt472d1e6MfGokjONHq9/lFlLYaEnKtIgREDNGv87KO8Pdg4Acj23cKlp\nw0MihCeALNMzja2z1MkkN37fubzoqM5vVOWOSYhUdBoH7hse3Q==\n-----END RSA PRIVATE KEY-----\n";

    #[test]
    fn load_pkcs1_rsa_private_key() {
        let key = load_pem_private_key(PKCS1_KEY_PEM).expect("PKCS#1 RSA 私钥应解析成功");
        assert!(!key.is_encrypted());
        assert!(matches!(key.algorithm(), Algorithm::Rsa { .. }));
    }

    #[test]
    fn reject_unsupported_pem_label() {
        // 非 RSA 的 PKCS#8 私钥（如 EC）：给出明确错误而非 panic
        let ec_pem = "-----BEGIN PRIVATE KEY-----\nMHQCAQEEIAbPxKkpVEQeOwk\n-----END PRIVATE KEY-----\n";
        assert!(load_pem_private_key(ec_pem).is_err());
    }
}
