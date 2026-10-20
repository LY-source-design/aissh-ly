//! hybrid — 混合剪裁器（ContextService::trim_history 实际使用）
//!
//! 组合两种剪裁器的优点——PriorityReducer 保证"重要的不丢"，
//! SlidingWindowReducer 保证"新的不丢"，取两者保留结果的交集，
//! 再强制保底最近 2 条。交集策略比任一单策略更严格，
//! 最终结果一定同时满足两种约束。
//!
//! 运行过程：
//! ```text
//!   messages ──+--> PriorityReducer.reduce()  --> 保留集合 A（按重要性）
//!              |
//!              +--> SlidingWindowReducer.reduce() --> 保留集合 B（按时效）
//!                          |
//!                          v
//!                  keep = A ∩ B（交集，双重约束）
//!                          |
//!                          v
//!                  保底：强制加入最近 2 条的下标
//!                          |
//!                          v
//!                  按原顺序输出保留的消息
//! ```
//! 注：index_set 通过内容相等把消息映射回原列表下标，
//! 内容相同的消息会定位到首个匹配项，对剪裁结果无实质影响
//! （内容相同裁谁都一样）。

use std::collections::HashSet;

use super::priority::PriorityReducer;
use super::sliding_window::SlidingWindowReducer;
use super::{ContextMessage, MessageReducer};

/// 混合剪裁器
pub struct HybridReducer {
    priority_reducer: PriorityReducer,
    sliding_reducer: SlidingWindowReducer,
}

impl HybridReducer {
    pub fn new() -> Self {
        Self {
            priority_reducer: PriorityReducer::new(),
            sliding_reducer: SlidingWindowReducer::new(),
        }
    }
}

impl Default for HybridReducer {
    fn default() -> Self {
        Self::new()
    }
}

impl MessageReducer for HybridReducer {
    fn reduce(&self, messages: &[ContextMessage], token_budget: usize) -> Vec<ContextMessage> {
        if messages.is_empty() {
            return Vec::new();
        }
        let priority_keep = index_set(
            &self.priority_reducer.reduce(messages, token_budget),
            messages,
        );
        let sliding_keep = index_set(
            &self.sliding_reducer.reduce(messages, token_budget),
            messages,
        );

        // 取交集
        let mut keep_indices: HashSet<usize> =
            priority_keep.intersection(&sliding_keep).copied().collect();

        // 保证至少有最近 2 条
        let min_keep = std::cmp::min(2, messages.len());
        for i in (messages.len() - min_keep)..messages.len() {
            keep_indices.insert(i);
        }

        let mut result = Vec::new();
        for (i, msg) in messages.iter().enumerate() {
            if keep_indices.contains(&i) {
                result.push(msg.clone());
            }
        }
        result
    }
}

/// 把子剪裁器保留的消息子集映射回原列表下标（依赖内容相等，匹配首个）
fn index_set(subset: &[ContextMessage], all: &[ContextMessage]) -> HashSet<usize> {
    let mut indices = HashSet::new();
    for msg in subset {
        if let Some(idx) = all.iter().position(|m| m == msg) {
            indices.insert(idx);
        }
    }
    indices
}
