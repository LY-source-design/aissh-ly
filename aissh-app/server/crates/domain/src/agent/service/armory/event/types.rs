//! 事件数据类型 + 序列号生成器

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// 事件种类 — 覆盖 rig MultiTurnStreamItem 全生命周期
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentEventKind {
    /// 单 Agent 执行开始
    StepStart,
    /// 单 Agent 执行完成
    StepComplete,
    /// 工作流开始
    WorkflowStart,
    /// 工作流完成
    WorkflowComplete,
    /// 流式输出的一个 chunk
    StreamChunk,
    /// 模型发起一次工具调用
    ToolCall,
    /// 工具执行返回结果
    ToolResult,
    /// 一次 completion call 的 token 用量
    CompletionCall,
    /// 执行出错
    Error,
    /// 一次子代理派发开始(携带任务清单)
    SubAgentStart,
    /// 一次子代理派发全部结束(携带汇总)
    SubAgentComplete,
}

/// 事件归属层级 — 决定 SSE 路由 / 历史合并 / 客户端渲染
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    /// 根 agent 自身事件(默认)
    Root,
    /// 子代理事件(经派发工具转发进根事件流)
    Sub,
}

/// Agent 执行事件
#[derive(Debug, Clone, Serialize)]
pub struct AgentEvent {
    pub kind: AgentEventKind,
    /// 触发事件的 agent 名称
    pub agent_name: String,
    pub session_id: String,
    pub user_id: String,
    /// 单调递增序列号
    pub sequence: u64,
    /// Unix 毫秒时间戳
    pub timestamp: u64,

    // ---- 通用字段 ----
    pub input: Option<String>,
    pub output: Option<String>,
    pub error: Option<String>,

    // ---- StreamChunk ----
    pub content: Option<String>,

    // ---- ToolCall / ToolResult ----
    pub tool_name: Option<String>,
    pub internal_call_id: Option<String>,
    pub tool_args: Option<String>,

    // ---- CompletionCall ----
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// 该次 provider 调用返回的 assistant message id(如 msg_...);
    /// 回放历史时用它让 rig 走结构化 assistant 分支
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,

    // ---- 子代理透出(全 optional; 缺省即旧行为) ----
    /// 归属层级; AgentEvent::new() 默认 Root, 存量构造点零改动
    pub agent_kind: AgentKind,
    /// 派发批次 id(派发工具生成); 根 agent 自身事件为 None
    pub dispatch_id: Option<String>,
    /// 父 agent 名(子代理事件; 嵌套时为直接父级)
    pub parent_agent_name: Option<String>,
    /// 批量/计划内的子任务 id; 单派发为 None
    pub task_id: Option<String>,
}

impl AgentEvent {
    pub fn new(
        kind: AgentEventKind,
        agent_name: &str,
        user_id: &str,
        session_id: &str,
        seq: u64,
    ) -> Self {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            kind,
            agent_name: agent_name.to_string(),
            session_id: session_id.to_string(),
            user_id: user_id.to_string(),
            sequence: seq,
            timestamp: ts,
            input: None,
            output: None,
            error: None,
            content: None,
            tool_name: None,
            internal_call_id: None,
            tool_args: None,
            input_tokens: None,
            output_tokens: None,
            message_id: None,
            agent_kind: AgentKind::Root,
            dispatch_id: None,
            parent_agent_name: None,
            task_id: None,
        }
    }
}

/// 全局单调序列号生成器(Factory 级共享)
#[derive(Debug, Default)]
pub struct EventSequence {
    counter: AtomicU64,
}

impl EventSequence {
    pub fn next(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::SeqCst)
    }
}
