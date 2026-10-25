//! ReActContext — ReAct 责任链的动态上下文（D）
//!
//! 承载责任链各节点之间共享的可变状态：runner 引用、事件 sink、序列号、
//! 富化后消息、加载的历史记忆、本轮消息、内部 stream 等等。
//! 每个节点 do_apply 都会接收并修改这个上下文。

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use domain::agent::service::armory::event::{
    AgentEvent, AgentEventKind, AgentEventSink, AgentKind, EventSequence,
};
use domain::agent::service::armory::runner::{AgentEventStream, AgentRunner};
use domain::agent::service::context::{
    ContextMessage, ContextService, MemoryMessage, MileStoneEntry, MileStoneTracker,
    SessionMemoryRepository,
};
use parking_lot::Mutex;

/// 历史消息中的工具调用信息（参数 + 结果）
#[derive(Debug, Clone)]
pub struct ToolInfo {
    pub tool_name: Option<String>,
    pub tool_args: Option<String>,
    pub tool_result: Option<String>,
}

/// 责任链流转的历史消息整体
///
/// 由 `merge_event_into_turn` 把 AgentEvent 按语义合并进本轮消息数组：
/// 同一条回复只落 1 行 assistant 文本（StreamChunk 累加）、工具调用/结果各 1 行、
/// 生命周期事件（StepStart/StepComplete/CompletionCall/Workflow*）不入历史。
/// 数组供后续节点读取、里程碑检测与持久化使用。
#[derive(Debug, Clone)]
pub struct HistoryMessage {
    /// 角色：user / assistant / tool
    pub role: String,
    /// 消息文本（assistant 文本回复 / Error.error）
    pub message: Option<String>,
    /// 工具调用信息：ToolCall 提供 tool_name+tool_args，ToolResult 提供 tool_name+tool_result
    pub tool_info: Option<ToolInfo>,
}

/// 思考片段前缀（由 agent_decorator::convert_stream_item 固定包装生成）
const REASONING_PREFIXES: [&str; 2] = ["[reasoning]", "[reasoning-delta]"];

/// 把一个 AgentEvent 按语义合并进本轮消息数组（聚合语义）。
///
/// - `StreamChunk` → 正文文本追加到末尾 assistant 纯文本行；无则新建
///                   （一轮回答只落 1 行；带 reasoning 前缀的思考片段直接丢弃）
/// - `ToolCall`    → 新建 assistant 行（tool_name + tool_args）
/// - `ToolResult`  → 新建 tool 行（tool_name + tool_result）
/// - `Error`       → 新建 assistant 行（error 文本）
/// - 其余（StepStart / StepComplete / CompletionCall / Workflow*）→ 不产生历史行
///   （StepComplete.output 恒等于本轮 StreamChunk 文本拼接，落库即重复）
///
/// 子代理透出事件（`agent_kind = Sub`，D5）不并入根 agent 本轮历史：
/// 根历史中子代理的贡献由派发工具的 ToolResult（聚合报告）代表，与现状语义一致。
/// `SubAgentStart/SubAgentComplete`（agent_kind=Root）落入 `_ => {}`，本就不产历史行。
///
/// ToolResult 的结果文本在 `ev.content` 上（由 agent_decorator 写入），
/// 兼容 `ev.output` 字段以备未来扩展。
pub fn merge_event_into_turn(turn: &mut Vec<HistoryMessage>, ev: &AgentEvent) {
    // 子代理事件不并入根 agent 本轮历史(D5)
    if ev.agent_kind == AgentKind::Sub {
        return;
    }
    match ev.kind {
        AgentEventKind::StreamChunk => {
            let Some(text) = ev.content.as_deref().filter(|s| !s.is_empty()) else {
                return;
            };
            if REASONING_PREFIXES.iter().any(|p| text.starts_with(p)) {
                return; // 思考片段不入历史
            }
            let extend_last = matches!(
                turn.last(),
                Some(last) if last.role == "assistant" && last.tool_info.is_none()
            );
            if extend_last {
                if let Some(last) = turn.last_mut() {
                    last.message.get_or_insert_with(String::new).push_str(text);
                }
            } else {
                turn.push(HistoryMessage {
                    role: "assistant".into(),
                    message: Some(text.to_string()),
                    tool_info: None,
                });
            }
        }
        AgentEventKind::ToolCall => turn.push(HistoryMessage {
            role: "assistant".into(),
            message: None,
            tool_info: Some(ToolInfo {
                tool_name: ev.tool_name.clone(),
                tool_args: ev.tool_args.clone(),
                tool_result: None,
            }),
        }),
        AgentEventKind::ToolResult => turn.push(HistoryMessage {
            role: "tool".into(),
            message: None,
            tool_info: Some(ToolInfo {
                tool_name: ev.tool_name.clone(),
                tool_args: None,
                tool_result: ev.output.clone().or_else(|| ev.content.clone()),
            }),
        }),
        AgentEventKind::Error => {
            if let Some(e) = ev.error.as_deref().filter(|s| !s.is_empty()) {
                turn.push(HistoryMessage {
                    role: "assistant".into(),
                    message: Some(e.to_string()),
                    tool_info: None,
                });
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::agent::service::armory::event::types::{AgentEvent, AgentEventKind};

    fn ev(kind: AgentEventKind, content: Option<&str>) -> AgentEvent {
        let mut e = AgentEvent::new(kind, "test", "u", "s", 0);
        e.content = content.map(String::from);
        e
    }

    /// 子代理透出事件(经派发工具 enrich: agent_kind=Sub + dispatch_id)
    fn sub_ev(kind: AgentEventKind, content: Option<&str>) -> AgentEvent {
        let mut e = ev(kind, content);
        e.agent_kind = AgentKind::Sub;
        e.dispatch_id = Some("d1".into());
        e
    }

    /// D5: 子代理透出事件(全部可合并 kind)不并入根历史
    #[test]
    fn merge_skips_sub_agent_events() {
        let mut turn = Vec::new();
        for e in [
            sub_ev(AgentEventKind::StepStart, None),
            sub_ev(AgentEventKind::StreamChunk, Some("子代理正文")),
            {
                let mut e = sub_ev(AgentEventKind::ToolCall, None);
                e.tool_name = Some("executeCommand".into());
                e.tool_args = Some("{}".into());
                e
            },
            {
                let mut e = sub_ev(AgentEventKind::ToolResult, None);
                e.tool_name = Some("executeCommand".into());
                e.content = Some("子代理工具结果".into());
                e
            },
            sub_ev(AgentEventKind::Error, Some("子代理报错")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }
        assert!(turn.is_empty(), "子代理事件不应产生任何历史行");
    }

    /// D5: 根/子事件交错时只有根事件入历史
    #[test]
    fn merge_mixed_root_and_sub() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::StreamChunk, Some("派发前")),
            sub_ev(AgentEventKind::StreamChunk, Some("子代理噪声")),
            {
                let mut e = sub_ev(AgentEventKind::ToolResult, None);
                e.tool_name = Some("inner".into());
                e.content = Some("子结果".into());
                e
            },
            ev(AgentEventKind::StreamChunk, Some("派发后")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }
        assert_eq!(turn.len(), 1);
        assert_eq!(turn[0].message.as_deref(), Some("派发前派发后"));
    }

    /// 一轮正常对话：StepStart→3×StreamChunk→ToolCall→ToolResult→CompletionCall→StepComplete
    /// 期望：1 条 assistant 正文（3 段合一）+ 1 条 assistant(toolcall) + 1 条 tool(result 非空)
    #[test]
    fn merge_normal_turn() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::StepStart, None),
            ev(AgentEventKind::StreamChunk, Some("Hello")),
            ev(AgentEventKind::StreamChunk, Some(", ")),
            ev(AgentEventKind::StreamChunk, Some("world!")),
            ev(AgentEventKind::CompletionCall, None),
            ev(AgentEventKind::StepComplete, Some("full output")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }

        assert_eq!(turn.len(), 1, "StepStart/CompletionCall/StepComplete 不入历史");
        assert_eq!(turn[0].role, "assistant");
        assert_eq!(turn[0].message.as_deref(), Some("Hello, world!"));
        assert!(turn[0].tool_info.is_none());
    }

    /// 带工具调用的完整轮
    #[test]
    fn merge_with_tool_call() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::StreamChunk, Some("我来查一下")),
            {
                let mut e = ev(AgentEventKind::ToolCall, None);
                e.tool_name = Some("executeCommand".into());
                e.tool_args = Some(r#"{"cmd":"ls"}"#.into());
                e
            },
            {
                let mut e = ev(AgentEventKind::ToolResult, None);
                e.tool_name = Some("executeCommand".into());
                e.content = Some("file1\nfile2".into());
                e
            },
            ev(AgentEventKind::StreamChunk, Some("结果如上")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }

        // 4 条：assistant 正文 + assistant(toolcall) + tool(result) + assistant(后续正文)
        assert_eq!(turn.len(), 4, "StreamChunk 后于 tool 应新建 assistant 行");
        assert_eq!(turn[0].role, "assistant");
        assert_eq!(turn[0].message.as_deref(), Some("我来查一下"));
        assert_eq!(turn[1].role, "assistant");
        let tc = turn[1].tool_info.as_ref().unwrap();
        assert_eq!(tc.tool_name.as_deref(), Some("executeCommand"));
        assert_eq!(tc.tool_args.as_deref(), Some(r#"{"cmd":"ls"}"#));
        assert!(tc.tool_result.is_none());
        assert_eq!(turn[2].role, "tool");
        let tr = turn[2].tool_info.as_ref().unwrap();
        assert_eq!(tr.tool_name.as_deref(), Some("executeCommand"));
        // ToolResult 字段错配修复：content 上的文本应能进入 tool_result
        assert_eq!(tr.tool_result.as_deref(), Some("file1\nfile2"));
        assert_eq!(turn[2].message, None);
        assert_eq!(turn[3].role, "assistant");
        assert_eq!(turn[3].message.as_deref(), Some("结果如上"));
    }

    /// reasoning 片段不入历史
    #[test]
    fn merge_drops_reasoning() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::StreamChunk, Some("[reasoning]思考中")),
            ev(AgentEventKind::StreamChunk, Some("[reasoning-delta]继续")),
            ev(AgentEventKind::StreamChunk, Some("答案")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }
        assert_eq!(turn.len(), 1);
        assert_eq!(turn[0].message.as_deref(), Some("答案"));
    }

    /// 无 StreamChunk 的轮不产生任何行
    #[test]
    fn merge_empty_turn() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::StepStart, None),
            ev(AgentEventKind::CompletionCall, None),
            ev(AgentEventKind::StepComplete, Some("")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }
        assert!(turn.is_empty(), "无正文无工具的轮不应产生历史行");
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
