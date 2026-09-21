//! dto — HTTP 请求/响应 DTO（serde, 字段名对齐 Java 端 camelCase）
//!
//! 对照 aissh-api 的：
//! - ChatRequestDTO
//! - CreateSessionRequestDTO / CreateSessionResponseDTO
//! - ChatResponseDTO / AiAgentConfigResponseDTO
//! - Response<T> 统一包装

use serde::{Deserialize, Serialize};

// ============================================================================
// 请求 DTO
// ============================================================================

/// 非流式/流式对话请求体
#[derive(Debug, Deserialize)]
pub struct ChatRequest {
    /// 目标 agent id
    #[serde(rename = "agentId")]
    pub agent_id: String,
    /// 用户标识
    #[serde(rename = "userId")]
    pub user_id: String,
    /// 会话 id（为空则自动生成）
    #[serde(rename = "sessionId")]
    pub session_id: Option<String>,
    /// 用户消息
    pub message: String,
    /// SSH 终端会话 id（预留，暂未使用）
    #[serde(rename = "terminalSessionId")]
    pub terminal_session_id: Option<String>,
}

/// 创建会话请求体
#[derive(Debug, Deserialize)]
pub struct CreateSessionRequest {
    #[serde(rename = "agentId")]
    pub agent_id: String,
    #[serde(rename = "userId")]
    pub user_id: String,
}

// ============================================================================
// 响应 DTO
// ============================================================================

/// 统一响应包装（对应 Java Response<T> { code, info, data }）
#[derive(Debug, Serialize)]
pub struct ApiResponse<T: Serialize> {
    pub code: String,
    pub info: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
}

impl<T: Serialize> ApiResponse<T> {
    pub fn ok(data: T) -> Self {
        Self {
            code: "0000".into(),
            info: "success".into(),
            data: Some(data),
        }
    }

    pub fn err(code: impl Into<String>, info: impl Into<String>) -> ApiResponse<T> {
        Self {
            code: code.into(),
            info: info.into(),
            data: None,
        }
    }
}

/// Agent 配置列表项
#[derive(Debug, Serialize)]
pub struct AiAgentConfigResponse {
    #[serde(rename = "agentId")]
    pub agent_id: String,
    #[serde(rename = "agentName")]
    pub agent_name: String,
    #[serde(rename = "agentDesc")]
    pub agent_desc: String,
}

/// 创建会话响应
#[derive(Debug, Serialize)]
pub struct CreateSessionResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

/// 非流式对话响应
#[derive(Debug, Serialize)]
pub struct ChatResponse {
    pub content: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
}
