//! dao::long_memory — 长期记忆数据访问对象
//!
//! 同 `data/aissh.db`，自有连接（与 ssh / session_memory 仓储各自开连接的模式一致，WAL 读写不互斥）。
//! rusqlite 为同步库，全部操作经 `tokio::task::spawn_blocking` 包裹。
//!
//! 三张表：
//! - `long_memory`：权威行（flag 作用域 + category + message + confidence + embedding BLOB + keywords）
//! - `long_memory_cursor`：每会话提取游标（COMPLETE 类提取已消费到的 seq）
//! - `long_memory_task`：提取任务（PENDING / DONE / FAILED，断点续消费）

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, Row};

use domain::agent::service::memory::longmemory::model::{
    LongMemoryEntry, LongMemoryTask, MemoryCategory, MemoryStatus, MemoryUpdate, TriggerType,
};

/// 建表迁移（幂等）
const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS long_memory (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    flag            TEXT NOT NULL,
    category        TEXT NOT NULL,
    message         TEXT NOT NULL,
    confidence      REAL NOT NULL DEFAULT 0,
    embedding       BLOB,
    embedding_model TEXT NOT NULL DEFAULT '',
    keywords        TEXT NOT NULL DEFAULT '',
    status          TEXT NOT NULL DEFAULT 'ACTIVE',
    source_task     INTEGER,
    create_at       TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    last_use_at     TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    update_at       TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_long_memory_flag ON long_memory(flag, status);

CREATE TABLE IF NOT EXISTS long_memory_cursor (
    session_id TEXT PRIMARY KEY,
    last_seq   INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS long_memory_task (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL,
    flag            TEXT NOT NULL,
    trigger_type    TEXT NOT NULL,
    trigger_message TEXT NOT NULL DEFAULT '',
    from_seq        INTEGER NOT NULL DEFAULT 0,
    to_seq          INTEGER NOT NULL DEFAULT 0,
    status          TEXT NOT NULL DEFAULT 'PENDING',
    retry_count     INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);
CREATE INDEX IF NOT EXISTS idx_long_memory_task_status ON long_memory_task(status);
"#;

/// 长期记忆 DAO
pub struct LongMemoryDao {
    conn: Arc<Mutex<Connection>>,
}

impl LongMemoryDao {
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
            conn.pragma_update(None, "journal_mode", "WAL")
                .context("设置 WAL 模式失败")?;
            conn.execute_batch(MIGRATIONS).context("执行建表迁移失败")?;
            Ok(conn)
        })
        .await??;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// 按 flag 拉取全部 ACTIVE 条目
    pub async fn query_active(&self, flag: &str) -> Result<Vec<LongMemoryEntry>> {
        let flag = flag.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<LongMemoryEntry>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT id, flag, category, message, confidence, embedding, embedding_model,
                        keywords, status,
                        CAST(strftime('%s', create_at) AS INTEGER),
                        CAST(strftime('%s', last_use_at) AS INTEGER),
                        CAST(strftime('%s', update_at) AS INTEGER)
                   FROM long_memory
                  WHERE flag = ?1 AND status = 'ACTIVE'
                  ORDER BY id",
            )?;
            let mut rows = stmt.query(rusqlite::params![flag])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(row_to_entry(row)?);
            }
            Ok(list)
        })
        .await?
    }

    /// 批量新增（同一事务）
    pub async fn insert_entries(&self, entries: &[LongMemoryEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let conn = self.conn.clone();
        let rows: Vec<EntryRow> = entries.iter().map(EntryRow::from_entry).collect();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut guard = conn.lock();
            let tx = guard.transaction()?;
            for r in &rows {
                tx.execute(
                    "INSERT INTO long_memory
                        (flag, category, message, confidence, embedding, embedding_model,
                         keywords, status, source_task)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    rusqlite::params![
                        r.flag,
                        r.category,
                        r.message,
                        r.confidence,
                        r.embedding,
                        r.embedding_model,
                        r.keywords,
                        r.status,
                        r.source_task,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?
    }

    /// 批量改写（重写 message / confidence / embedding / keywords，并恢复 ACTIVE）
    pub async fn update_entries(&self, updates: &[MemoryUpdate]) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let conn = self.conn.clone();
        let rows: Vec<UpdateRow> = updates.iter().map(UpdateRow::from_update).collect();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut guard = conn.lock();
            let tx = guard.transaction()?;
            for r in &rows {
                tx.execute(
                    "UPDATE long_memory
                        SET message = ?2, confidence = ?3, embedding = ?4,
                            embedding_model = ?5, keywords = ?6, status = 'ACTIVE',
                            update_at = datetime('now','localtime')
                      WHERE id = ?1",
                    rusqlite::params![
                        r.id,
                        r.message,
                        r.confidence,
                        r.embedding,
                        r.embedding_model,
                        r.keywords,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?
    }

    /// 批量逻辑废弃
    pub async fn deprecate_entries(&self, ids: &[i64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.conn.clone();
        let sql = format!(
            "UPDATE long_memory SET status = 'DEPRECATED', update_at = datetime('now','localtime')
              WHERE id IN ({})",
            placeholders(ids.len())
        );
        let ids = ids.to_vec();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let guard = conn.lock();
            let params: Vec<&dyn rusqlite::types::ToSql> = ids
                .iter()
                .map(|i| i as &dyn rusqlite::types::ToSql)
                .collect();
            guard.execute(&sql, params.as_slice())?;
            Ok(())
        })
        .await?
    }

    /// 批量刷新 last_use_at
    pub async fn touch_last_use(&self, ids: &[i64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.conn.clone();
        let sql = format!(
            "UPDATE long_memory SET last_use_at = datetime('now','localtime')
              WHERE id IN ({})",
            placeholders(ids.len())
        );
        let ids = ids.to_vec();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let guard = conn.lock();
            let params: Vec<&dyn rusqlite::types::ToSql> = ids
                .iter()
                .map(|i| i as &dyn rusqlite::types::ToSql)
                .collect();
            guard.execute(&sql, params.as_slice())?;
            Ok(())
        })
        .await?
    }

    /// 入队 REMEMBER 任务
    pub async fn enqueue_remember(&self, flag: &str, trigger_message: &str) -> Result<i64> {
        let flag = flag.to_string();
        let trigger_message = trigger_message.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let guard = conn.lock();
            guard.execute(
                "INSERT INTO long_memory_task
                    (session_id, flag, trigger_type, trigger_message)
                 VALUES ('', ?1, 'REMEMBER', ?2)",
                rusqlite::params![flag, trigger_message],
            )?;
            Ok(guard.last_insert_rowid())
        })
        .await?
    }

    /// 入队 COMPLETE 任务（事务内：写任务 + 游标推进）
    pub async fn enqueue_complete(
        &self,
        session_id: &str,
        flag: &str,
        to_seq: i64,
    ) -> Result<i64> {
        let session_id = session_id.to_string();
        let flag = flag.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<i64> {
            let mut guard = conn.lock();
            let tx = guard.transaction()?;
            let from_seq: i64 = tx
                .query_row(
                    "SELECT last_seq FROM long_memory_cursor WHERE session_id = ?1",
                    rusqlite::params![session_id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or(0);
            tx.execute(
                "INSERT INTO long_memory_task
                    (session_id, flag, trigger_type, from_seq, to_seq)
                 VALUES (?1, ?2, 'COMPLETE', ?3, ?4)",
                rusqlite::params![session_id, flag, from_seq, to_seq],
            )?;
            let task_id = tx.last_insert_rowid();
            // 游标推进与任务落库原子（同一事务）
            tx.execute(
                "INSERT INTO long_memory_cursor (session_id, last_seq) VALUES (?1, ?2)
                 ON CONFLICT(session_id) DO UPDATE SET last_seq = excluded.last_seq",
                rusqlite::params![session_id, to_seq],
            )?;
            tx.commit()?;
            Ok(task_id)
        })
        .await?
    }

    /// 按 id 读取任务
    pub async fn load_task(&self, task_id: i64) -> Result<Option<LongMemoryTask>> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<LongMemoryTask>> {
            let guard = conn.lock();
            let task = guard
                .query_row(
                    "SELECT id, session_id, flag, trigger_type, trigger_message, from_seq, to_seq
                       FROM long_memory_task WHERE id = ?1",
                    rusqlite::params![task_id],
                    row_to_task,
                )
                .optional()?;
            Ok(task)
        })
        .await?
    }

    /// 待消费任务（PENDING，或 FAILED 且 retry_count < max_retry）
    pub async fn pending_tasks(&self, max_retry: i32) -> Result<Vec<LongMemoryTask>> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<LongMemoryTask>> {
            let guard = conn.lock();
            let mut stmt = guard.prepare(
                "SELECT id, session_id, flag, trigger_type, trigger_message, from_seq, to_seq
                   FROM long_memory_task
                  WHERE status = 'PENDING' OR (status = 'FAILED' AND retry_count < ?1)
                  ORDER BY id",
            )?;
            let mut rows = stmt.query(rusqlite::params![max_retry])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(row_to_task(row)?);
            }
            Ok(list)
        })
        .await?
    }

    /// 结束任务：ok=true → DONE；ok=false → FAILED 且 retry_count+1
    pub async fn finish_task(&self, task_id: i64, ok: bool) -> Result<()> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let guard = conn.lock();
            if ok {
                guard.execute(
                    "UPDATE long_memory_task
                        SET status = 'DONE', updated_at = datetime('now','localtime')
                      WHERE id = ?1",
                    rusqlite::params![task_id],
                )?;
            } else {
                guard.execute(
                    "UPDATE long_memory_task
                        SET status = 'FAILED', retry_count = retry_count + 1,
                            updated_at = datetime('now','localtime')
                      WHERE id = ?1",
                    rusqlite::params![task_id],
                )?;
            }
            Ok(())
        })
        .await?
    }
}

/// `?1, ?2, ...` 占位符串
fn placeholders(n: usize) -> String {
    (1..=n)
        .map(|i| format!("?{}", i))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 新增行载荷（embedding 已编码为 BLOB）
struct EntryRow {
    flag: String,
    category: String,
    message: String,
    confidence: f64,
    embedding: Option<Vec<u8>>,
    embedding_model: String,
    keywords: String,
    status: String,
    source_task: Option<i64>,
}

impl EntryRow {
    fn from_entry(e: &LongMemoryEntry) -> Self {
        Self {
            flag: e.flag.clone(),
            category: e.category.as_str().to_string(),
            message: e.message.clone(),
            confidence: e.confidence,
            embedding: e.embedding.as_ref().map(|v| encode_blob(v)),
            embedding_model: e.embedding_model.clone(),
            keywords: e.keywords.join(" "),
            status: e.status.as_str().to_string(),
            source_task: None,
        }
    }
}

/// 更新行载荷
struct UpdateRow {
    id: i64,
    message: String,
    confidence: f64,
    embedding: Option<Vec<u8>>,
    embedding_model: String,
    keywords: String,
}

impl UpdateRow {
    fn from_update(u: &MemoryUpdate) -> Self {
        Self {
            id: u.id,
            message: u.message.clone(),
            confidence: u.confidence,
            embedding: u.embedding.as_ref().map(|v| encode_blob(v)),
            embedding_model: u.embedding_model.clone(),
            keywords: u.keywords.join(" "),
        }
    }
}

/// long_memory 行 → LongMemoryEntry
fn row_to_entry(row: &Row<'_>) -> rusqlite::Result<LongMemoryEntry> {
    let blob: Option<Vec<u8>> = row.get("embedding")?;
    let keywords: String = row.get("keywords")?;
    Ok(LongMemoryEntry {
        id: row.get("id")?,
        flag: row.get("flag")?,
        category: MemoryCategory::parse(&row.get::<_, String>("category")?),
        message: row.get("message")?,
        confidence: row.get("confidence")?,
        status: MemoryStatus::parse(&row.get::<_, String>("status")?),
        embedding: blob.as_deref().map(decode_blob),
        embedding_model: row.get("embedding_model")?,
        keywords: keywords
            .split_whitespace()
            .map(|s| s.to_string())
            .collect(),
        created_ts: row.get(9)?,
        last_use_ts: row.get(10)?,
        updated_ts: row.get(11)?,
    })
}

/// long_memory_task 行 → LongMemoryTask
fn row_to_task(row: &Row<'_>) -> rusqlite::Result<LongMemoryTask> {
    Ok(LongMemoryTask {
        id: row.get("id")?,
        session_id: row.get("session_id")?,
        flag: row.get("flag")?,
        trigger_type: TriggerType::parse(&row.get::<_, String>("trigger_type")?),
        trigger_message: row.get("trigger_message")?,
        from_seq: row.get("from_seq")?,
        to_seq: row.get("to_seq")?,
    })
}

/// `Vec<f32>` → 小端 BLOB
fn encode_blob(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for f in v {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
}

/// 小端 BLOB → `Vec<f32>`
fn decode_blob(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(flag: &str, message: &str) -> LongMemoryEntry {
        LongMemoryEntry {
            id: 0,
            flag: flag.to_string(),
            category: MemoryCategory::Fact,
            message: message.to_string(),
            confidence: 90.0,
            status: MemoryStatus::Active,
            embedding: Some(vec![0.1_f32, 0.2, 0.3]),
            embedding_model: "m".to_string(),
            keywords: vec!["服务器".to_string(), "ip".to_string()],
            created_ts: 0,
            last_use_ts: 0,
            updated_ts: 0,
        }
    }

    #[test]
    fn blob_roundtrip() {
        let v = vec![0.5_f32, -1.25, 3.0];
        let blob = encode_blob(&v);
        assert_eq!(blob.len(), 12);
        assert_eq!(decode_blob(&blob), v);
    }

    #[test]
    fn placeholders_count() {
        assert_eq!(placeholders(3), "?1, ?2, ?3");
    }

    #[tokio::test]
    async fn crud_and_task_flow() {
        let path = std::env::temp_dir().join(format!(
            "aissh_long_memory_test_{}_{}.db",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_file(&path);
        let dao = LongMemoryDao::open(&path).await.unwrap();

        // 新增 + 查询（含 BLOB/时间戳解码）
        dao.insert_entries(&[sample_entry("u:conn", "服务器 IP 为 1.2.3.4")])
            .await
            .unwrap();
        let list = dao.query_active("u:conn").await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].message, "服务器 IP 为 1.2.3.4");
        assert_eq!(list[0].embedding, Some(vec![0.1_f32, 0.2, 0.3]));
        assert_eq!(list[0].keywords, vec!["服务器", "ip"]);
        assert!(list[0].created_ts > 0, "时间戳应成功转为 unix 秒");

        // 改写 + 废弃
        let id = list[0].id;
        dao.update_entries(&[MemoryUpdate {
            id,
            message: "服务器 IP 为 5.6.7.8".to_string(),
            confidence: 95.0,
            embedding: None,
            embedding_model: String::new(),
            keywords: vec!["ip".to_string()],
        }])
        .await
        .unwrap();
        let list = dao.query_active("u:conn").await.unwrap();
        assert_eq!(list[0].message, "服务器 IP 为 5.6.7.8");
        assert!(list[0].embedding.is_none());

        dao.deprecate_entries(&[id]).await.unwrap();
        assert!(dao.query_active("u:conn").await.unwrap().is_empty());

        // 任务 + 游标：第二次 COMPLETE 的 from_seq 应等于上次 to_seq
        let t_remember = dao.enqueue_remember("u:conn", "请记住这个 IP").await.unwrap();
        let t1 = dao.enqueue_complete("s1", "u:conn", 44).await.unwrap();
        let t2 = dao.enqueue_complete("s1", "u:conn", 88).await.unwrap();
        assert_eq!(dao.load_task(t2).await.unwrap().unwrap().from_seq, 44);

        let pending = dao.pending_tasks(3).await.unwrap();
        assert_eq!(pending.len(), 3);

        dao.finish_task(t_remember, true).await.unwrap();
        dao.finish_task(t1, false).await.unwrap();
        let pending = dao.pending_tasks(3).await.unwrap();
        assert_eq!(pending.len(), 2, "DONE 任务不再待消费");

        // 重试达上限后不再派发（毒丸保护）
        for _ in 0..2 {
            dao.finish_task(t1, false).await.unwrap();
        }
        let pending = dao.pending_tasks(3).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, t2);

        let _ = std::fs::remove_file(&path);
    }

    fn now_millis() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    }
}
