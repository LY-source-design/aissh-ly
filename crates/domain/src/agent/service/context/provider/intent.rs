//! intent — 意图富化提供者
//!
//! 在消息富化阶段，从 IntentContextTracker 读取当前会话最近一条意图，
//! 拼接 `\n[用户意图]\n{label}\n` 前缀注入 prompt，让 LLM 感知用户意图。
//! 对标 Java `DynamicPromptBuilder` 的 `[用户意图]` 标签注入。
//!
//! order=75，低于 SystemInfoContextProvider(100)、高于 MileStoneProvider(50)。
//!
//! 口径说明：Java 由 AiCallNode 显式 setCurrentIntent 给 DynamicPromptBuilder；
//! Rust 端 classify 在 build_prompt_context 之前调用且已 tracker.update_context，
//! 故 provider 读 tracker 最近一条即当前意图，等价。

use std::sync::Arc;

use async_trait::async_trait;

use crate::agent::service::context::provider::{ContextProvider, EnrichContext};
use crate::agent::service::intent::IntentContextTracker;

/// 意图富化提供者
///
/// 持有共享的 IntentContextTracker 单例引用，enrich 时按 session_id 读取最近意图。
/// 与 IntentService（分类后写 tracker）共享同一 Arc 实例（provider 读、Service 写）。
pub struct IntentContextProvider {
    tracker: Arc<IntentContextTracker>,
}

impl IntentContextProvider {
    pub fn new(tracker: Arc<IntentContextTracker>) -> Self {
        Self { tracker }
    }
}

#[async_trait]
impl ContextProvider for IntentContextProvider {
    /// order=75，低于 SystemInfoContextProvider(100)，高于 MileStoneProvider(50)
    fn order(&self) -> i32 {
        75
    }

    async fn enrich(&self, message: &str, ctx: &EnrichContext) -> anyhow::Result<String> {
        match self.tracker.last_intent(&ctx.session_id) {
            Some(t) => Ok(format!("\n[用户意图]\n{}\n{}", t.label(), message)),
            None => Ok(message.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::service::intent::IntentType;

    fn enrich_ctx(session_id: &str) -> EnrichContext {
        EnrichContext {
            user_id: "u1".to_string(),
            session_id: session_id.to_string(),
            terminal_session_id: None,
        }
    }

    #[tokio::test]
    async fn enrich_with_recent_intent_prefixes_label() {
        let tracker = Arc::new(IntentContextTracker::new());
        tracker.update_context("s1", IntentType::Diagnose);
        let provider = IntentContextProvider::new(tracker);
        let out = provider
            .enrich("nginx 502 了", &enrich_ctx("s1"))
            .await
            .unwrap();
        assert!(out.contains("[用户意图]"), "out={out}");
        assert!(out.contains("诊断问题"), "out={out}");
        assert!(out.ends_with("nginx 502 了"), "原消息应保留在后,out={out}");
    }

    #[tokio::test]
    async fn enrich_without_intent_returns_message_unchanged() {
        let tracker = Arc::new(IntentContextTracker::new());
        let provider = IntentContextProvider::new(tracker);
        let out = provider
            .enrich("hello", &enrich_ctx("no-such-session"))
            .await
            .unwrap();
        assert_eq!(out, "hello");
    }

    #[test]
    fn order_between_system_info_and_milestone() {
        let tracker = Arc::new(IntentContextTracker::new());
        let provider = IntentContextProvider::new(tracker);
        assert_eq!(provider.order(), 75);
    }
}
