//! model — 会话记忆持久化值对象

/// 会话记忆单条记录(domain 自洽,不依赖 agent_runtime::HistoryMessage)
///
/// 对应 SQLite `session_memory` 表一行:role + content + 可选 tool 三元组。
/// - 用户原信息:role=user, content=富化前的原始消息, tool_* 全 None
/// - ai 文本回复:role=assistant, content=文本, tool_* 全 None
/// - ai 工具调用:role=assistant, content="", tool_name+tool_args 填充
/// - 工具结果:role=tool, content="", tool_name+tool_result 填充
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionMemoryMessage {
    /// 角色:user / assistant / tool
    pub role: String,
    /// 文本内容(用户原信息 或 ai 文本回复;工具调用/结果此字段可为空)
    pub content: String,
    /// 工具名(assistant 发起调用 / tool 回执)
    pub tool_name: Option<String>,
    /// 工具参数(assistant 调用)
    pub tool_args: Option<String>,
    /// 工具结果(tool 回执)
    pub tool_result: Option<String>,
    /// provider 返回的 assistant message id(如 msg_...);用户/工具行恒为 None
    pub message_id: Option<String>,
    /// 落库时间(本地时区字符串, 由 DB DEFAULT 生成);
    /// 仅展示口径(load_display_messages)读取, 供前端历史消息渲染时间戳, 模型口径忽略
    pub created_at: Option<String>,
}

/// 会话元数据值对象(会话清单维度)
///
/// 对应 SQLite `session_meta` 表一行:归属 + 标题 + 时间戳。
/// 用于"按用户列出其所有会话",不承载消息内容。
/// - title:首轮对话时取用户首个问题的前缀截断(见 RootNode),后续轮次不再覆盖
/// - created_at/updated_at:落库时间戳(本地时区字符串),updated_at 每轮刷新用于按活跃度排序
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionMeta {
    /// 会话 id
    pub session_id: String,
    /// 归属用户
    pub user_id: String,
    /// 归属 agent
    pub agent_id: String,
    /// 会话标题(首轮用户问题前缀)
    pub title: String,
    /// 创建时间
    pub created_at: Option<String>,
    /// 最近活跃时间
    pub updated_at: Option<String>,
}
