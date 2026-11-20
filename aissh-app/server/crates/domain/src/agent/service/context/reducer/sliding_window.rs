//! sliding_window — 滑动窗口剪裁器
//!
//! 保留"最近"的消息——从新到旧逐条装入窗口，
//! 受"窗口条数（20）+ token 预算"双重限制，任一超限即停止。
//! 时效性保障：最近的对话对当前推理最重要。
//!
//! 运行过程：
//! ```text
//!   messages:  [m0][m1][m2] ... [mN-2][mN-1]   （时间正序，右新左旧）
//!                                   <--------+
//!                                   从尾部向前逐条扫描
//!                     |
//!                     v
//!   每条消息: window.len() >= 20 ?            --是--> 停止
//!             used_tokens + msg_tokens > 预算 ?  --是--> 停止
//!                     |否
//!                     v
//!             追加到窗口尾部，最后统一反转保持正序
//!                     |
//!                     v
//!   返回 window（最近 <=20 条且总 token 不超预算的消息）
//! ```
//! token 估算：粗略按 content 字符数 / 2（2 个字符约 1 token）。

use super::{ContextMessage, MessageReducer};

/// 滑动窗口默认条数上限
const DEFAULT_WINDOW_SIZE: usize = 20;

/// 滑动窗口剪裁器
pub struct SlidingWindowReducer;

impl SlidingWindowReducer {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SlidingWindowReducer {
    fn default() -> Self {
        Self::new()
    }
}

impl MessageReducer for SlidingWindowReducer {
    fn reduce(&self, messages: &[ContextMessage], token_budget: usize) -> Vec<ContextMessage> {
        let mut window: Vec<ContextMessage> = Vec::new();
        let mut used_tokens = 0usize;

        // 从新到旧逐条添加，直到超出 token 预算或窗口大小
        for msg in messages.iter().rev() {
            let msg_tokens = estimate_token(msg);
            if window.len() >= DEFAULT_WINDOW_SIZE || used_tokens + msg_tokens > token_budget {
                break;
            }
            window.push(msg.clone());
            used_tokens += msg_tokens;
        }

        // 追加时是从新到旧，反转后恢复时间正序（旧 -> 新）
        window.reverse();
        window
    }
}

/// token 估算：粗略按 content 字符数 / 2（2 个字符约 1 token）
fn estimate_token(message: &ContextMessage) -> usize {
    message.content.chars().count() / 2
}
