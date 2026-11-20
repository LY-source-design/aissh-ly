//! service — ContextService
//!
//! 上下文处理聚合服务，统一承载：
//! - 提示词富化：按 order 降序执行所有 ContextProvider 的 enrich
//! - 上下文剪裁：trim_history 在 token 预算内剪裁历史（HybridReducer）
//!
//! 主入口 build_prompt_context：
//! 1. 顺序执行所有 provider 的富化函数（按 order 降序）
//! 2. 返回 PromptContextVO（当前仅携带富化后的 prompt）
//!
//! 另一入口 trim_history：对消息历史做剪裁，避免上下文窗口撑爆。

use std::sync::Arc;

use crate::agent::model::valobj::prompt_context::PromptContextVO;

use super::provider::{ContextProvider, EnrichContext};
use super::reducer::{ContextMessage, HybridReducer, MessageReducer};

/// 默认 token 预算（适配 1M 上下文窗口模型，给历史记忆留 ~100K 空间）
const DEFAULT_MAX_CONTEXT_TOKENS: usize = 100_000;

/// 上下文处理聚合服务
///
/// 持有一组 ContextProvider 实现，按 order 降序执行富化，
/// 最终封装为 PromptContextVO 返回；同时持有 HybridReducer 用于剪裁历史。
pub struct ContextService {
    providers: Vec<Box<dyn ContextProvider>>,
    /// 混合剪裁器（trim_history 实际使用：PriorityReducer ∩ SlidingWindowReducer + 保底2条）
    hybrid_reducer: HybridReducer,
}

/// 类型别名：Arc 包裹的 ContextService（供 agent_runtime 层注入）
pub type ArcContextService = Arc<ContextService>;

impl ContextService {
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
            hybrid_reducer: HybridReducer::new(),
        }
    }

    /// 注册一个上下文提供者
    pub fn register(&mut self, provider: Box<dyn ContextProvider>) -> &mut Self {
        self.providers.push(provider);
        self
    }

    /// 构建 Prompt 上下文
    ///
    /// 流程：
    /// 1. 按 order 降序依次执行所有 provider 的 enrich（单个失败 warn 跳过）
    /// 2. 封装为 PromptContextVO 返回（当前仅含富化后的 prompt）
    pub async fn build_prompt_context(
        &self,
        message: &str,
        ctx: &EnrichContext,
    ) -> anyhow::Result<PromptContextVO> {
        // ===== 1. 顺序执行所有 provider 的富化函数（按 order 降序）=====
        // 按 order 降序排序（数值越大越先执行）
        let mut ordered: Vec<&Box<dyn ContextProvider>> = self.providers.iter().collect();
        ordered.sort_by(|a, b| b.order().cmp(&a.order()));

        let mut current = message.to_string();
        for provider in ordered {
            match provider.enrich(&current, ctx).await {
                Ok(enriched) => current = enriched,
                Err(e) => {
                    tracing::warn!(
                        "[ContextProvider] provider order={} 富化失败,跳过: {}",
                        provider.order(),
                        e
                    );
                }
            }
        }

        // ===== 2. 封装 PromptContextVO 返回 =====
        Ok(PromptContextVO::new(current))
    }

    /// 剪裁上下文历史
    ///
    /// 在 token 预算内对消息历史做剪裁，默认使用 HybridReducer
    /// （重要性 ∩ 时效性 + 保底最近 2 条）。
    ///
    /// - `history`：原始消息列表（按时间正序）
    /// - `token_budget`：token 预算，传 0 时使用默认 8000
    /// 返回剪裁后的消息列表（保持时间正序）
    pub fn trim_history(
        &self,
        history: &[ContextMessage],
        token_budget: usize,
    ) -> Vec<ContextMessage> {
        if history.is_empty() {
            return Vec::new();
        }
        let budget = if token_budget > 0 {
            token_budget
        } else {
            DEFAULT_MAX_CONTEXT_TOKENS
        };
        self.hybrid_reducer.reduce(history, budget)
    }
}

impl Default for ContextService {
    fn default() -> Self {
        Self::new()
    }
}
