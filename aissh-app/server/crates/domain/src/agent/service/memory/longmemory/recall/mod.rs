//! recall — 长期记忆召回（BM25 + 语义 → 合并去重 → 重排）
//!
//! 降级链：embedding 调用失败 → 语义通道返回空，纯 BM25；全失败 → 空结果（不注入）。

pub mod bm25;
pub mod rerank;

use std::collections::HashMap;
use std::sync::Arc;

use crate::agent::adapter::port::{EmbeddingPort, TokenizerPort};
use crate::agent::adapter::repository::LongMemoryRepository;

use super::model::{LongMemoryEntry, ScoredMemory};
use super::now_ts;

/// 语义通道最低余弦
pub const SEMANTIC_MIN_SIM: f64 = 0.2;
/// 语义通道保留条数
pub const SEMANTIC_TOP_K: usize = 20;
/// 判重阶段语义召回阈值（比注入召回严）
pub const JUDGE_MIN_SIM: f64 = 0.6;
/// 判重阶段召回条数
pub const JUDGE_TOP_K: usize = 5;

/// 召回服务
pub struct RecallService {
    repo: Arc<dyn LongMemoryRepository>,
    tokenizer: Arc<dyn TokenizerPort>,
    embedding: Arc<dyn EmbeddingPort>,
}

impl RecallService {
    pub fn new(
        repo: Arc<dyn LongMemoryRepository>,
        tokenizer: Arc<dyn TokenizerPort>,
        embedding: Arc<dyn EmbeddingPort>,
    ) -> Self {
        Self {
            repo,
            tokenizer,
            embedding,
        }
    }

    /// 混合召回 + 重排，返回注入用 top N（已过滤低分）
    ///
    /// 命中条目 fire-and-forget 刷新 last_use_at。
    pub async fn hybrid_recall(&self, flag: &str, query: &str) -> Vec<ScoredMemory> {
        let entries = match self.repo.query_active(flag).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("[LongMemoryRecall] 拉取记忆失败 flag={}: {}", flag, e);
                return Vec::new();
            }
        };
        if entries.is_empty() {
            return Vec::new();
        }

        // 通道 1：BM25
        let tokens = match self.tokenizer.tokenize(query).await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("[LongMemoryRecall] 分词失败: {}", e);
                Vec::new()
            }
        };
        let mut merged: HashMap<i64, ScoredMemory> = HashMap::new();
        for (idx, score) in bm25::score_entries(&entries, &tokens) {
            let entry = entries[idx].clone();
            let id = entry.id;
            merged.insert(
                id,
                ScoredMemory {
                    entry,
                    bm25_score: Some(score),
                    similarity: None,
                    final_score: 0.0,
                },
            );
        }

        // 通道 2：语义
        let query_vec = match self.embedding.embed(query).await {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!("[LongMemoryRecall] query 向量化失败,降级纯 BM25: {}", e);
                None
            }
        };
        if let Some(qv) = &query_vec {
            let model = self.embedding.model_name();
            let mut semantic: Vec<(usize, f64)> = entries
                .iter()
                .enumerate()
                .filter_map(|(idx, e)| {
                    if e.embedding_model != model {
                        return None;
                    }
                    let ev = e.embedding.as_ref()?;
                    let sim = cosine(qv, ev);
                    (sim >= SEMANTIC_MIN_SIM).then_some((idx, sim))
                })
                .collect();
            semantic.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            semantic.truncate(SEMANTIC_TOP_K);
            for (idx, sim) in semantic {
                let entry = entries[idx].clone();
                merged
                    .entry(entry.id)
                    .and_modify(|s| s.similarity = Some(sim))
                    .or_insert(ScoredMemory {
                        entry,
                        bm25_score: None,
                        similarity: Some(sim),
                        final_score: 0.0,
                    });
            }
        }

        // 重排：全量补齐 similarity
        let now = now_ts();
        let mut scored = self.complete_similarity(merged, query_vec.as_deref()).await;
        for s in scored.iter_mut() {
            let sim = s.similarity.unwrap_or(0.0);
            s.final_score = rerank::final_score(
                sim,
                rerank::time_score(now, s.entry.created_ts, s.entry.last_use_ts),
                s.entry.confidence,
            );
        }
        scored.retain(|s| s.final_score >= rerank::RERANK_MIN_SCORE);
        scored.sort_by(|a, b| {
            b.final_score
                .partial_cmp(&a.final_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        scored.truncate(rerank::RECALL_INJECT_LIMIT);

        // fire-and-forget 刷新最后使用时间
        if !scored.is_empty() {
            let ids: Vec<i64> = scored.iter().map(|s| s.entry.id).collect();
            let repo = self.repo.clone();
            tokio::spawn(async move {
                if let Err(e) = repo.touch_last_use(&ids).await {
                    tracing::warn!("[LongMemoryRecall] 刷新 last_use_at 失败: {}", e);
                }
            });
        }

        scored
    }

    /// 判重阶段语义召回：返回与 message 语义相近的历史条目
    pub async fn recall_for_judge(&self, flag: &str, message: &str) -> Vec<LongMemoryEntry> {
        let entries = match self.repo.query_active(flag).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("[LongMemoryJudge] 拉取记忆失败 flag={}: {}", flag, e);
                return Vec::new();
            }
        };
        let qv = match self.embedding.embed(message).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("[LongMemoryJudge] 向量化失败,跳过判重召回: {}", e);
                return Vec::new();
            }
        };
        let model = self.embedding.model_name();
        let mut hits: Vec<(LongMemoryEntry, f64)> = entries
            .into_iter()
            .filter_map(|e| {
                if e.embedding_model != model {
                    return None;
                }
                let sim = cosine(&qv, e.embedding.as_ref()?);
                (sim >= JUDGE_MIN_SIM).then_some((e, sim))
            })
            .collect();
        hits.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        hits.truncate(JUDGE_TOP_K);
        hits.into_iter().map(|(e, _)| e).collect()
    }

    /// 为缺失 similarity 的条目补算余弦（query 向量缺失则保持 None）
    async fn complete_similarity(
        &self,
        merged: HashMap<i64, ScoredMemory>,
        query_vec: Option<&[f32]>,
    ) -> Vec<ScoredMemory> {
        let Some(qv) = query_vec else {
            return merged.into_values().collect();
        };
        let model = self.embedding.model_name();
        let mut out = Vec::with_capacity(merged.len());
        for mut item in merged.into_values() {
            if item.similarity.is_none() {
                match (&item.entry.embedding, item.entry.embedding_model == model) {
                    (Some(ev), true) => {
                        item.similarity = Some(cosine(qv, ev));
                    }
                    _ => {
                        // 降级条目：尝试补一次向量化，失败保持 None（similarity 记 0）
                        match self.embedding.embed(&item.entry.message).await {
                            Ok(ev) => item.similarity = Some(cosine(qv, &ev)),
                            Err(e) => {
                                tracing::warn!("[LongMemoryRecall] 补算向量失败 id={}: {}", item.entry.id, e);
                            }
                        }
                    }
                }
            }
            out.push(item);
        }
        out
    }
}

/// 余弦相似度（零向量返回 0）
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0_f64;
    let mut na = 0.0_f64;
    let mut nb = 0.0_f64;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += *x as f64 * *y as f64;
        na += (*x as f64) * (*x as f64);
        nb += (*y as f64) * (*y as f64);
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosine_basics() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-9);
        assert!((cosine(&[1.0, 0.0], &[0.0, 1.0]) - 0.0).abs() < 1e-9);
        assert_eq!(cosine(&[1.0, 0.0], &[1.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        assert!((cosine(&[1.0, 1.0], &[1.0, 1.0]) - 1.0).abs() < 1e-9);
    }
}
