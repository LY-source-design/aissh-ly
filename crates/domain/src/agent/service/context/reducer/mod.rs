//! reducer — 上下文剪裁/压缩模块
//!
//! 在 token 预算内对消息历史做剪裁，避免多轮对话 + 工具结果把 LLM 上下文窗口撑爆。
//!
//! 体系架构（对应 Java 侧 walissh-server domain/context/reducer）：
//! ```text
//!                 ContextService::trim_history()
//!                          |
//!                          v
//!                    HybridReducer（组合策略，实际使用）
//!                     |              |
//!                     v              v
//!            PriorityReducer   SlidingWindowReducer
//!            （重要性：错误/     （时效性：最近20条
//!              关键指令不丢）     + token 预算）
//!                     |              |
//!                     +------∩-------+
//!                            |
//!                            v
//!                  交集 + 保底最近2条 --> 裁剪后的历史
//! ```

pub mod hybrid;
pub mod priority;
pub mod sliding_window;

pub use hybrid::HybridReducer;
pub use priority::PriorityReducer;
pub use sliding_window::SlidingWindowReducer;

/// 剪裁器处理的消息类型（domain 自洽类型，不依赖 agent_runtime::HistoryMessage）
///
/// 对应 Java 侧 `Map<String, Object>` 中 reducer 访问的 role + content 两个字段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextMessage {
    /// 角色：system / user / assistant / tool
    pub role: String,
    /// 消息内容
    pub content: String,
    /// provider 返回的 assistant message id(如 msg_...);非 assistant 行为 None
    pub message_id: Option<String>,
}

/// 消息剪裁器契约
///
/// 在 token 预算内对消息历史做剪裁，返回剪裁后的消息列表（保持时间正序）。
pub trait MessageReducer: Send + Sync {
    /// 剪裁消息历史
    ///
    /// - `messages`：原始消息列表（按时间正序）
    /// - `token_budget`：token 预算
    /// 返回剪裁后的消息列表（保持时间正序）
    fn reduce(&self, messages: &[ContextMessage], token_budget: usize) -> Vec<ContextMessage>;
}
