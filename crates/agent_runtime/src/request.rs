//! ReActRequest — ReAct 责任链的输入请求参数（T）

/// ReAct 责任链入口请求
///
/// 对应 Java ChatRequestDTO 的子集，由 trigger 层从 HTTP body 构造后传入。
/// 注意：责任链节点应消费该结构的所有权（apply 参数 by value）。
#[derive(Debug, Clone)]
pub struct ReActRequest {
    /// 目标 agent id
    pub agent_id: String,
    /// 用户标识
    pub user_id: String,
    /// 会话 id（trigger 层生成或前端传入）
    pub session_id: String,
    /// 用户原始消息
    pub message: String,
    /// SSH 终端会话 id（透传给 domain AgentRunner）
    pub terminal_session_id: Option<String>,
}

impl ReActRequest {
    pub fn new(
        agent_id: impl Into<String>,
        user_id: impl Into<String>,
        session_id: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            user_id: user_id.into(),
            session_id: session_id.into(),
            message: message.into(),
            terminal_session_id: None,
        }
    }

    pub fn with_terminal_session(mut self, tid: impl Into<String>) -> Self {
        self.terminal_session_id = Some(tid.into());
        self
    }
}
