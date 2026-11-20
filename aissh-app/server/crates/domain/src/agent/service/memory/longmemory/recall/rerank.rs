//! rerank — 重排打分公式
//!
//! `final_score(满分 100) = 100 * (0.6 * similarity + 0.25 * time_score + 0.15 * confidence/100)`
//! - `similarity`：余弦相似度，clamp 到 [0,1]；embedding 缺失降级条目记 0
//! - `time_score`：`exp(-days / 30)`，days 取"距创建"与"距最后使用"的更近者
//! - `confidence`：落库前 LLM 打分（0-100）

/// 注入最低总分
pub const RERANK_MIN_SCORE: f64 = 30.0;
/// 注入条数上限
pub const RECALL_INJECT_LIMIT: usize = 5;
/// 时间衰减常数（天）
pub const TIME_DECAY_DAYS: f64 = 30.0;

/// 时间衰减得分：越近越高（0~1）
pub fn time_score(now_ts: i64, created_ts: i64, last_use_ts: i64) -> f64 {
    let age_created = (now_ts - created_ts).max(0) as f64 / 86_400.0;
    let age_used = (now_ts - last_use_ts).max(0) as f64 / 86_400.0;
    let days = age_created.min(age_used);
    (-days / TIME_DECAY_DAYS).exp()
}

/// 重排总分（0~100）
pub fn final_score(similarity: f64, time_score: f64, confidence: f64) -> f64 {
    100.0
        * (0.6 * similarity.clamp(0.0, 1.0)
            + 0.25 * time_score.clamp(0.0, 1.0)
            + 0.15 * (confidence / 100.0).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_score_decays_with_age() {
        let now = 1_700_000_000;
        assert!((time_score(now, now, now) - 1.0).abs() < 1e-9);
        // 30 天前 → exp(-1)
        assert!((time_score(now, now - 30 * 86_400, now - 30 * 86_400) - (-1.0_f64).exp()).abs() < 1e-9);
        // 取更近者：创建很久但最近用过 → 高分
        assert!(time_score(now, now - 365 * 86_400, now) > 0.99);
    }

    #[test]
    fn final_score_weights() {
        // 全满 → 100
        assert!((final_score(1.0, 1.0, 100.0) - 100.0).abs() < 1e-9);
        // 全零 → 0
        assert!((final_score(0.0, 0.0, 0.0) - 0.0).abs() < 1e-9);
        // 只有相似度 0.5
        assert!((final_score(0.5, 0.0, 0.0) - 30.0).abs() < 1e-9);
    }

    #[test]
    fn final_score_clamps_out_of_range() {
        assert!((final_score(5.0, 5.0, 500.0) - 100.0).abs() < 1e-9);
        assert!((final_score(-1.0, -1.0, -50.0) - 0.0).abs() < 1e-9);
    }
}
