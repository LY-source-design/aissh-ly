//! adapter::repository::ssh — SSH 连接 SQLite 仓储（对齐 Java SshConnectionRepository + MyBatis mapper）
//!
//! 数据源：本地 SQLite 单文件（根目录 data/aissh.db，可用环境变量 AISSH_DB_PATH 覆盖）。
//! 密码以 AES-256-GCM 加密后入库（对齐 Java PasswordEncryptor 策略）；
//! private_key 列仅存私钥文件路径（私钥内容不落库，随密码一并加密存储）。
//!
//! rusqlite 为同步库，所有数据库操作通过 `tokio::task::spawn_blocking` 包裹，
//! 连接本体以 `Arc<Mutex<Connection>>` 共享（SQLite 单写者，串行化访问）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use rusqlite::{Connection, Row};

use domain::ssh::entity::{AuthType, ConnectionStatus, SshConnection, SshConnectionConfig};
use domain::ssh::port::SshConnectionRepository;

use crate::security::PasswordEncryptor;

/// 默认数据库文件（工作区根目录 data/aissh.db）
pub fn default_db_path() -> PathBuf {
    if let Ok(path) = std::env::var("AISSH_DB_PATH") {
        if !path.trim().is_empty() {
            return PathBuf::from(path);
        }
    }
    // infrastructure crate 位于 <root>/crates/infrastructure，根目录需再上跳一级
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("data")
        .join("aissh.db")
}

/// 建表迁移（幂等，启动时执行；对齐 Java MySQL 表结构，SQLite 方言）
const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS ssh_connection (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    connection_id   TEXT NOT NULL UNIQUE,
    connection_name TEXT NOT NULL,
    host            TEXT NOT NULL,
    port            INTEGER NOT NULL DEFAULT 22,
    username        TEXT NOT NULL,
    auth_type       INTEGER NOT NULL DEFAULT 1,
    password        TEXT,
    private_key     TEXT,
    encrypted       INTEGER NOT NULL DEFAULT 0,
    status          INTEGER NOT NULL DEFAULT 0,
    user_id         TEXT NOT NULL DEFAULT 'default',
    created_at      TEXT NOT NULL DEFAULT (datetime('now', 'localtime')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now', 'localtime')),
    deleted         INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS ssh_connection_config (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT,
    connection_id          TEXT NOT NULL UNIQUE,
    connect_timeout        INTEGER NOT NULL DEFAULT 10,
    keepalive_interval     INTEGER NOT NULL DEFAULT 60,
    startup_command        TEXT,
    compression            INTEGER NOT NULL DEFAULT 0,
    strict_host_key_check  INTEGER NOT NULL DEFAULT 1,
    known_hosts            TEXT,
    updated_at             TEXT NOT NULL DEFAULT (datetime('now', 'localtime'))
);
"#;

/// 入库行（实体明文 → 持久化形态，凭据已加密）
struct ConnectionRow {
    connection_id: String,
    connection_name: String,
    host: String,
    port: i32,
    username: String,
    auth_type: i32,
    password: Option<String>,
    /// 私钥文件路径（非私钥内容）
    private_key: Option<String>,
    encrypted: bool,
    status: i32,
    user_id: String,
}

/// SSH 连接 SQLite 仓储
pub struct SqliteSshConnectionRepository {
    conn: Arc<Mutex<Connection>>,
    encryptor: PasswordEncryptor,
}

impl SqliteSshConnectionRepository {
    /// 打开（或创建）数据库并执行迁移
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建数据库目录失败: {}", parent.display()))?;
        }

        let db_path = path.to_path_buf();
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            let conn = Connection::open(&db_path)
                .with_context(|| format!("打开数据库失败: {}", db_path.display()))?;
            conn.busy_timeout(std::time::Duration::from_secs(5))
                .context("设置 busy_timeout 失败")?;
            // WAL 模式提升读写并发（单写者下的读不阻塞）
            conn.pragma_update(None, "journal_mode", "WAL")
                .context("设置 WAL 模式失败")?;
            conn.execute_batch(MIGRATIONS).context("执行建表迁移失败")?;
            Ok(conn)
        })
        .await??;

        Ok(SqliteSshConnectionRepository {
            conn: Arc::new(Mutex::new(conn)),
            encryptor: PasswordEncryptor::from_env(),
        })
    }

    /// 实体 → 入库行（对齐 Java toPO：凭据未加密则加密，encrypted 标记置位）
    fn to_row(&self, entity: &SshConnection) -> Result<ConnectionRow> {
        let mut encrypted = entity.encrypted;

        let mut password = entity.password.clone();
        if let Some(p) = &password {
            if !p.is_empty() && !self.encryptor.is_encrypted(p) {
                password = Some(self.encryptor.encrypt(p)?);
                encrypted = true;
            }
        }

        let mut private_key = entity.private_key.clone();
        if let Some(k) = &private_key {
            if !k.is_empty() && !self.encryptor.is_encrypted(k) {
                private_key = Some(self.encryptor.encrypt(k)?);
                encrypted = true;
            }
        }

        Ok(ConnectionRow {
            connection_id: entity.connection_id.clone(),
            connection_name: entity.connection_name.clone(),
            host: entity.host.clone(),
            port: entity.port,
            username: entity.username.clone(),
            auth_type: entity.auth_type.code(),
            password,
            private_key,
            encrypted,
            status: entity.status.code(),
            user_id: entity.user_id.clone(),
        })
    }
}

/// 行 → 实体（对齐 Java toEntity：encrypted=1 时解密凭据）
fn row_to_entity(row: &Row<'_>, encryptor: &PasswordEncryptor) -> Result<SshConnection> {
    let encrypted: bool = row.get("encrypted")?;

    let mut password: Option<String> = row.get("password")?;
    let mut private_key: Option<String> = row.get("private_key")?;

    if encrypted {
        if let Some(p) = &password {
            if !p.is_empty() {
                password = Some(encryptor.decrypt(p)?);
            }
        }
        if let Some(k) = &private_key {
            if !k.is_empty() {
                private_key = Some(encryptor.decrypt(k)?);
            }
        }
    }

    let auth_type: i32 = row.get("auth_type")?;
    let status: i32 = row.get("status")?;
    let deleted: bool = row.get("deleted")?;

    Ok(SshConnection {
        id: Some(row.get("id")?),
        connection_id: row.get("connection_id")?,
        connection_name: row.get("connection_name")?,
        host: row.get("host")?,
        port: row.get("port")?,
        username: row.get("username")?,
        auth_type: AuthType::from_code(auth_type),
        password,
        private_key,
        encrypted,
        status: ConnectionStatus::from_code(status),
        user_id: row.get("user_id")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        deleted,
    })
}

#[async_trait]
impl SshConnectionRepository for SqliteSshConnectionRepository {
    async fn save_connection(&self, entity: &SshConnection) -> Result<()> {
        let row = self.to_row(entity)?;
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            conn.lock().execute(
                "INSERT INTO ssh_connection (
                    connection_id, connection_name, host, port, username, auth_type,
                    password, private_key, encrypted, status, user_id, deleted
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0)",
                rusqlite::params![
                    row.connection_id,
                    row.connection_name,
                    row.host,
                    row.port,
                    row.username,
                    row.auth_type,
                    row.password,
                    row.private_key,
                    row.encrypted,
                    row.status,
                    row.user_id,
                ],
            )?;
            Ok(())
        })
        .await?
    }

    async fn update_connection(&self, entity: &SshConnection) -> Result<()> {
        let row = self.to_row(entity)?;
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            conn.lock().execute(
                "UPDATE ssh_connection SET
                    connection_name = ?1, host = ?2, port = ?3, username = ?4, auth_type = ?5,
                    password = ?6, private_key = ?7, encrypted = ?8, status = ?9,
                    updated_at = datetime('now', 'localtime')
                 WHERE connection_id = ?10 AND deleted = 0",
                rusqlite::params![
                    row.connection_name,
                    row.host,
                    row.port,
                    row.username,
                    row.auth_type,
                    row.password,
                    row.private_key,
                    row.encrypted,
                    row.status,
                    row.connection_id,
                ],
            )?;
            Ok(())
        })
        .await?
    }

    async fn update_status(&self, connection_id: &str, status: ConnectionStatus) -> Result<()> {
        let connection_id = connection_id.to_string();
        let status_code = status.code();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            conn.lock().execute(
                "UPDATE ssh_connection SET status = ?1, updated_at = datetime('now', 'localtime')
                 WHERE connection_id = ?2 AND deleted = 0",
                rusqlite::params![status_code, connection_id],
            )?;
            Ok(())
        })
        .await?
    }

    async fn delete_connection(&self, connection_id: &str) -> Result<()> {
        let connection_id = connection_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            conn.lock().execute(
                "UPDATE ssh_connection SET deleted = 1 WHERE connection_id = ?1",
                rusqlite::params![connection_id],
            )?;
            Ok(())
        })
        .await?
    }

    async fn query_connection_by_id(&self, connection_id: &str) -> Result<Option<SshConnection>> {
        let connection_id = connection_id.to_string();
        let conn = self.conn.clone();
        let encryptor = self.encryptor.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<SshConnection>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT id, connection_id, connection_name, host, port, username, auth_type,
                        password, private_key, encrypted, status, user_id, created_at, updated_at, deleted
                 FROM ssh_connection
                 WHERE connection_id = ?1 AND deleted = 0",
            )?;
            let mut rows = stmt.query(rusqlite::params![connection_id])?;
            match rows.next()? {
                Some(row) => Ok(Some(row_to_entity(row, &encryptor)?)),
                None => Ok(None),
            }
        })
        .await?
    }

    async fn query_connection_list_by_user_id(&self, user_id: &str) -> Result<Vec<SshConnection>> {
        let user_id = user_id.to_string();
        let conn = self.conn.clone();
        let encryptor = self.encryptor.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<SshConnection>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT id, connection_id, connection_name, host, port, username, auth_type,
                        password, private_key, encrypted, status, user_id, created_at, updated_at, deleted
                 FROM ssh_connection
                 WHERE user_id = ?1 AND deleted = 0
                 ORDER BY created_at DESC",
            )?;
            let mut rows = stmt.query(rusqlite::params![user_id])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(row_to_entity(row, &encryptor)?);
            }
            Ok(list)
        })
        .await?
    }

    async fn save_connection_config(&self, entity: &SshConnectionConfig) -> Result<()> {
        let connection_id = entity.connection_id.clone();
        let connect_timeout = entity.connect_timeout;
        let keepalive_interval = entity.keepalive_interval;
        let startup_command = entity.startup_command.clone();
        let compression = entity.compression;
        let strict_host_key_check = entity.strict_host_key_check;
        let known_hosts = entity.known_hosts.clone();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            conn.lock().execute(
                "INSERT INTO ssh_connection_config (
                    connection_id, connect_timeout, keepalive_interval, startup_command,
                    compression, strict_host_key_check, known_hosts
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(connection_id) DO UPDATE SET
                    connect_timeout = excluded.connect_timeout,
                    keepalive_interval = excluded.keepalive_interval,
                    startup_command = excluded.startup_command,
                    compression = excluded.compression,
                    strict_host_key_check = excluded.strict_host_key_check,
                    known_hosts = excluded.known_hosts,
                    updated_at = datetime('now', 'localtime')",
                rusqlite::params![
                    connection_id,
                    connect_timeout,
                    keepalive_interval,
                    startup_command,
                    compression,
                    strict_host_key_check,
                    known_hosts,
                ],
            )?;
            Ok(())
        })
        .await?
    }

    async fn query_connection_config_by_id(
        &self,
        connection_id: &str,
    ) -> Result<Option<SshConnectionConfig>> {
        let connection_id = connection_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<SshConnectionConfig>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT id, connection_id, connect_timeout, keepalive_interval, startup_command,
                        compression, strict_host_key_check, known_hosts, updated_at
                 FROM ssh_connection_config
                 WHERE connection_id = ?1",
            )?;
            let mut rows = stmt.query(rusqlite::params![connection_id])?;
            match rows.next()? {
                Some(row) => Ok(Some(SshConnectionConfig {
                    id: Some(row.get("id")?),
                    connection_id: row.get("connection_id")?,
                    connect_timeout: row.get("connect_timeout")?,
                    keepalive_interval: row.get("keepalive_interval")?,
                    startup_command: row.get("startup_command")?,
                    compression: row.get("compression")?,
                    strict_host_key_check: row.get("strict_host_key_check")?,
                    known_hosts: row.get("known_hosts")?,
                    updated_at: row.get("updated_at")?,
                })),
                None => Ok(None),
            }
        })
        .await?
    }
}
