//! adapter::repository::session_memory — 会话记忆 + 里程碑快照 SQLite 仓储
//!
//! 数据源：本地 SQLite 单文件（复用 data/aissh.db，与 ssh 仓储同库不同表）。
//! rusqlite 同步库，所有 DB 操作经 `tokio::task::spawn_blocking` 包裹，
//! 连接以 `Arc<Mutex<Connection>>` 共享（单写者串行化），WAL 模式读写不串行。
//!
//! 三张表：
//! - `session_memory`：会话记忆（按 session 追加用户原信息 + ai 回复含工具调用）
//! - `session_milestone_snapshot`：里程碑快照（按 session 全量覆盖，重启回填内存）
//! - `session_meta`：会话元数据（归属 + 标题，按用户列会话清单）
//!
//! > 长期记忆（`long_memory` / `long_memory_cursor` / `long_memory_task`）由
//! > [super::long_memory::SqliteLongMemoryRepository] 承载，同库不同表。

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use rusqlite::{Connection, Row};

use domain::agent::service::context::{
    MileStone, MileStoneType, SessionMemoryMessage, SessionMemoryRepository, SessionMeta,
    TriggerSource,
};

/// 建表迁移（幂等，与 ssh 仓储同库）
const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS session_memory (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id  TEXT NOT NULL,
    seq         INTEGER NOT NULL,
    role        TEXT NOT NULL,
    content     TEXT NOT NULL DEFAULT '',
    tool_name   TEXT,
    tool_args   TEXT,
    tool_result TEXT,
    message_id  TEXT,
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    UNIQUE(session_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_session_memory_sid_seq ON session_memory(session_id, seq DESC);

-- 存量脏数据清理（幂等，随时间自然成为 no-op）：
-- 1) role 非法（旧 bug：StepStart/CompletionCall 落成 role='' 空壳）
-- 2) 无正文且无任何工具载荷（空 assistant 行 / ToolResult 字段错配产生的空壳 tool 行）
-- 保留：真 user/assistant 文本行、ToolCall 行（tool_args 非空）、ToolResult 行（tool_result 非空）
DELETE FROM session_memory
 WHERE role NOT IN ('user', 'assistant', 'tool', 'system', 'trace')
    OR (content = '' AND tool_args IS NULL AND tool_result IS NULL);

CREATE TABLE IF NOT EXISTS session_milestone_snapshot (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id   TEXT NOT NULL,
    stone_id     INTEGER NOT NULL,
    mtype        INTEGER NOT NULL,
    source       INTEGER NOT NULL,
    summary      TEXT NOT NULL,
    evidence     TEXT NOT NULL DEFAULT '',
    anchor_index INTEGER NOT NULL,
    turn         INTEGER NOT NULL,
    confidence  REAL NOT NULL,
    tool_name    TEXT,
    updated_at   TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_milestone_sid ON session_milestone_snapshot(session_id);

-- 会话元数据表：首轮对话写入归属(user/agent)+标题(首个问题前缀),后续轮仅刷新 updated_at
CREATE TABLE IF NOT EXISTS session_meta (
    session_id TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL,
    agent_id   TEXT NOT NULL,
    title      TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_session_meta_user ON session_meta(user_id, updated_at DESC);
"#;

/// 会话记忆 + 里程碑快照 SQLite 仓储
pub struct SqliteSessionMemoryRepository {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteSessionMemoryRepository {
    /// 打开（或创建）数据库并执行迁移（复用 ssh 仓储同库）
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
            conn.pragma_update(None, "journal_mode", "WAL")
                .context("设置 WAL 模式失败")?;
            conn.execute_batch(MIGRATIONS).context("执行建表迁移失败")?;
            // 存量库补列：SQLite 的 ADD COLUMN 不支持 IF NOT EXISTS，
            // 先查 PRAGMA table_info 再决定是否 ALTER（幂等）。
            let has_message_id = {
                let mut stmt = conn.prepare("PRAGMA table_info(session_memory)")?;
                let mut rows = stmt.query([])?;
                let mut found = false;
                while let Some(row) = rows.next()? {
                    let name: String = row.get(1)?;
                    if name == "message_id" {
                        found = true;
                        break;
                    }
                }
                found
            };
            if !has_message_id {
                conn.execute_batch("ALTER TABLE session_memory ADD COLUMN message_id TEXT")
                    .context("存量库补 message_id 列失败")?;
            }
            Ok(conn)
        })
        .await??;

        Ok(SqliteSessionMemoryRepository {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// 便捷构造：用默认 db 路径（data/aissh.db）打开（复用 ssh 仓储路径）
    pub async fn open_default() -> Result<Self> {
        Self::open(&super::ssh::default_db_path()).await
    }

    /// 读取最近 limit 条消息（时间正序）
    ///
    /// - `include_trace = false`：模型上下文口径，排除 `role = 'trace'` 展示行；
    /// - `include_trace = true` ：历史展示口径，含 trace 行（子代理事件回放数据）。
    async fn load_messages(
        &self,
        session_id: &str,
        limit: usize,
        include_trace: bool,
    ) -> Result<Vec<SessionMemoryMessage>> {
        let session_id = session_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<SessionMemoryMessage>> {
            let guard = conn.lock();
            let sql = if include_trace {
                "SELECT role, content, tool_name, tool_args, tool_result, message_id, created_at
                   FROM session_memory
                  WHERE session_id = ?1
                  ORDER BY seq DESC
                  LIMIT ?2"
            } else {
                "SELECT role, content, tool_name, tool_args, tool_result, message_id, created_at
                   FROM session_memory
                  WHERE session_id = ?1 AND role <> 'trace'
                  ORDER BY seq DESC
                  LIMIT ?2"
            };
            let mut stmt = guard.prepare(sql)?;
            let mut rows = stmt.query(rusqlite::params![session_id, limit as i64])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(row_to_memory(row)?);
            }
            // DESC 取最近 N 条后反转成时间正序
            list.reverse();
            Ok(list)
        })
        .await?
    }

    /// 读取最近 limit 条用户消息（`role = 'user'`，时间正序）
    ///
    /// 供 `RecentUserMessagesProvider` 富化用：SQL 层按角色精确过滤，
    /// 不为凑条数拉取 assistant/tool 行。
    async fn load_user_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<SessionMemoryMessage>> {
        let session_id = session_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<SessionMemoryMessage>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT role, content, tool_name, tool_args, tool_result, message_id, created_at
                   FROM session_memory
                  WHERE session_id = ?1 AND role = 'user'
                  ORDER BY seq DESC
                  LIMIT ?2",
            )?;
            let mut rows = stmt.query(rusqlite::params![session_id, limit as i64])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(row_to_memory(row)?);
            }
            // DESC 取最近 N 条后反转成时间正序
            list.reverse();
            Ok(list)
        })
        .await?
    }

    /// 读取 `(from_seq_exclusive, to_seq_inclusive]` 区间消息（时间正序，排除 trace 行）
    ///
    /// 供长期记忆 COMPLETE 任务提取区间用。
    async fn load_messages_range(
        &self,
        session_id: &str,
        from_seq_exclusive: i64,
        to_seq_inclusive: i64,
    ) -> Result<Vec<SessionMemoryMessage>> {
        let session_id = session_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<SessionMemoryMessage>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT role, content, tool_name, tool_args, tool_result, message_id, created_at
                   FROM session_memory
                  WHERE session_id = ?1 AND seq > ?2 AND seq <= ?3 AND role <> 'trace'
                  ORDER BY seq ASC",
            )?;
            let mut rows =
                stmt.query(rusqlite::params![session_id, from_seq_exclusive, to_seq_inclusive])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(row_to_memory(row)?);
            }
            Ok(list)
        })
        .await?
    }

    /// 读取该 session 当前最大 seq（无记录返回 0）
    async fn load_max_seq(&self, session_id: &str) -> Result<i64> {
        let session_id = session_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let guard = conn.lock();
            let seq: i64 = guard
                .query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM session_memory WHERE session_id = ?1",
                    rusqlite::params![session_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            Ok(seq)
        })
        .await?
    }
}

/// session_memory 行 → SessionMemoryMessage
fn row_to_memory(row: &Row<'_>) -> Result<SessionMemoryMessage> {
    Ok(SessionMemoryMessage {
        role: row.get("role")?,
        content: row.get("content")?,
        tool_name: row.get("tool_name")?,
        tool_args: row.get("tool_args")?,
        tool_result: row.get("tool_result")?,
        message_id: row.get("message_id")?,
        created_at: row.get("created_at")?,
    })
}

/// session_milestone_snapshot 行 → MileStone
fn row_to_milestone(row: &Row<'_>) -> Result<MileStone> {
    let mtype_code: i64 = row.get("mtype")?;
    let source_code: i64 = row.get("source")?;
    let stone_id: i64 = row.get("stone_id")?;
    let anchor_index: i64 = row.get("anchor_index")?;
    let turn: i64 = row.get("turn")?;
    Ok(MileStone {
        id: stone_id as u64,
        mtype: MileStoneType::from_code(mtype_code as i32),
        source: TriggerSource::from_code(source_code as i32),
        summary: row.get("summary")?,
        evidence: row.get("evidence")?,
        anchor_index: anchor_index as usize,
        turn: turn as usize,
        confidence: row.get("confidence")?,
        tool_name: row.get("tool_name")?,
    })
}

/// session_meta 行 → SessionMeta
fn row_to_session_meta(row: &Row<'_>) -> Result<SessionMeta> {
    Ok(SessionMeta {
        session_id: row.get("session_id")?,
        user_id: row.get("user_id")?,
        agent_id: row.get("agent_id")?,
        title: row.get("title")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

#[async_trait]
impl SessionMemoryRepository for SqliteSessionMemoryRepository {
    async fn load_recent_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<SessionMemoryMessage>> {
        self.load_messages(session_id, limit, false).await
    }

    async fn load_display_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<SessionMemoryMessage>> {
        self.load_messages(session_id, limit, true).await
    }

    async fn load_recent_user_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<SessionMemoryMessage>> {
        self.load_user_messages(session_id, limit).await
    }

    async fn load_messages_range(
        &self,
        session_id: &str,
        from_seq_exclusive: i64,
        to_seq_inclusive: i64,
    ) -> Result<Vec<SessionMemoryMessage>> {
        Self::load_messages_range(self, session_id, from_seq_exclusive, to_seq_inclusive).await
    }

    async fn load_max_seq(&self, session_id: &str) -> Result<i64> {
        Self::load_max_seq(self, session_id).await
    }

    async fn append_messages(
        &self,
        session_id: &str,
        msgs: &[SessionMemoryMessage],
    ) -> Result<()> {
        let session_id = session_id.to_string();
        let rows: Vec<(
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        )> = msgs
            .iter()
            .map(|m| {
                (
                    m.role.clone(),
                    m.content.clone(),
                    m.tool_name.clone(),
                    m.tool_args.clone(),
                    m.tool_result.clone(),
                    m.message_id.clone(),
                )
            })
            .collect();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut guard = conn.lock();
            let tx = guard.transaction()?;
            // seq 在事务内逐条取 MAX(seq)+1 自增（COALESCE 兜底空表）；
            // 同一事务内前一条 INSERT 对后续可见，故每条都 +1 顺序递增。
            for (role, content, tool_name, tool_args, tool_result, message_id) in rows.iter() {
                tx.execute(
                    "INSERT INTO session_memory
                        (session_id, seq, role, content, tool_name, tool_args, tool_result, message_id)
                     SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6, ?7
                     FROM session_memory WHERE session_id = ?1",
                    rusqlite::params![
                        session_id,
                        role,
                        content,
                        tool_name,
                        tool_args,
                        tool_result,
                        message_id,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?
    }

    async fn load_milestones(&self, session_id: &str) -> Result<Vec<MileStone>> {
        let session_id = session_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<MileStone>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT stone_id, mtype, source, summary, evidence, anchor_index,
                        turn, confidence, tool_name
                 FROM session_milestone_snapshot
                 WHERE session_id = ?1
                 ORDER BY id",
            )?;
            let mut rows = stmt.query(rusqlite::params![session_id])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(row_to_milestone(row)?);
            }
            Ok(list)
        })
        .await?
    }

    async fn save_milestones(&self, session_id: &str, stones: &[MileStone]) -> Result<()> {
        let session_id = session_id.to_string();
        let rows: Vec<(i64, i32, i32, String, String, i64, i64, f64, Option<String>)> = stones
            .iter()
            .map(|s| {
                (
                    s.id as i64,
                    s.mtype.code(),
                    s.source.code(),
                    s.summary.clone(),
                    s.evidence.clone(),
                    s.anchor_index as i64,
                    s.turn as i64,
                    s.confidence,
                    s.tool_name.clone(),
                )
            })
            .collect();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut guard = conn.lock();
            let tx = guard.transaction()?;
            tx.execute(
                "DELETE FROM session_milestone_snapshot WHERE session_id = ?1",
                rusqlite::params![session_id],
            )?;
            for (stone_id, mtype, source, summary, evidence, anchor_index, turn, confidence, tool_name) in &rows {
                tx.execute(
                    "INSERT INTO session_milestone_snapshot
                        (session_id, stone_id, mtype, source, summary, evidence,
                         anchor_index, turn, confidence, tool_name)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    rusqlite::params![
                        session_id,
                        stone_id,
                        mtype,
                        source,
                        summary,
                        evidence,
                        anchor_index,
                        turn,
                        confidence,
                        tool_name,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?
    }

    async fn upsert_session_meta(&self, meta: &SessionMeta) -> Result<()> {
        let session_id = meta.session_id.clone();
        let user_id = meta.user_id.clone();
        let agent_id = meta.agent_id.clone();
        let title = meta.title.clone();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let guard = conn.lock();
            // 冲突(非首轮)时仅刷新 updated_at，title/归属保持首次写入值
            guard.execute(
                "INSERT INTO session_meta (session_id, user_id, agent_id, title)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(session_id) DO UPDATE SET updated_at = datetime('now','localtime')",
                rusqlite::params![session_id, user_id, agent_id, title],
            )?;
            Ok(())
        })
        .await?
    }

    async fn list_sessions_by_user(&self, user_id: &str) -> Result<Vec<SessionMeta>> {
        let user_id = user_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<SessionMeta>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT session_id, user_id, agent_id, title, created_at, updated_at
                 FROM session_meta
                 WHERE user_id = ?1
                 ORDER BY updated_at DESC, session_id DESC",
            )?;
            let mut rows = stmt.query(rusqlite::params![user_id])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(row_to_session_meta(row)?);
            }
            Ok(list)
        })
        .await?
    }
}
