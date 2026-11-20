//! recent_user — 最近用户消息富化提供者
//!
//! 在消息富化阶段，通过 SessionMemoryRepository 按 session_id 从 DB 查询
//! 最近 2 条用户原消息（富化前口径），拼接 `[最近用户消息]` 前缀注入 prompt，
//! 让 LLM 感知用户近期的关注点与问题脉络。
//!
//! order=25，低于 MileStoneProvider(50)，贴近原始消息注入。
//!
//! 解耦说明：provider 只依赖 domain 端口 SessionMemoryRepository，不触碰
//! agent_runtime 链路；当前轮用户消息在流结束后才 append_messages 落库，
//! 故富化时查到的必然是前几轮消息，不会自我重复。

use std::sync::Arc;

use async_trait::async_trait;

use crate::agent::service::context::provider::{ContextProvider, EnrichContext};
use crate::agent::service::context::SessionMemoryRepository;

/// 注入的最近用户消息条数
const RECENT_USER_LIMIT: usize = 2;

/// 最近用户消息富化提供者
///
/// 持有 SessionMemoryRepository（与 AiCallNode 持久化复用的同一实例），
/// enrich 时按 session_id 查最近 2 条 role='user' 消息注入 prompt。
pub struct RecentUserMessagesProvider {
    repo: Arc<dyn SessionMemoryRepository>,
}

impl RecentUserMessagesProvider {
    pub fn new(repo: Arc<dyn SessionMemoryRepository>) -> Self {
        Self { repo }
    }
}

#[async_trait]
impl ContextProvider for RecentUserMessagesProvider {
    /// order=25，低于 MileStoneProvider(50)
    fn order(&self) -> i32 {
        25
    }

    async fn enrich(&self, message: &str, ctx: &EnrichContext) -> anyhow::Result<String> {
        let msgs = match self
            .repo
            .load_recent_user_messages(&ctx.session_id, RECENT_USER_LIMIT)
            .await
        {
            Ok(msgs) => msgs,
            Err(e) => {
                tracing::warn!(
                    "[RecentUserMessagesProvider] 查询最近用户消息失败,session_id={}: {}",
                    ctx.session_id,
                    e
                );
                return Ok(message.to_string());
            }
        };
        if msgs.is_empty() {
            return Ok(message.to_string());
        }

        let mut buf = String::from("\n[最近用户消息 — 按时间正序,模型可参考用户近期关注点]\n");
        for (i, m) in msgs.iter().enumerate() {
            buf.push_str(&format!("{}. {}\n", i + 1, m.content.trim()));
        }
        buf.push('\n');
        Ok(format!("{}{}", buf, message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::service::context::SessionMemoryMessage;

    /// 测试替身：仅实现 load_recent_user_messages，其余方法不会被执行
    struct FakeRepo {
        /// 用户消息（时间正序）
        msgs: Vec<SessionMemoryMessage>,
    }

    #[async_trait]
    impl SessionMemoryRepository for FakeRepo {
        async fn load_recent_user_messages(
            &self,
            _session_id: &str,
            limit: usize,
        ) -> anyhow::Result<Vec<SessionMemoryMessage>> {
            Ok(self
                .msgs
                .iter()
                .rev()
                .take(limit)
                .rev()
                .cloned()
                .collect())
        }
        async fn load_recent_messages(
            &self,
            _session_id: &str,
            _limit: usize,
        ) -> anyhow::Result<Vec<SessionMemoryMessage>> {
            unimplemented!()
        }
        async fn load_messages_range(
            &self,
            _session_id: &str,
            _from_seq_exclusive: i64,
            _to_seq_inclusive: i64,
        ) -> anyhow::Result<Vec<SessionMemoryMessage>> {
            unimplemented!()
        }
        async fn load_max_seq(&self, _session_id: &str) -> anyhow::Result<i64> {
            unimplemented!()
        }
        async fn load_display_messages(
            &self,
            _session_id: &str,
            _limit: usize,
        ) -> anyhow::Result<Vec<SessionMemoryMessage>> {
            unimplemented!()
        }
        async fn append_messages(
            &self,
            _session_id: &str,
            _msgs: &[SessionMemoryMessage],
        ) -> anyhow::Result<()> {
            unimplemented!()
        }
        async fn load_milestones(
            &self,
            _session_id: &str,
        ) -> anyhow::Result<Vec<crate::agent::service::context::MileStone>> {
            unimplemented!()
        }
        async fn save_milestones(
            &self,
            _session_id: &str,
            _stones: &[crate::agent::service::context::MileStone],
        ) -> anyhow::Result<()> {
            unimplemented!()
        }
        async fn upsert_session_meta(
            &self,
            _meta: &crate::agent::service::context::SessionMeta,
        ) -> anyhow::Result<()> {
            unimplemented!()
        }
        async fn list_sessions_by_user(
            &self,
            _user_id: &str,
        ) -> anyhow::Result<Vec<crate::agent::service::context::SessionMeta>> {
            unimplemented!()
        }
    }

    fn user_msg(content: &str) -> SessionMemoryMessage {
        SessionMemoryMessage {
            role: "user".to_string(),
            content: content.to_string(),
            ..Default::default()
        }
    }

    fn enrich_ctx(session_id: &str) -> EnrichContext {
        EnrichContext {
            user_id: "u1".to_string(),
            session_id: session_id.to_string(),
            terminal_session_id: None,
        }
    }

    #[tokio::test]
    async fn enrich_prefixes_recent_two_user_messages() {
        let repo = Arc::new(FakeRepo {
            msgs: vec![
                user_msg("第一条提问"),
                user_msg("第二条提问"),
                user_msg("第三条提问"),
            ],
        });
        let provider = RecentUserMessagesProvider::new(repo);
        let out = provider
            .enrich("当前这条", &enrich_ctx("s1"))
            .await
            .unwrap();
        // 只注入最近 2 条，且按时间正序（第2条在前、第3条在后）
        assert!(!out.contains("第一条提问"), "不应注入更早的消息,out={out}");
        assert!(out.contains("[最近用户消息"), "out={out}");
        let i2 = out.find("第二条提问").unwrap();
        let i3 = out.find("第三条提问").unwrap();
        assert!(i2 < i3, "应按时间正序排列,out={out}");
        assert!(out.ends_with("当前这条"), "原消息应保留在后,out={out}");
    }

    #[tokio::test]
    async fn enrich_without_history_returns_message_unchanged() {
        let repo = Arc::new(FakeRepo { msgs: Vec::new() });
        let provider = RecentUserMessagesProvider::new(repo);
        let out = provider
            .enrich("hello", &enrich_ctx("no-such-session"))
            .await
            .unwrap();
        assert_eq!(out, "hello");
    }

    #[tokio::test]
    async fn enrich_with_single_user_message_prefixes_it() {
        let repo = Arc::new(FakeRepo {
            msgs: vec![user_msg("只有一个历史提问")],
        });
        let provider = RecentUserMessagesProvider::new(repo);
        let out = provider
            .enrich("当前这条", &enrich_ctx("s1"))
            .await
            .unwrap();
        assert!(out.contains("[最近用户消息"), "out={out}");
        assert!(out.contains("只有一个历史提问"), "out={out}");
        assert!(out.ends_with("当前这条"), "原消息应保留在后,out={out}");
    }

    #[test]
    fn order_below_milestone() {
        let repo = Arc::new(FakeRepo { msgs: Vec::new() });
        let provider = RecentUserMessagesProvider::new(repo);
        assert_eq!(provider.order(), 25);
    }
}
