//! adapter::repository::session_memory — 长期记忆 + 里程碑快照 SQLite 仓储
//!
//! 数据源：本地 SQLite 单文件（复用 data/aissh.db，与 ssh 仓储同库不同表）。
//! rusqlite 同步库，所有 DB 操作经 `tokio::task::spawn_blocking` 包裹，
//! 连接以 `Arc<Mutex<Connection>>` 共享（单写者串行化），WAL 模式读写不串行。
//!
//! 两张表：
//! - `session_memory`：长期记忆（按 session 追加用户原信息 + ai 回复含工具调用）
//! - `session_milestone_snapshot`：里程碑快照（按 session 全量覆盖，重启回填内存）

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use rusqlite::{Connection, Row};

use domain::agent::service::context::{
    MemoryMessage, MileStone, MileStoneType, SessionMemoryRepository, TriggerSource,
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
    created_at  TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    UNIQUE(session_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_session_memory_sid_seq ON session_memory(session_id, seq DESC);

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
"#;

/// 长期记忆 + 里程碑快照 SQLite 仓储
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
}

/// session_memory 行 → MemoryMessage
fn row_to_memory(row: &Row<'_>) -> Result<MemoryMessage> {
    Ok(MemoryMessage {
        role: row.get("role")?,
        content: row.get("content")?,
        tool_name: row.get("tool_name")?,
        tool_args: row.get("tool_args")?,
        tool_result: row.get("tool_result")?,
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

#[async_trait]
impl SessionMemoryRepository for SqliteSessionMemoryRepository {
    async fn load_recent_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<MemoryMessage>> {
        let session_id = session_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<MemoryMessage>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT role, content, tool_name, tool_args, tool_result
                 FROM session_memory
                 WHERE session_id = ?1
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

    async fn append_messages(&self, session_id: &str, msgs: &[MemoryMessage]) -> Result<()> {
        let session_id = session_id.to_string();
        let rows: Vec<(String, String, Option<String>, Option<String>, Option<String>)> = msgs
            .iter()
            .map(|m| {
                (
                    m.role.clone(),
                    m.content.clone(),
                    m.tool_name.clone(),
                    m.tool_args.clone(),
                    m.tool_result.clone(),
                )
            })
            .collect();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut guard = conn.lock();
            let tx = guard.transaction()?;
            // seq 在事务内逐条取 MAX(seq)+1 自增（COALESCE 兜底空表）；
            // 同一事务内前一条 INSERT 对后续可见，故每条都 +1 顺序递增。
            for (role, content, tool_name, tool_args, tool_result) in rows.iter() {
                tx.execute(
                    "INSERT INTO session_memory (session_id, seq, role, content, tool_name, tool_args, tool_result)
                     SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6
                     FROM session_memory WHERE session_id = ?1",
                    rusqlite::params![
                        session_id,
                        role,
                        content,
                        tool_name,
                        tool_args,
                        tool_result,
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
}
