//! port — 会话记忆仓储端口
//!
//! DDD:domain 定义端口契约,infrastructure 提供 SQLite 实现(`SqliteSessionMemoryRepository`),
//! 经 `AIAgentReActService` 注入到 `ReActContext.memory_repo`,供 RootNode(加载)与
//! AiCallNode(持久化)复用;同时注入到 domain `MileStoneProvider`(兜底加载快照)。

use async_trait::async_trait;

use crate::agent::service::context::tracker::MileStone;

use super::model::{SessionMemoryMessage, SessionMeta};

/// 会话记忆仓储端口(会话记忆 + 里程碑快照 + 会话元数据)
#[async_trait]
pub trait SessionMemoryRepository: Send + Sync {
    /// 加载该 session 最近 limit 条会话记忆(按 seq 升序返回,时间正序)
    ///
    /// 供 RootNode 写入 `ReActContext.history_memory`,再经 AiCallNode 剪裁喂 rig。
    /// **模型上下文口径**:不含 `role = trace` 的展示行(子代理事件回放数据)。
    async fn load_recent_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<SessionMemoryMessage>>;

    /// 加载该 session 最近 limit 条**展示用**消息(含 `role = trace` 行,时间正序)
    ///
    /// 供 trigger 层"历史会话消息"接口调用:客户端据此回放子代理派发卡与工具调用。
    /// 与 [`Self::load_recent_messages`] 的唯一差别是不排除 trace 行。
    async fn load_display_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<SessionMemoryMessage>>;

    /// 加载该 session 最近 limit 条**用户消息**(`role = 'user'`,时间正序)
    ///
    /// 供 domain `RecentUserMessagesProvider` 富化用:SQL 层 `role = 'user'` 精确过滤,
    /// 避免为凑条数拉取大量 assistant/tool 行。用户行 content 为富化前的原始消息。
    async fn load_recent_user_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<SessionMemoryMessage>>;

    /// 追加本轮消息到会话记忆(用户原信息 + ai 回复含工具调用)
    ///
    /// seq 由仓储内部按 `MAX(seq)+1` 自增,调用方无需传入。
    async fn append_messages(
        &self,
        session_id: &str,
        msgs: &[SessionMemoryMessage],
    ) -> anyhow::Result<()>;

    /// 加载该 session `(from_seq_exclusive, to_seq_inclusive]` 区间消息（时间正序，排除 trace）
    ///
    /// 供长期记忆 COMPLETE 任务提取区间用：游标为起点、当前最大 seq 为终点。
    async fn load_messages_range(
        &self,
        session_id: &str,
        from_seq_exclusive: i64,
        to_seq_inclusive: i64,
    ) -> anyhow::Result<Vec<SessionMemoryMessage>>;

    /// 该 session 当前最大 seq（空表返回 0）
    ///
    /// COMPLETE 触发时用它确定提取区间终点。
    async fn load_max_seq(&self, session_id: &str) -> anyhow::Result<i64>;

    /// 全量加载该 session 的里程碑快照(重启后回填内存)
    async fn load_milestones(&self, session_id: &str) -> anyhow::Result<Vec<MileStone>>;

    /// 全量覆盖该 session 的里程碑快照(事务内 delete + insert)
    async fn save_milestones(
        &self,
        session_id: &str,
        stones: &[MileStone],
    ) -> anyhow::Result<()>;

    /// 写入/刷新会话元数据(首轮写入归属+标题,后续轮仅刷新 updated_at)
    ///
    /// 幂等:冲突时标题/归属保持首次写入值,仅更新 updated_at。
    /// 由 RootNode 每轮调用,实现"首轮落标题、后续补活跃时间"。
    async fn upsert_session_meta(&self, meta: &SessionMeta) -> anyhow::Result<()>;

    /// 按用户列出其所有会话元数据(按最近活跃时间倒序)
    ///
    /// 供 trigger 层"查询某用户有哪些会话"接口调用。
    async fn list_sessions_by_user(&self, user_id: &str) -> anyhow::Result<Vec<SessionMeta>>;
}
