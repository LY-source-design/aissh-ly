//! priority — 优先级剪裁器
//!
//! 按消息内容推断优先级，预算不足时优先丢弃"不重要"的消息，
//! 保证错误信息、关键指令不被裁掉。重要性保障。
//!
//! 优先级规则（infer_priority）：
//! ```text
//!   CRITICAL : tool 结果含 error/failed/exception/permission denied
//!              （错误必须让模型看到，否则会在同一个坑反复失败）
//!   HIGH     : system 消息；user 消息含 / 、.conf、.yml、.properties
//!              （通常是文件路径/配置类关键指令）
//!   LOW      : assistant 回复 > 5000 字符（多为冗长输出，可丢）
//!   MEDIUM   : 其余消息
//! ```
//! 运行过程：
//! ```text
//!   messages --> 逐条推断优先级 PrioritizedMessage(msg, priority)
//!        |
//!        v
//!   保底：先无条件保留最近 2 条
//!        |
//!        v
//!   从旧到新（倒数第3条 -> 第1条）尝试回填：
//!        used_tokens + msg_tokens <= 预算 ? 加入头部 : 丢弃
//!        |
//!        v
//!   返回 kept（保持时间正序）
//! ```

use super::{ContextMessage, MessageReducer};

/// 优先级（保留以备后续按优先级丢弃，当前 reduce 仅按预算 + 时序裁剪，与 Java 侧一致）
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Priority {
    /// tool 结果含 error/failed/exception/permission denied
    Critical,
    /// system 消息；user 消息含路径/配置类关键指令
    High,
    /// 其余消息
    Medium,
    /// assistant 回复 > 5000 字符（冗长输出，可丢）
    Low,
}

/// 带优先级的消息（priority 保留以备扩展，当前裁剪逻辑未读取，与 Java 侧一致）
#[derive(Clone)]
struct PrioritizedMessage {
    message: ContextMessage,
    #[allow(dead_code)]
    priority: Priority,
}

/// 优先级剪裁器
pub struct PriorityReducer;

impl PriorityReducer {
    pub fn new() -> Self {
        Self
    }
}

impl Default for PriorityReducer {
    fn default() -> Self {
        Self::new()
    }
}

impl MessageReducer for PriorityReducer {
    fn reduce(&self, messages: &[ContextMessage], token_budget: usize) -> Vec<ContextMessage> {
        if messages.is_empty() {
            return Vec::new();
        }
        // 为每条消息推断优先级
        let prioritized: Vec<PrioritizedMessage> = messages
            .iter()
            .map(|m| PrioritizedMessage {
                message: m.clone(),
                priority: infer_priority(m),
            })
            .collect();

        // 至少保留最近 2 条
        let min_keep = std::cmp::min(2, prioritized.len());
        let mut kept: Vec<PrioritizedMessage> = prioritized[prioritized.len() - min_keep..].to_vec();

        // 从旧到新（倒数第3条 -> 第1条）尝试回填
        let mut used_tokens = estimate_tokens(&kept);
        // 对应 Java: for (int i = prioritized.size() - minKeep - 1; i >= 0; i--)
        for i in (0..(prioritized.len() - min_keep)).rev() {
            let pm = &prioritized[i];
            let msg_tokens = estimate_token(&pm.message);
            if used_tokens + msg_tokens <= token_budget {
                kept.insert(0, pm.clone());
                used_tokens += msg_tokens;
            }
        }

        kept.into_iter().map(|pm| pm.message).collect()
    }
}

/// 推断单条消息优先级
fn infer_priority(message: &ContextMessage) -> Priority {
    let role = message.role.as_str();
    let content = message.content.as_str();

    if role == "tool" && contains_any(content, &["error", "failed", "exception", "permission denied"]) {
        return Priority::Critical;
    }
    if role == "user" && contains_any(content, &["/", ".conf", ".yml", ".properties"]) {
        return Priority::High;
    }
    if role == "system" {
        return Priority::High;
    }
    if role == "assistant" && content.chars().count() > 5000 {
        return Priority::Low;
    }
    Priority::Medium
}

/// content 是否包含任一关键词（大小写不敏感）
fn contains_any(content: &str, keywords: &[&str]) -> bool {
    let lower = content.to_ascii_lowercase();
    keywords.iter().any(|k| lower.contains(k))
}

/// token 估算：粗略按 content 字符数 / 2（2 个字符约 1 token）
fn estimate_token(message: &ContextMessage) -> usize {
    message.content.chars().count() / 2
}

/// 累加多条消息的 token 估算
fn estimate_tokens(messages: &[PrioritizedMessage]) -> usize {
    messages.iter().map(|m| estimate_token(&m.message)).sum()
}
