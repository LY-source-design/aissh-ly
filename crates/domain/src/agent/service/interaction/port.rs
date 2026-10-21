//! interaction/port — 前端方案选择通知端口
//!
//! domain 定义契约,由 trigger 层(HTTP/WebSocket)实现,避免 domain 依赖 axum。

use async_trait::async_trait;

use super::model::ChooseRequest;

/// 前端方案选择通知端口
///
/// `choose` 工具通过该端口把方案列表推送到指定会话的前端连接。
#[async_trait]
pub trait UiChoiceChannel: Send + Sync {
    /// 向指定会话的前端推送方案选择请求
    ///
    /// 返回 `false` 表示该会话当前没有活跃的前端连接(或推送失败),
    /// 上层应向模型返回「交互渠道不可用」的结构化结果。
    async fn notify_choose(&self, session_id: &str, req: ChooseRequest) -> bool;
}
