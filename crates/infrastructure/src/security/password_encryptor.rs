//! security::password_encryptor — 密码/私钥加解密工具（对齐 Java PasswordEncryptor）
//!
//! AES-256-GCM 对称加密：
//! - 密钥来源：环境变量 `WALISSH_SECRET_KEY`（缺省内置开发密钥，生产必须覆盖）
//! - 密钥长度统一补齐/截断到 32 字节（对齐 Java padOrTrim）
//! - 密文格式：Base64(IV(12B) || 密文+16B Tag)，每次加密随机 IV

use aes_gcm::aead::{Aead, Generate, Nonce};
use aes_gcm::{Aes256Gcm, KeyInit};
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;

/// AES-GCM 随机 IV 长度（12 字节，对齐 Java）
const GCM_IV_LENGTH: usize = 12;
/// 默认密钥（生产环境务必通过环境变量 WALISSH_SECRET_KEY 覆盖，与 Java 保持一致）
const DEFAULT_SECRET_KEY: &str = "AiSSH2026SecretKey!!";

/// 凭据加解密器（线程安全，可 Clone 共享）
#[derive(Clone)]
pub struct PasswordEncryptor {
    /// AES-256 密钥（32 字节）
    key: [u8; 32],
}

impl PasswordEncryptor {
    /// 从环境变量构造（缺省内置密钥）
    pub fn from_env() -> Self {
        match std::env::var("WALISSH_SECRET_KEY") {
            Ok(key) if !key.trim().is_empty() => Self::new(&key),
            _ => {
                tracing::warn!("未配置 WALISSH_SECRET_KEY 环境变量，使用默认密钥，生产环境请务必配置！");
                Self::new(DEFAULT_SECRET_KEY)
            }
        }
    }

    /// 用指定口令构造（密钥补齐/截断到 32 字节）
    pub fn new(secret: &str) -> Self {
        let mut key = [0u8; 32];
        let bytes = secret.as_bytes();
        let n = bytes.len().min(32);
        key[..n].copy_from_slice(&bytes[..n]);
        PasswordEncryptor { key }
    }

    /// 加密明文，返回 Base64 编码的密文（含 IV 前缀）；空串原样返回
    pub fn encrypt(&self, plaintext: &str) -> Result<String> {
        if plaintext.is_empty() {
            return Ok(plaintext.to_string());
        }
        let cipher = self.cipher()?;
        let nonce = Nonce::<Aes256Gcm>::generate();
        let ciphertext = cipher
            .encrypt(&nonce, plaintext.as_bytes())
            .map_err(|e| anyhow!("密码加密失败: {e}"))?;

        // IV + 密文拼接后 Base64
        let mut combined = Vec::with_capacity(GCM_IV_LENGTH + ciphertext.len());
        combined.extend_from_slice(nonce.as_slice());
        combined.extend_from_slice(&ciphertext);
        Ok(BASE64.encode(&combined))
    }

    /// 解密 Base64 密文，返回明文
    pub fn decrypt(&self, ciphertext: &str) -> Result<String> {
        if ciphertext.is_empty() {
            return Ok(ciphertext.to_string());
        }
        let combined = BASE64
            .decode(ciphertext.as_bytes())
            .context("密文Base64解码失败")?;
        if combined.len() <= GCM_IV_LENGTH {
            return Err(anyhow!("密文长度不足，无法解密"));
        }
        let (iv, encrypted) = combined.split_at(GCM_IV_LENGTH);
        let cipher = self.cipher()?;
        let nonce = Nonce::<Aes256Gcm>::try_from(iv)
            .map_err(|_| anyhow!("IV 长度非法: 期望 {GCM_IV_LENGTH} 字节"))?;
        let plaintext = cipher
            .decrypt(&nonce, encrypted)
            .map_err(|e| anyhow!("密码解密失败(密钥不匹配或数据损坏): {e}"))?;
        String::from_utf8(plaintext).context("解密结果不是合法UTF-8")
    }

    /// 判断字符串是否已是加密后的格式（Base64 且解码长度 > IV_LENGTH，对齐 Java isEncrypted）
    pub fn is_encrypted(&self, value: &str) -> bool {
        if value.is_empty() {
            return false;
        }
        BASE64
            .decode(value.as_bytes())
            .map(|b| b.len() > GCM_IV_LENGTH)
            .unwrap_or(false)
    }

    fn cipher(&self) -> Result<Aes256Gcm> {
        Aes256Gcm::new_from_slice(&self.key).map_err(|e| anyhow!("密钥初始化失败: {e}"))
    }
}
