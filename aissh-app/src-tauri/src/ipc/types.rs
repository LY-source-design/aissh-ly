//! IPC 命令层的载荷类型

use serde::Serialize;

/// `api_request` 的响应：状态码 + 响应头 + base64 编码体
///
/// 流式分支（chat_stream）首帧先发 `@meta:{该结构的 JSON}`（body 为 None），
/// 后续帧为 base64 分片；前端补丁识别 `@meta:` 前缀后跳过。
#[derive(Debug, Serialize)]
pub struct IpcResponse {
    pub status: u16,
    /// (name, value) 对；前端用 Headers.append 重建（保留多值语义）
    pub headers: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}
