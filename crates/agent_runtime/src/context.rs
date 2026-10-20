//! ReActContext — ReAct 责任链的动态上下文（D）
//!
//! 承载责任链各节点之间共享的可变状态：runner 引用、事件 sink、序列号、
//! 富化后消息、加载的历史记忆、本轮消息、内部 stream 等等。
//! 每个节点 do_apply 都会接收并修改这个上下文。

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use domain::agent::service::armory::event::{AgentEvent, AgentEventKind, AgentEventSink, EventSequence};
use domain::agent::service::armory::runner::{AgentEventStream, AgentRunner};
use domain::agent::service::context::{
    ContextMessage, ContextService, MemoryMessage, MileStoneEntry, MileStoneTracker,
    SessionMemoryRepository,
};
use parking_lot::Mutex;

/// 历史消息中的工具调用信息（参数 + 结果）
#[derive(Debug, Clone, Default)]
pub struct ToolInfo {
    pub tool_name: Option<String>,
    pub tool_args: Option<String>,
    pub tool_result: Option<String>,
}

/// 责任链流转的历史消息整体
///
/// AiCallNode 调 runner.run_stream() 收到的每个流式片段（AgentEvent）
/// 都会被聚合成此结构，按顺序插入 `ReActContext::current_turn_messages` 数组，
/// 供后续节点读取、里程碑检测与持久化使用。
#[derive(Debug, Clone, Default)]
pub struct HistoryMessage {
    /// 角色：assistant / tool 等，按事件类型映射
    pub role: String,
    /// 消息文本（StreamChunk.content / StepComplete.output / Error.error）
    pub message: Option<String>,
    /// 工具调用信息：ToolCall 提供 tool_name+tool_args，ToolResult 提供 tool_name+tool_result
    pub tool_info: Option<ToolInfo>,
}

impl From<&AgentEvent> for HistoryMessage {
    /// 把单个 AgentEvent 流式片段聚合为 HistoryMessage 整体。
    /// - StreamChunk → role=assistant, message=content
    /// - ToolCall    → role=assistant, tool_info={tool_name, tool_args, None}
    /// - ToolResult  → role=tool, tool_info={tool_name, None, output}
    /// - StepComplete→ role=assistant, message=output
    /// - Error       → role=assistant, message=error
    /// - 其他类型 → 空默认值（不入历史）
    fn from(ev: &AgentEvent) -> Self {
        match ev.kind {
            AgentEventKind::StreamChunk => HistoryMessage {
                role: "assistant".into(),
                message: ev.content.clone(),
                tool_info: None,
            },
            AgentEventKind::ToolCall => HistoryMessage {
                role: "assistant".into(),
                message: None,
                tool_info: Some(ToolInfo {
                    tool_name: ev.tool_name.clone(),
                    tool_args: ev.tool_args.clone(),
                    tool_result: None,
                }),
            },
            AgentEventKind::ToolResult => HistoryMessage {
                role: "tool".into(),
                message: None,
                tool_info: Some(ToolInfo {
                    tool_name: ev.tool_name.clone(),
                    tool_args: None,
                    tool_result: ev.output.clone(),
                }),
            },
            AgentEventKind::StepComplete => HistoryMessage {
                role: "assistant".into(),
                message: ev.output.clone(),
                tool_info: None,
            },
            AgentEventKind::Error => HistoryMessage {
                role: "assistant".into(),
                message: ev.error.clone(),
                tool_info: None,
            },
            _ => HistoryMessage::default(),
        }
    }
}

// ============================================================================
// 跨层边界映射：domain MemoryMessage ↔ agent_runtime HistoryMessage / ContextMessage
// 严格放在 agent_runtime 边界，避免 domain 反向依赖 agent_runtime 类型。
// ============================================================================

/// 持久化值对象 MemoryMessage → 剪裁/喂 rig 用的 ContextMessage
///
/// tool 退化为文本（与 EventAgent::ctx_to_rig_message 一致，规避 rig
/// tool_call/tool_result 配对校验失败）：
/// - 有 tool_result → content=tool_result
/// - 有 tool_args  → content="[tool_call {name}] {args}"
/// - 否则         → content=content
pub fn mem_to_ctx(m: &MemoryMessage) -> ContextMessage {
    let content = if let Some(r) = &m.tool_result {
        r.clone()
    } else if let Some(a) = &m.tool_args {
        format!(
            "[tool_call {}] {}",
            m.tool_name.as_deref().unwrap_or(""),
            a
        )
    } else {
        m.content.clone()
    };
    ContextMessage {
        role: m.role.clone(),
        content,
    }
}

/// 本轮 HistoryMessage → 持久化 MemoryMessage（tool_info 三字段平移）
pub fn hist_to_mem(h: &HistoryMessage) -> MemoryMessage {
    let (tool_name, tool_args, tool_result) = match &h.tool_info {
        Some(t) => (t.tool_name.clone(), t.tool_args.clone(), t.tool_result.clone()),
        None => (None, None, None),
    };
    MemoryMessage {
        role: h.role.clone(),
        content: h.message.clone().unwrap_or_default(),
        tool_name,
        tool_args,
        tool_result,
    }
}

/// 本轮 HistoryMessage → 里程碑检测输入 MileStoneEntry
///
/// 规则对齐 ai_call_node::entry_from_event：assistant.tool_info→tool_name+tool_args；
/// tool.tool_info→tool_name+tool_result；其余保留 message。
pub fn hist_to_entry(h: &HistoryMessage) -> MileStoneEntry {
    let mut e = MileStoneEntry {
        role: h.role.clone(),
        message: h.message.clone(),
        ..Default::default()
    };
    if let Some(t) = &h.tool_info {
        e.tool_name = t.tool_name.clone();
        e.tool_args = t.tool_args.clone();
        e.tool_result = t.tool_result.clone();
    }
    e
}

/// ReAct 责任链动态上下文
///
/// 字段说明：
/// - `runner`：从 AgentRegistry 找到的目标 agent 执行器
/// - `event_sink` / `event_sequence`：domain 既有事件管道与序号生成器
/// - `context_service`：domain 业务层上下文处理服务（AiCallNode 调 build_prompt_context 富化、trim_history 剪裁）
/// - `milestone_tracker`：里程碑跟踪器（AiCallNode 每轮 detect 写入，MileStoneProvider 读取注入 prompt）
/// - `memory_repo`：长期记忆 + 里程碑快照仓储（RootNode 加载、AiCallNode 持久化、MileStoneProvider 兜底加载共用）
/// - `history_memory`：RootNode 从仓储加载的结构化历史记忆（最近 30 条，ContextMessage 形态），
///   AiCallNode 只读用于 trim_history 剪裁后喂 rig（run_stream_with_history）
/// - `current_turn_messages`：本轮消息数组（RootNode 写入用户原信息富化前；
///   AiCallNode 写入流式片段聚合的 ai 回复含工具调用），供里程碑检测与持久化追加使用
/// - `enriched_message`：经 AiCallNode 富化后的最终消息
/// - `inner_stream`：AiCallNode 调 runner.run_stream() 拿到的事件流，UserFeedbackNode 取出做后处理
/// - `data_objects`：节点间任意 KV 透传扩展槽
pub struct ReActContext {
    pub runner: Arc<dyn AgentRunner + Send + Sync>,
    pub event_sink: Arc<dyn AgentEventSink>,
    pub event_sequence: Arc<EventSequence>,

    /// domain 业务层上下文处理服务（AiCallNode 调 build_prompt_context 富化、trim_history 剪裁）
    pub context_service: Arc<ContextService>,
    /// 里程碑跟踪器（AiCallNode 每轮 detect 写入，MileStoneProvider 读取注入 prompt）
    pub milestone_tracker: Arc<MileStoneTracker>,
    /// 长期记忆 + 里程碑快照仓储（RootNode 加载 / AiCallNode 持久化 / Provider 兜底共用）
    pub memory_repo: Arc<dyn SessionMemoryRepository>,

    /// 历史记忆：RootNode 加载的结构化历史（最近 30 条，ContextMessage 形态），AiCallNode 只读剪裁喂 rig
    pub history_memory: Vec<ContextMessage>,
    /// 富化后的最终消息（AiCallNode 写入，UserFeedbackNode 可读）
    pub enriched_message: Option<String>,
    /// 剪裁后的历史消息（AiCallNode 写入，留白扩展）
    pub pruned_history: Vec<String>,
    /// AiCallNode 从 runner.run_stream() 拿到的原始事件流
    pub inner_stream: Option<AgentEventStream>,
    /// 本轮消息数组（RootNode 初始化为含用户原信息，AiCallNode 持续追加 ai 回复片段）
    pub current_turn_messages: Arc<Mutex<Vec<HistoryMessage>>>,
    /// 节点间扩展槽（弱类型）
    pub data_objects: HashMap<String, Arc<dyn Any + Send + Sync>>,
}

impl ReActContext {
    pub fn new(
        runner: Arc<dyn AgentRunner + Send + Sync>,
        event_sink: Arc<dyn AgentEventSink>,
        event_sequence: Arc<EventSequence>,
        context_service: Arc<ContextService>,
        milestone_tracker: Arc<MileStoneTracker>,
        memory_repo: Arc<dyn SessionMemoryRepository>,
    ) -> Self {
        Self {
            runner,
            event_sink,
            event_sequence,
            context_service,
            milestone_tracker,
            memory_repo,
            history_memory: Vec::new(),
            enriched_message: None,
            pruned_history: Vec::new(),
            inner_stream: None,
            current_turn_messages: Arc::new(Mutex::new(Vec::new())),
            data_objects: HashMap::new(),
        }
    }

    pub fn with_runner(mut self, runner: Arc<dyn AgentRunner + Send + Sync>) -> Self {
        self.runner = runner;
        self
    }

    pub fn with_event_sink(mut self, sink: Arc<dyn AgentEventSink>) -> Self {
        self.event_sink = sink;
        self
    }
}
