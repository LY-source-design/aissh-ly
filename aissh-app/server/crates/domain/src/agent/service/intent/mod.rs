//! intent — 意图判断子系统（对标 walissh-server Java intent 包）
//!
//! 三层级联：规则分类（<1ms，conf≥0.8 采信）→ LLM 分类（conf≥0.5 采信，否则回退规则）
//! → 反馈回路（工具失败且像意图走偏时候选递补重分类，仅一次）。
//! 带 LRU 缓存（200 条 / 5min）与会话级上下文跟踪（意图历史滑窗 + 连续失败计数）。
//!
//! 裁剪范围（按用户要求）：不实现任务态（TaskState）与任务表；
//! CONTINUE 无任务态分支，固定 conf=0.9 短路采信。
//!
//! 对外 re-export 全部公共类型与常量。

pub mod llm;
pub mod model;
pub mod rules;
pub mod service;
pub mod tracker;

pub use llm::LLMIntentClassifier;
pub use model::{
    IntentResult, IntentType, CACHE_MAX_ENTRIES, CACHE_TTL_SECS, CANDIDATE_DECAY,
    COMPOUND_MAX_CONFIDENCE, COMPOUND_THRESHOLD, CONTINUE_CONFIDENCE, FAILURE_FALLBACK_THRESHOLD,
    FEEDBACK_RECLASSIFY_THRESHOLD, INTENT_MISMATCH_MARKERS, LLM_ACCEPT_CONFIDENCE,
    LLM_FALLBACK_CONFIDENCE, MAX_SESSIONS, RULE_HIGH_CONFIDENCE, SESSION_TTL_SECS, WINDOW_SIZE,
};
pub use rules::RuleIntentClassifier;
pub use service::IntentService;
pub use tracker::IntentContextTracker;
