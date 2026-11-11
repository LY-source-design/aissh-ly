//! bm25 — Okapi BM25 打分器（内存实现，语料现场统计）
//!
//! 文档 = 各记忆条目的 keywords；IDF / 平均长度按当前 flag 语料实时计算。
//! 千条级语料打分 < 1ms，无需倒排与 ANN。

use std::collections::HashMap;

use super::super::model::LongMemoryEntry;

/// BM25 词频饱和参数
pub const BM25_K1: f64 = 1.5;
/// BM25 文档长度归一参数
pub const BM25_B: f64 = 0.75;
/// 召回最低分（低于此值不算命中，"没那么多别硬凑"）
pub const BM25_MIN_SCORE: f64 = 0.5;
/// 单通道保留条数
pub const BM25_TOP_K: usize = 20;

/// 对全部条目按 query 词元打分，返回 `(条目下标, 分数)`，已过滤低于阈值并按分数降序截断
pub fn score_entries(entries: &[LongMemoryEntry], query_tokens: &[String]) -> Vec<(usize, f64)> {
    if entries.is_empty() || query_tokens.is_empty() {
        return Vec::new();
    }

    let n = entries.len() as f64;
    let total_len: usize = entries.iter().map(|e| e.keywords.len()).sum();
    let avgdl = if total_len == 0 {
        0.0
    } else {
        total_len as f64 / n
    };

    // 文档频率：每个 query 词元出现在多少条文档中
    let mut df: HashMap<&str, usize> = HashMap::new();
    for token in query_tokens {
        let count = entries
            .iter()
            .filter(|e| e.keywords.iter().any(|k| k == token))
            .count();
        df.insert(token.as_str(), count);
    }

    let mut scored: Vec<(usize, f64)> = entries
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| {
            let dl = entry.keywords.len() as f64;
            let mut score = 0.0;
            for token in query_tokens {
                let count = df.get(token.as_str()).copied().unwrap_or(0) as f64;
                if count == 0.0 {
                    continue;
                }
                // IDF 恒正（ln(1 + x) 口径，避免高频词负分）
                let idf = ((n - count + 0.5) / (count + 0.5) + 1.0).ln();
                let tf = entry
                    .keywords
                    .iter()
                    .filter(|k| k.as_str() == token.as_str())
                    .count() as f64;
                if tf == 0.0 {
                    continue;
                }
                let denom = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avgdl.max(1.0));
                score += idf * tf * (BM25_K1 + 1.0) / denom;
            }
            if score > BM25_MIN_SCORE {
                Some((idx, score))
            } else {
                None
            }
        })
        .collect();

    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(BM25_TOP_K);
    scored
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::service::memory::longmemory::model::{
        LongMemoryEntry, MemoryCategory, MemoryStatus,
    };

    fn entry(id: i64, keywords: &[&str]) -> LongMemoryEntry {
        LongMemoryEntry {
            id,
            flag: "u:__global__".into(),
            category: MemoryCategory::Fact,
            message: format!("memory {}", id),
            confidence: 80.0,
            status: MemoryStatus::Active,
            embedding: None,
            embedding_model: String::new(),
            keywords: keywords.iter().map(|s| s.to_string()).collect(),
            created_ts: 0,
            last_use_ts: 0,
            updated_ts: 0,
        }
    }

    #[test]
    fn empty_corpus_or_query_returns_empty() {
        assert!(score_entries(&[], &["redis".into()]).is_empty());
        assert!(score_entries(&[entry(1, &["redis"])], &[]).is_empty());
    }

    #[test]
    fn matching_doc_beats_non_matching() {
        let entries = vec![
            entry(1, &["mysql", "端口", "3307"]),
            entry(2, &["nginx", "配置"]),
            entry(3, &["redis", "密码"]),
        ];
        let scored = score_entries(&entries, &["mysql".into(), "端口".into()]);
        assert_eq!(scored.len(), 1);
        assert_eq!(scored[0].0, 0);
        assert!(scored[0].1 > BM25_MIN_SCORE);
    }

    #[test]
    fn rare_term_hits_while_ubiquitous_term_filtered() {
        let entries = vec![
            entry(1, &["端口", "3307"]),
            entry(2, &["端口", "mysql"]),
            entry(3, &["端口", "nginx"]),
        ];
        // "3307" 只出现在 1 条文档 → IDF 高，命中
        let rare = score_entries(&entries, &["3307".into()]);
        assert_eq!(rare.len(), 1);
        assert_eq!(rare[0].0, 0);
        // "端口" 出现在全部 3 条文档 → IDF 过低，低于阈值不召回（避免泛词硬凑）
        let common = score_entries(&entries, &["端口".into()]);
        assert!(common.is_empty());
    }

    #[test]
    fn below_threshold_filtered_out() {
        let entries = vec![entry(1, &["nginx"])];
        let scored = score_entries(&entries, &["redis".into()]);
        assert!(scored.is_empty());
    }
}
