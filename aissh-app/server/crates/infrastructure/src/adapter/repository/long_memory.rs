//! adapter::repository::long_memory — 长期记忆仓储实现
//!
//! 实现 domain `LongMemoryRepository`：委托 [LongMemoryDao](../../../dao/long_memory.rs)
//! 完成 SQL，本层只做端口方法到 DAO 方法的映射。

use std::sync::Arc;

use async_trait::async_trait;

use domain::agent::adapter::repository::LongMemoryRepository;
use domain::agent::service::memory::longmemory::model::{
    LongMemoryEntry, LongMemoryTask, MemoryUpdate,
};

use crate::dao::long_memory::LongMemoryDao;

/// SQLite 长期记忆仓储
pub struct SqliteLongMemoryRepository {
    dao: Arc<LongMemoryDao>,
}

impl SqliteLongMemoryRepository {
    pub fn new(dao: Arc<LongMemoryDao>) -> Self {
        Self { dao }
    }
}

#[async_trait]
impl LongMemoryRepository for SqliteLongMemoryRepository {
    async fn query_active(&self, flag: &str) -> anyhow::Result<Vec<LongMemoryEntry>> {
        self.dao.query_active(flag).await
    }

    async fn apply_writes(
        &self,
        inserts: &[LongMemoryEntry],
        updates: &[MemoryUpdate],
        deprecates: &[i64],
    ) -> anyhow::Result<()> {
        self.dao.insert_entries(inserts).await?;
        self.dao.update_entries(updates).await?;
        self.dao.deprecate_entries(deprecates).await?;
        Ok(())
    }

    async fn touch_last_use(&self, ids: &[i64]) -> anyhow::Result<()> {
        self.dao.touch_last_use(ids).await
    }

    async fn enqueue_remember(&self, flag: &str, trigger_message: &str) -> anyhow::Result<i64> {
        self.dao.enqueue_remember(flag, trigger_message).await
    }

    async fn enqueue_complete(
        &self,
        session_id: &str,
        flag: &str,
        to_seq: i64,
    ) -> anyhow::Result<i64> {
        self.dao.enqueue_complete(session_id, flag, to_seq).await
    }

    async fn load_task(&self, task_id: i64) -> anyhow::Result<Option<LongMemoryTask>> {
        self.dao.load_task(task_id).await
    }

    async fn pending_tasks(&self, max_retry: i32) -> anyhow::Result<Vec<LongMemoryTask>> {
        self.dao.pending_tasks(max_retry).await
    }

    async fn finish_task(&self, task_id: i64, ok: bool) -> anyhow::Result<()> {
        self.dao.finish_task(task_id, ok).await
    }
}
