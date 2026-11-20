//! provider — 上下文富化提供者
//!
//! 定义消息富化的统一契约：每个实现类指定 order（从大到小执行），
//! 通过 enrich 方法对原始消息做前缀注入等富化处理。
//! ContextService 在 build_prompt_context 中按 order 降序调用各 provider。

pub mod intent;
pub mod long_memory;
pub mod milestone;
pub mod recent_user;
pub mod system_info;

use async_trait::async_trait;

/// 富化上下文 — 传递给每个 Provider 的运行期信息
///
/// 字段说明：
/// - `user_id`：用户标识
/// - `session_id`：会话 id
/// - `terminal_session_id`：SSH 终端会话 id（复用 ai agent 执行 SSH 工具的同一通道，
///   为 None 时不做依赖 SSH 的富化）
#[derive(Debug, Clone)]
pub struct EnrichContext {
    pub user_id: String,
    pub session_id: String,
    pub terminal_session_id: Option<String>,
}

/// 上下文提供者契约
///
/// 实现类通过 `order()` 指定执行优先级（数值越大越先执行），
/// `enrich()` 对原始消息做富化处理后返回新消息。
#[async_trait]
pub trait ContextProvider: Send + Sync + std::any::Any {
    /// 执行顺序，数值越大越先执行
    fn order(&self) -> i32;

    /// 富化消息
    ///
    /// - `message`：用户原始消息
    /// - `ctx`：富化上下文
    /// 返回富化后的消息
    async fn enrich(&self, message: &str, ctx: &EnrichContext) -> anyhow::Result<String>;
}
