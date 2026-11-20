//! intent/service — IntentService（三层级联编排 + LRU 缓存 + 反馈回路）
//!
//! 对标 walissh-server（Java）`IntentService`：
//! ```text
//! classify
//!   ├─ 命中缓存(5min)？        → 直接返回
//!   ├─ 连续失败≥2？           → 跳规则层，LLM 兜底（门槛 0.3），不达标 → toUnknown
//!   ├─ 第1层 规则            → conf≥0.8 采信
//!   ├─ 第2层 LLM             → conf≥0.5 采信，否则回退规则结果
//!   └─ recordAndCache        → 写 ContextTracker + LRU 缓存
//! reportFeedback
//!   ├─ 已 reclassified       → null（不连锁重分类）
//!   ├─ !success              → 先记录失败计数
//!   ├─ success               → null（维持原意图）
//!   ├─ conf≥0.7              → null（仅已记录的失败，不重分类）
//!   ├─ 结果不像意图走偏       → null
//!   ├─ 有候选                → 候选[0] 递补 conf*0.8，reclassified=true
//!   └─ 无候选                → UNKNOWN(0)，全交主模型
//! ```
//! 与 Java 的差异（裁剪）：无任务态；缓存键用原文而非 hashCode（语义等价免碰撞）；
//! LRU 为插入序淘汰（LinkedHashMap accessOrder 刷新的简化，注释标注）。

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::llm::LLMIntentClassifier;
use super::model::{
    IntentResult, IntentType, CACHE_MAX_ENTRIES, CACHE_TTL_SECS, FAILURE_FALLBACK_THRESHOLD,
    FEEDBACK_RECLASSIFY_THRESHOLD, LLM_ACCEPT_CONFIDENCE, LLM_FALLBACK_CONFIDENCE, RULE_HIGH_CONFIDENCE,
    CANDIDATE_DECAY, WINDOW_SIZE,
};
use super::rules::RuleIntentClassifier;
use super::tracker::IntentContextTracker;

/// 缓存条目：意图识别结果 + 过期时间戳
struct CacheEntry {
    result: IntentResult,
    cached_at: Instant,
}

/// 手写近似 LRU：HashMap + VecDeque 插入序，200 条 / 5min。
/// 简化点：get 命中不刷新序（Java LinkedHashMap accessOrder 会刷新），
/// 仅 put 时按插入序淘汰 front——对「同一消息短时间内重复分类」的缓存场景等价。
struct IntentCache {
    map: HashMap<String, CacheEntry>,
    order: VecDeque<String>,
}

impl IntentCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// 命中且未过期 → Some(clone)；过期 → 移除并 None
    fn get(&mut self, key: &str) -> Option<IntentResult> {
        let ttl = Duration::from_secs(CACHE_TTL_SECS);
        if let Some(entry) = self.map.get(key) {
            if entry.cached_at.elapsed() < ttl {
                return Some(entry.result.clone());
            }
            self.map.remove(key);
            self.order.retain(|k| k != key);
        }
        None
    }

    /// 存在则更新；否则插入并在超 CACHE_MAX_ENTRIES 时弹最旧
    fn put(&mut self, key: &str, result: IntentResult) {
        if !self.map.contains_key(key) {
            self.order.push_back(key.to_string());
        }
        self.map.insert(
            key.to_string(),
            CacheEntry {
                result,
                cached_at: Instant::now(),
            },
        );
        while self.order.len() > CACHE_MAX_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
    }
}

/// 意图识别服务（级联调度入口）
pub struct IntentService {
    rule: RuleIntentClassifier,
    llm: Option<LLMIntentClassifier>,
    tracker: Arc<IntentContextTracker>,
    cache: Mutex<IntentCache>,
}

impl IntentService {
    pub fn new(tracker: Arc<IntentContextTracker>, llm: Option<LLMIntentClassifier>) -> Self {
        Self {
            rule: RuleIntentClassifier::new(),
            llm,
            tracker,
            cache: Mutex::new(IntentCache::new()),
        }
    }

    /// 意图分类主入口：三层级联策略 + LRU 缓存。
    ///
    /// `user_id` 保留签名对齐 Java（当前未用于分类逻辑，预留扩展）。
    pub async fn classify(&self, session_id: &str, _user_id: &str, message: &str) -> IntentResult {
        // 缓存键：会话 + 消息原文（Java 用 hashCode，Rust 用原文语义等价免碰撞）
        let cache_key = format!("{}:{}", session_id, message);
        if let Some(cached) = self.cache.lock().get(&cache_key) {
            tracing::trace!(
                "[IntentService] 缓存命中,session_id={} intent={:?}",
                session_id,
                cached.intent.label()
            );
            return cached;
        }

        let failures = self.tracker.get_consecutive_failures(session_id);
        // 最近意图取全窗口（对齐 Java getRecentIntents() 不截断）
        let recent = self.tracker.recent_intents(session_id, WINDOW_SIZE);

        let final_result = if failures >= FAILURE_FALLBACK_THRESHOLD {
            // 连续失败次数过多：跳过规则层，直接 LLM 兜底，门槛放宽
            tracing::info!(
                "[IntentService] 连续失败 {} 次,跳过规则层走 LLM 兜底,session_id={}",
                failures,
                session_id
            );
            let llm_result = self.call_llm(message, &recent).await;
            if llm_result.confidence >= LLM_FALLBACK_CONFIDENCE {
                llm_result
            } else {
                to_unknown(&llm_result)
            }
        } else {
            // 第 1 层：规则分类（< 1ms）
            let rule_result = self.rule.classify(message, &recent);
            match &rule_result {
                Some(r) if r.confidence >= RULE_HIGH_CONFIDENCE => r.clone(),
                _ => {
                    // 第 2 层：LLM 分类（100~500ms）
                    let llm_result = self.call_llm(message, &recent).await;
                    if llm_result.confidence >= LLM_ACCEPT_CONFIDENCE {
                        llm_result
                    } else {
                        // 回退规则结果；规则也无意见 → UNKNOWN(0)
                        rule_result
                            .unwrap_or_else(|| IntentResult::new(IntentType::Unknown, 0.0))
                    }
                }
            }
        };

        self.record_and_cache(session_id, &cache_key, &final_result);
        tracing::info!(
            "[IntentService] 分类完成,session_id={} intent={} confidence={:.2} candidates={:?}",
            session_id,
            final_result.intent.label(),
            final_result.confidence,
            final_result.candidate_intents
                .iter()
                .map(|t| t.label())
                .collect::<Vec<_>>()
        );
        final_result
    }

    /// 反馈回路：下游执行工具后回报结果。
    /// 返回 Some 表示发生重分类（候选递补 / UNKNOWN），调用方应回写当前意图；
    /// 返回 None 表示维持原意图。
    ///
    /// 注：对齐 Java，重分类只写 ContextTracker，不写缓存（无原始 message，无法构造缓存键）。
    pub async fn report_feedback(
        &self,
        session_id: &str,
        current: &IntentResult,
        tool_result: Option<&str>,
    ) -> Option<IntentResult> {
        // 已重分类过的结果不再二次重分类，避免连锁递补
        if current.reclassified {
            return None;
        }

        // 成功判定：工具结果非空非空白且不像意图走偏（与 AiCallNode 失败判定保持一致）
        let success = tool_result
            .map(|t| !t.trim().is_empty() && !RuleIntentClassifier::looks_like_intent_mismatch(t))
            .unwrap_or(false);

        // 仅在确认为失败时记录，避免一轮多工具结果重复累计
        if !success {
            self.tracker.record_feedback(session_id, false);
        }

        if success {
            return None;
        }

        // 高置信度意图不轻易重分类（可能只是工具偶发失败）
        if current.confidence >= FEEDBACK_RECLASSIFY_THRESHOLD {
            return None;
        }

        // 工具结果明确提示"找不到/不存在" → 当前意图大概率走偏
        let mismatch = tool_result
            .map(RuleIntentClassifier::looks_like_intent_mismatch)
            .unwrap_or(false);
        if !mismatch {
            return None;
        }

        // 用候选意图递补
        if !current.candidate_intents.is_empty() {
            let mut candidates = current.candidate_intents.clone();
            let promoted = candidates.remove(0);
            let reclassified = IntentResult::new(promoted, current.confidence * CANDIDATE_DECAY)
                .with_entities(current.entities.clone())
                .with_candidates(candidates)
                .with_raw_response(current.raw_response.clone())
                .reclassified();
            tracing::info!(
                "[IntentService] 意图重分类: {:?} -> {:?} confidence={:.2}",
                current.intent.label(),
                reclassified.intent.label(),
                reclassified.confidence
            );
            self.tracker.update_context(session_id, reclassified.intent);
            return Some(reclassified);
        }

        // 无候选 → UNKNOWN，全交主模型
        let unknown = IntentResult::new(IntentType::Unknown, 0.0)
            .with_entities(current.entities.clone())
            .reclassified();
        tracing::info!(
            "[IntentService] 意图重分类: {:?} -> 未知(全交主模型)",
            current.intent.label()
        );
        self.tracker.update_context(session_id, unknown.intent);
        Some(unknown)
    }

    /// 调 LLM 分类器；未装配 LLM（configs 为空）时降级 UNKNOWN(0)，不阻塞主流程。
    async fn call_llm(&self, message: &str, recent: &[IntentType]) -> IntentResult {
        match &self.llm {
            Some(llm) => llm.classify(message, recent).await,
            None => IntentResult::new(IntentType::Unknown, 0.0),
        }
    }

    /// 将分类结果写入上下文追踪器，并放入 LRU 缓存（5 分钟）。
    fn record_and_cache(&self, session_id: &str, cache_key: &str, result: &IntentResult) {
        self.tracker.update_context(session_id, result.intent);
        self.cache.lock().put(cache_key, result.clone());
    }
}

/// 将分类结果降级为 UNKNOWN，用于连续失败后的兜底。
/// 保留原始结果的 entities / candidates / rawResponse，方便主模型获取更多上下文。
fn to_unknown(source: &IntentResult) -> IntentResult {
    IntentResult::new(IntentType::Unknown, 0.0)
        .with_entities(source.entities.clone())
        .with_candidates(source.candidate_intents.clone())
        .with_raw_response(source.raw_response.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> IntentService {
        IntentService::new(Arc::new(IntentContextTracker::new()), None)
    }

    #[tokio::test]
    async fn rule_high_confidence_short_circuits() {
        // "cpu"+"使用率" → 0.6 + 正则 0.2 = 0.8 ≥ 0.8 采信规则，无 LLM 也不降级
        let svc = service();
        let r = svc.classify("s1", "u1", "帮我看下 cpu 使用率").await;
        assert_eq!(r.intent, IntentType::Monitor);
        assert!(r.confidence >= 0.8);
    }

    #[tokio::test]
    async fn no_rule_hit_without_llm_degrades_unknown() {
        // 规则无命中且未装配 LLM → UNKNOWN(0)
        let svc = service();
        let r = svc.classify("s1", "u1", "今天天气怎么样哈哈哈").await;
        assert_eq!(r.intent, IntentType::Unknown);
        assert_eq!(r.confidence, 0.0);
    }

    #[tokio::test]
    async fn cache_hit_skips_reclassify_and_tracker_write() {
        let svc = service();
        // 第一次：规则 0.5 < 0.8 → LLM（None → UNKNOWN 0 < 0.5）→ 回退规则结果 Diagnose，record_and_cache 写 tracker
        let r1 = svc.classify("s1", "u1", "nginx 502 了").await;
        assert_eq!(r1.intent, IntentType::Diagnose);
        assert_eq!(svc.tracker.turn_count("s1"), 1);
        // 第二次同 message：缓存命中，turn_count 不增
        let r2 = svc.classify("s1", "u1", "nginx 502 了").await;
        assert_eq!(r2.intent, r1.intent);
        assert_eq!(svc.tracker.turn_count("s1"), 1, "缓存命中不再写 tracker");
    }

    #[tokio::test]
    async fn feedback_success_returns_none_and_keeps_failures() {
        let svc = service();
        svc.tracker.record_feedback("s1", false);
        assert_eq!(svc.tracker.get_consecutive_failures("s1"), 1);
        let current = IntentResult::new(IntentType::Diagnose, 0.6);
        let out = svc
            .report_feedback("s1", &current, Some("PONG"))
            .await;
        assert!(out.is_none());
        // 对标 Java IntentService.reportFeedback：成功路径只 return null，
        // 不重置 consecutive_failures（仅失败时 recordFeedback(false)）
        assert_eq!(
            svc.tracker.get_consecutive_failures("s1"),
            1,
            "成功不重置失败计数(对标 Java)"
        );
    }

    #[tokio::test]
    async fn feedback_high_confidence_no_reclassify_but_records_failure() {
        let svc = service();
        let current = IntentResult::new(IntentType::Diagnose, 0.75);
        let out = svc
            .report_feedback("s1", &current, Some("command not found"))
            .await;
        assert!(out.is_none(), "conf≥0.7 不重分类");
        assert_eq!(svc.tracker.get_consecutive_failures("s1"), 1, "失败仍记录");
    }

    #[tokio::test]
    async fn feedback_reclassified_result_not_reprocessed() {
        let svc = service();
        let current = IntentResult::new(IntentType::Configure, 0.4).reclassified();
        let out = svc
            .report_feedback("s1", &current, Some("No such file"))
            .await;
        assert!(out.is_none(), "已 reclassified 不再二次");
    }

    #[tokio::test]
    async fn feedback_mismatch_with_candidate_promotes_first() {
        let svc = service();
        let current = IntentResult::new(IntentType::Configure, 0.5)
            .with_candidates(vec![IntentType::Monitor, IntentType::Diagnose]);
        let out = svc
            .report_feedback("s1", &current, Some("No such file or directory"))
            .await
            .expect("应重分类");
        assert_eq!(out.intent, IntentType::Monitor, "候选[0] 递补");
        assert!((out.confidence - 0.4).abs() < 1e-9, "conf*0.8");
        assert!(out.reclassified);
        assert_eq!(out.candidate_intents, vec![IntentType::Diagnose], "去掉已用候选");
    }

    #[tokio::test]
    async fn feedback_mismatch_without_candidate_unknown() {
        let svc = service();
        let current = IntentResult::new(IntentType::Configure, 0.5);
        let out = svc
            .report_feedback("s1", &current, Some("文件不存在"))
            .await
            .expect("应重分类");
        assert_eq!(out.intent, IntentType::Unknown);
        assert_eq!(out.confidence, 0.0);
        assert!(out.reclassified);
    }

    #[tokio::test]
    async fn failure_fallback_path_skips_rule_layer() {
        let svc = service();
        // 连续失败 2 次 → 走 LLM 兜底路径；未装配 LLM → toUnknown(UNKNOWN 0.0)
        svc.tracker.record_feedback("s1", false);
        svc.tracker.record_feedback("s1", false);
        // 即使规则能高置信度命中（"cpu 使用率" 0.8），失败路径也跳过规则层
        let r = svc.classify("s1", "u1", "帮我看下 cpu 使用率").await;
        assert_eq!(r.intent, IntentType::Unknown);
        assert_eq!(r.confidence, 0.0);
    }
}
