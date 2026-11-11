// adapter::repository：Agent 配置仓储端口 + 长期记忆仓储端口
// DDD：domain 定义端口契约，infrastructure 提供具体实现（如从 yml 文件读取）

use std::collections::HashMap;

use async_trait::async_trait;

use crate::agent::model::valobj::agent_config::AgentConfig;
use crate::agent::service::memory::longmemory::model::{
    LongMemoryEntry, LongMemoryTask, MemoryUpdate,
};

/// Agent 配置仓储端口：读取配置得到 `Map<配置标识, AgentConfig>`
pub trait AgentConfigRepository {
    fn load_all(
        &self,
    ) -> Result<HashMap<String, AgentConfig>, Box<dyn std::error::Error + Send + Sync>>;
}

/// 长期记忆仓储端口
///
/// 数据源由 infrastructure 决定（本地 SQLite `data/aissh.db`）：
/// `long_memory`（权威行）、`long_memory_cursor`（提取游标）、`long_memory_task`（提取任务）。
#[async_trait]
pub trait LongMemoryRepository: Send + Sync {
    /// 按 flag 拉取全部 ACTIVE 条目（embedding 已解码、keywords 已切分、时间戳为 unix 秒）
    async fn query_active(&self, flag: &str) -> anyhow::Result<Vec<LongMemoryEntry>>;

    /// 批量写入：新增 + 改写 + 废弃
    async fn apply_writes(
        &self,
        inserts: &[LongMemoryEntry],
        updates: &[MemoryUpdate],
        deprecates: &[i64],
    ) -> anyhow::Result<()>;

    /// 刷新最后使用时间（召回命中后 fire-and-forget）
    async fn touch_last_use(&self, ids: &[i64]) -> anyhow::Result<()>;

    /// 入队 REMEMBER 任务
    async fn enqueue_remember(&self, flag: &str, trigger_message: &str) -> anyhow::Result<i64>;

    /// 入队 COMPLETE 任务
    ///
    /// 单事务内完成"写任务（from_seq = 旧游标，to_seq = 当前最大 seq）+ 游标推进到 to_seq"，
    /// 保证游标与任务记录原子一致。
    async fn enqueue_complete(
        &self,
        session_id: &str,
        flag: &str,
        to_seq: i64,
    ) -> anyhow::Result<i64>;

    /// 按 id 读取任务
    async fn load_task(&self, task_id: i64) -> anyhow::Result<Option<LongMemoryTask>>;

    /// 待消费任务（PENDING，或 FAILED 且 retry_count < max_retry）
    async fn pending_tasks(&self, max_retry: i32) -> anyhow::Result<Vec<LongMemoryTask>>;

    /// 结束任务：ok=true → DONE；ok=false → FAILED 且 retry_count+1
    async fn finish_task(&self, task_id: i64, ok: bool) -> anyhow::Result<()>;
}
