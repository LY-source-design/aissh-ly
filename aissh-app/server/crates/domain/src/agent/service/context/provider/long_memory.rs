//! long_memory — 长期记忆召回富化提供者
//!
//! order=80（先于 Intent(75) 注入，作为背景前缀）。
//! 按 `{user_id}:{connection_id}` 作用域混合召回 + 重排，取 top5 拼成 `[长期记忆]` 前缀。
//! 失败或为空 → 原消息返回，不阻塞对话。

use std::sync::Arc;

use async_trait::async_trait;

use crate::agent::service::context::provider::{ContextProvider, EnrichContext};
use crate::agent::service::memory::longmemory::{RecallService, resolve_flag};
use crate::ssh::SshTerminalService;

/// 长期记忆召回提供者
pub struct LongMemoryContextProvider {
    recall: Arc<RecallService>,
    terminal: Option<Arc<SshTerminalService>>,
}

impl LongMemoryContextProvider {
    pub fn new(recall: Arc<RecallService>, terminal: Option<Arc<SshTerminalService>>) -> Self {
        Self { recall, terminal }
    }
}

#[async_trait]
impl ContextProvider for LongMemoryContextProvider {
    /// order=80，晚于 SystemInfo(100)，早于 Intent(75)
    fn order(&self) -> i32 {
        80
    }

    async fn enrich(&self, message: &str, ctx: &EnrichContext) -> anyhow::Result<String> {
        let flag = resolve_flag(
            &ctx.user_id,
            ctx.terminal_session_id.as_deref(),
            self.terminal.as_ref(),
        )
        .await;

        let scored = self.recall.hybrid_recall(&flag, message).await;
        if scored.is_empty() {
            return Ok(message.to_string());
        }

        let mut body = String::from(
            "[长期记忆 — 与当前问题相关的用户偏好/事实/历史经验,按相关度排序]\n",
        );
        for (i, s) in scored.iter().enumerate() {
            body.push_str(&format!(
                "{}. [{}] {} (相关度 {:.0})\n",
                i + 1,
                s.entry.category.label(),
                s.entry.message,
                s.final_score
            ));
        }
        body.push('\n');
        Ok(format!("{}{}", body, message))
    }
}
