//! longmemory — 长期记忆模块
//!
//! 事实型知识库：LLM 从会话记忆中增量提取结构化事实，落本地 SQLite（权威行 + 召回所需载荷），
//! 每次用户消息时按 `{user_id}:{connection_id}` 作用域召回并注入上下文。
//!
//! 组成：
//! - [model]：值对象与枚举
//! - [llm]：提取 + 判重两个 prompt（rig 无工具 Agent）
//! - [recall]：BM25 / 语义 / 混合召回 + 重排
//! - [write]：写入三步管线
//! - [trigger]：触发判断 + 任务入队
//! - 本模块：`LongMemoryService` 门面 + `LongMemoryPipeline` 消费管道

pub mod llm;
pub mod model;
pub mod recall;
pub mod trigger;
pub mod write;

use std::sync::Arc;

use crate::agent::adapter::port::{EmbeddingPort, TokenizerPort};
use crate::agent::adapter::repository::LongMemoryRepository;
use crate::agent::service::context::SessionMemoryRepository;
use crate::ssh::SshTerminalService;

pub use llm::LongMemoryLlm;
pub use model::*;
pub use recall::RecallService;
pub use trigger::TriggerEvaluator;
pub use write::WriteService;

/// 失败任务最大重试次数（超过的不再派发，毒丸保护）
pub const MAX_RETRY: i32 = 3;

/// 当前 unix 秒
pub fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 解析记忆作用域 flag
///
/// `{user_id}:{connection_id}`（同一用户同一服务器共享记忆，换服务器不串扰）；
/// 无 terminal_session_id / 会话已关闭 / 无连接时兜底 `{user_id}:__global__`。
pub async fn resolve_flag(
    user_id: &str,
    terminal_session_id: Option<&str>,
    terminal: Option<&Arc<SshTerminalService>>,
) -> String {
    if let (Some(tid), Some(svc)) = (terminal_session_id, terminal) {
        if let Some(sess) = svc.get_terminal_session(tid).await {
            if !sess.connection_id.trim().is_empty() {
                return format!("{}:{}", user_id, sess.connection_id);
            }
        }
    }
    format!("{}:__global__", user_id)
}

/// 提取任务派发管道（at-least-once：任务先落表再 dispatch）
pub struct LongMemoryPipeline {
    tx: tokio::sync::mpsc::Sender<i64>,
}

impl LongMemoryPipeline {
    /// 创建管道与消费端接收器
    pub fn channel() -> (Self, tokio::sync::mpsc::Receiver<i64>) {
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        (Self { tx }, rx)
    }

    /// 派发任务（掉消息无妨，任务已在表中，重启/补偿可续）
    pub fn dispatch(&self, task_id: i64) {
        if let Err(e) = self.tx.try_send(task_id) {
            tracing::warn!("[LongMemoryPipeline] 派发任务失败 task={task_id}: {e}");
        }
    }
}

/// 消费循环（main.rs 启动时 spawn）
///
/// - 启动补偿：`pending_tasks(MAX_RETRY)` 逐个执行（崩溃/重启后断点续消费）
/// - 常驻：接收管道任务 id → 读任务 → 执行写入
pub async fn start_consumer(
    write: Arc<WriteService>,
    repo: Arc<dyn LongMemoryRepository>,
    mut rx: tokio::sync::mpsc::Receiver<i64>,
) {
    match repo.pending_tasks(MAX_RETRY).await {
        Ok(tasks) if !tasks.is_empty() => {
            tracing::info!("[LongMemoryConsumer] 启动补偿: {} 个待消费任务", tasks.len());
            for task in tasks {
                write.execute(&task).await;
            }
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("[LongMemoryConsumer] 启动补偿拉取任务失败: {e}"),
    }

    while let Some(task_id) = rx.recv().await {
        match repo.load_task(task_id).await {
            Ok(Some(task)) => write.execute(&task).await,
            Ok(None) => tracing::warn!("[LongMemoryConsumer] 任务不存在 task={task_id}"),
            Err(e) => tracing::warn!("[LongMemoryConsumer] 读取任务失败 task={task_id}: {e}"),
        }
    }
}

/// 长期记忆服务门面（main.rs 仅装配此一个类型）
pub struct LongMemoryService {
    recall: Arc<RecallService>,
    write: Arc<WriteService>,
    trigger: Arc<TriggerEvaluator>,
}

impl LongMemoryService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        repo: Arc<dyn LongMemoryRepository>,
        session_repo: Arc<dyn SessionMemoryRepository>,
        tokenizer: Arc<dyn TokenizerPort>,
        embedding: Arc<dyn EmbeddingPort>,
        llm: Arc<LongMemoryLlm>,
        terminal: Option<Arc<SshTerminalService>>,
        pipeline: LongMemoryPipeline,
    ) -> Self {
        let recall = Arc::new(RecallService::new(
            repo.clone(),
            tokenizer.clone(),
            embedding.clone(),
        ));
        let write = Arc::new(WriteService::new(
            repo.clone(),
            session_repo.clone(),
            tokenizer,
            embedding,
            llm,
            recall.clone(),
        ));
        let trigger = Arc::new(TriggerEvaluator::new(
            repo,
            session_repo,
            pipeline,
            terminal,
        ));
        Self {
            recall,
            write,
            trigger,
        }
    }

    /// 召回服务（供 `LongMemoryContextProvider` 注入）
    pub fn recall_service(&self) -> Arc<RecallService> {
        self.recall.clone()
    }

    /// 写入服务（供消费管道持有）
    pub fn write_service(&self) -> Arc<WriteService> {
        self.write.clone()
    }

    /// 触发评估器（供 SessionHandleNode 调用）
    pub fn trigger_evaluator(&self) -> Arc<TriggerEvaluator> {
        self.trigger.clone()
    }
}
