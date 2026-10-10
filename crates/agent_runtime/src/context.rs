//! ReActContext — ReAct 责任链的动态上下文（D）
//!
//! 承载责任链各节点之间共享的可变状态：runner 引用、事件 sink、序列号、
//! 富化后消息、剪裁后历史、内部 stream 等等。
//! 每个节点 do_apply 都会接收并修改这个上下文。

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use domain::agent::service::armory::event::{AgentEvent, AgentEventKind, AgentEventSink, EventSequence};
use domain::agent::service::armory::runner::{AgentEventStream, AgentRunner};
use domain::agent::service::context::{ContextService, MileStoneTracker};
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
/// 都会被聚合成此结构，按顺序插入 `ReActContext::history_message` 数组，
/// 供后续节点读取使用。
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

/// ReAct 责任链动态上下文
///
/// 字段说明：
/// - `runner`：从 AgentRegistry 找到的目标 agent 执行器
/// - `event_sink` / `event_sequence`：domain 既有事件管道与序号生成器，
///   责任链节点可复用（domain 不再重复造）
/// - `enriched_message`：经 AiCallNode 富化后的最终消息（留白，暂未实现）
/// - `pruned_history`：经 AiCallNode 剪裁后的历史消息列表（留白，暂未实现）
/// - `inner_stream`：AiCallNode 调 runner.run_stream() 拿到的事件流，
///   UserFeedbackNode 取出做后处理后返回给上层
/// - `history_message`：RootNode 初始化为空数组，AiCallNode 每收到一个
///   AgentEvent 流式片段就聚合成 HistoryMessage 追加到此数组，供后续节点使用
/// - `data_objects`：节点间任意 KV 透传扩展槽（按需使用）
pub struct ReActContext {
    pub runner: Arc<dyn AgentRunner + Send + Sync>,
    pub event_sink: Arc<dyn AgentEventSink>,
    pub event_sequence: Arc<EventSequence>,

    /// domain 业务层上下文处理服务（AiCallNode 调 build_prompt_context 完成消息富化）
    pub context_service: Arc<ContextService>,
    /// 里程碑跟踪器（AiCallNode 每轮 detect 写入，MileStoneProvider 读取注入 prompt）
    pub milestone_tracker: Arc<MileStoneTracker>,

    /// 富化后的最终消息（AiCallNode 写入，UserFeedbackNode 可读）
    pub enriched_message: Option<String>,
    /// 剪裁后的历史消息（AiCallNode 写入）
    pub pruned_history: Vec<String>,
    /// AiCallNode 从 runner.run_stream() 拿到的原始事件流
    pub inner_stream: Option<AgentEventStream>,
    /// 流式历史消息数组（RootNode 初始化为空，AiCallNode 持续追加）
    pub history_message: Arc<Mutex<Vec<HistoryMessage>>>,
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
    ) -> Self {
        Self {
            runner,
            event_sink,
            event_sequence,
            context_service,
            milestone_tracker,
            enriched_message: None,
            pruned_history: Vec::new(),
            inner_stream: None,
            history_message: Arc::new(Mutex::new(Vec::new())),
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
