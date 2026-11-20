//! write — 长期记忆写入管线（异步旁路消费者执行）
//!
//! `write_long_memory(task)` 四步：取消息 → LLM 提取原子记忆 → 语义召回绑定 + LLM 判重
//! → 落库（生成 embedding / keywords）。任一步失败 → 任务 FAILED（可重试 ≤3 次）。

use std::sync::Arc;

use crate::agent::adapter::port::{EmbeddingPort, TokenizerPort};
use crate::agent::adapter::repository::LongMemoryRepository;
use crate::agent::service::context::SessionMemoryRepository;

use super::llm::{JudgeItem, LongMemoryLlm};
use super::model::{
    LongMemoryEntry, LongMemoryTask, MemoryCategory, MemoryStatus, MemoryUpdate, TriggerType,
    WriteDecision,
};
use super::recall::RecallService;

/// COMPLETE 区间消息上限（控 prompt token）
pub const WRITE_RANGE_MAX: usize = 60;
/// ADD / UPDATE 置信度门槛（低于此值按 NONE 丢弃）
pub const CONFIDENCE_MIN: f64 = 60.0;

/// 写入服务
pub struct WriteService {
    repo: Arc<dyn LongMemoryRepository>,
    session_repo: Arc<dyn SessionMemoryRepository>,
    tokenizer: Arc<dyn TokenizerPort>,
    embedding: Arc<dyn EmbeddingPort>,
    llm: Arc<LongMemoryLlm>,
    recall: Arc<RecallService>,
}

impl WriteService {
    pub fn new(
        repo: Arc<dyn LongMemoryRepository>,
        session_repo: Arc<dyn SessionMemoryRepository>,
        tokenizer: Arc<dyn TokenizerPort>,
        embedding: Arc<dyn EmbeddingPort>,
        llm: Arc<LongMemoryLlm>,
        recall: Arc<RecallService>,
    ) -> Self {
        Self {
            repo,
            session_repo,
            tokenizer,
            embedding,
            llm,
            recall,
        }
    }

    /// 执行一条任务并落任务状态（DONE / FAILED+retry）
    pub async fn execute(&self, task: &LongMemoryTask) {
        let result = self.write_long_memory(task).await;
        let ok = result.is_ok();
        if let Err(e) = &result {
            tracing::warn!("[LongMemoryWrite] 任务 {} 执行失败: {}", task.id, e);
        }
        if let Err(e) = self.repo.finish_task(task.id, ok).await {
            tracing::warn!("[LongMemoryWrite] 更新任务状态失败 id={}: {}", task.id, e);
        }
    }

    async fn write_long_memory(&self, task: &LongMemoryTask) -> anyhow::Result<()> {
        // 1. 取消息
        let messages = self.collect_messages(task).await?;
        if messages.is_empty() {
            tracing::info!("[LongMemoryWrite] 任务 {} 提取区间为空,跳过", task.id);
            return Ok(());
        }

        // 2. 提取原子记忆（空则视为无可记忆内容，正常结束）
        let atomics = self.llm.extract(&messages).await;
        if atomics.is_empty() {
            tracing::info!("[LongMemoryWrite] 任务 {} 未提取到原子记忆", task.id);
            return Ok(());
        }

        // 3. 语义召回绑定（每个原子消息各召回一次）+ 判重
        let mut recalls = Vec::with_capacity(atomics.len());
        for a in &atomics {
            recalls.push(self.recall.recall_for_judge(&task.flag, &a.message).await);
        }
        let judges = self.llm.judge(&atomics, &recalls).await;
        if judges.is_empty() {
            tracing::info!("[LongMemoryWrite] 任务 {} 判重结果为空,视为无可写入", task.id);
            return Ok(());
        }

        // 4. 组装写入动作
        let mut inserts = Vec::new();
        let mut updates = Vec::new();
        let mut deprecates: Vec<i64> = Vec::new();
        for item in &judges {
            let category = atomics
                .get(item.index)
                .map(|a| a.category)
                .unwrap_or(MemoryCategory::Fact);
            self.collect_action(
                &task.flag,
                category,
                item,
                &mut inserts,
                &mut updates,
                &mut deprecates,
            )
            .await;
        }
        deprecates.sort_unstable();
        deprecates.dedup();

        if inserts.is_empty() && updates.is_empty() && deprecates.is_empty() {
            return Ok(());
        }
        self.repo.apply_writes(&inserts, &updates, &deprecates).await?;
        tracing::info!(
            "[LongMemoryWrite] 任务 {} 落库完成: insert={} update={} deprecate={}",
            task.id,
            inserts.len(),
            updates.len(),
            deprecates.len()
        );
        Ok(())
    }

    /// 按触发类型取提取对象
    async fn collect_messages(&self, task: &LongMemoryTask) -> anyhow::Result<Vec<String>> {
        match task.trigger_type {
            TriggerType::Remember => {
                let msg = task.trigger_message.trim();
                if msg.is_empty() {
                    Ok(Vec::new())
                } else {
                    Ok(vec![msg.to_string()])
                }
            }
            TriggerType::Complete => {
                let mut msgs = self
                    .session_repo
                    .load_messages_range(&task.session_id, task.from_seq, task.to_seq)
                    .await?
                    .into_iter()
                    .filter(|m| !m.content.trim().is_empty())
                    .map(|m| format!("{}: {}", m.role, m.content))
                    .collect::<Vec<_>>();
                // 区间超上限只取最近 N 条
                if msgs.len() > WRITE_RANGE_MAX {
                    msgs = msgs.split_off(msgs.len() - WRITE_RANGE_MAX);
                }
                Ok(msgs)
            }
        }
    }

    /// 单条判重结论 → 插入/更新/废弃动作
    async fn collect_action(
        &self,
        flag: &str,
        category: MemoryCategory,
        item: &JudgeItem,
        inserts: &mut Vec<LongMemoryEntry>,
        updates: &mut Vec<MemoryUpdate>,
        deprecates: &mut Vec<i64>,
    ) {
        match item.decision {
            WriteDecision::Add => {
                let Some(message) = item.message.as_deref().filter(|m| !m.trim().is_empty()) else {
                    return;
                };
                let confidence = item.confidence.unwrap_or(0.0);
                if confidence < CONFIDENCE_MIN {
                    return;
                }
                inserts.push(self.build_entry(flag, category, message, confidence).await);
            }
            WriteDecision::Update => {
                let Some(target_id) = item.target_id else {
                    return;
                };
                let Some(message) = item.message.as_deref().filter(|m| !m.trim().is_empty()) else {
                    return;
                };
                let confidence = item.confidence.unwrap_or(0.0);
                if confidence < CONFIDENCE_MIN {
                    return;
                }
                let (embedding, embedding_model, keywords) =
                    self.embed_and_keywords(message).await;
                updates.push(MemoryUpdate {
                    id: target_id,
                    message: message.to_string(),
                    confidence,
                    embedding,
                    embedding_model,
                    keywords,
                });
            }
            WriteDecision::Deprecated => {
                if let Some(id) = item.target_id {
                    deprecates.push(id);
                }
            }
            WriteDecision::None => {}
        }
    }

    /// 生成 embedding + 分词（embedding 失败降级为 None，仍可走 BM25）
    async fn embed_and_keywords(&self, message: &str) -> (Option<Vec<f32>>, String, Vec<String>) {
        let (embedding, embedding_model) = match self.embedding.embed(message).await {
            Ok(v) => (Some(v), self.embedding.model_name().to_string()),
            Err(e) => {
                tracing::warn!("[LongMemoryWrite] 向量化失败,降级为 BM25-only: {}", e);
                (None, String::new())
            }
        };
        let keywords = self.tokenizer.tokenize(message).await.unwrap_or_default();
        (embedding, embedding_model, keywords)
    }

    /// 构造待插入条目
    async fn build_entry(
        &self,
        flag: &str,
        category: MemoryCategory,
        message: &str,
        confidence: f64,
    ) -> LongMemoryEntry {
        let (embedding, embedding_model, keywords) = self.embed_and_keywords(message).await;
        LongMemoryEntry {
            id: 0,
            flag: flag.to_string(),
            category,
            message: message.to_string(),
            confidence,
            status: MemoryStatus::Active,
            embedding,
            embedding_model,
            keywords,
            created_ts: 0,
            last_use_ts: 0,
            updated_ts: 0,
        }
    }
}
