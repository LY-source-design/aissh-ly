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
    ContextMessage, ContextService, MileStoneEntry, MileStoneTracker, SessionMemoryMessage,
    SessionMemoryRepository,
};
use domain::agent::service::intent::{IntentResult, IntentService};
use domain::agent::service::memory::longmemory::LongMemoryService;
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
    /// provider 返回的 assistant message id（CompletionCall 回填；非 assistant 行恒为 None）
    pub message_id: Option<String>,
}

/// 思考态起始标记（由 agent_decorator::convert_stream_item 固定包装生成，
/// 与前端 routeTokenContent 的标记协议一致）
const REASONING_DELTA_MARK: &str = "[reasoning-delta]";
/// 思考摘要标记（长变体，扫描时优先于裸 `[reasoning]` 前缀匹配）
const REASONING_SUMMARY_MARK: &str = "[reasoning]Summary(\"";
/// 裸思考标记（旧包装格式，标记后至文本结束均为思考内容）
const REASONING_MARK: &str = "[reasoning]";

/// 思考段在文本中的命中位置与种类
enum ReasoningMark {
    /// `[reasoning]Summary("...")`：携带摘要并切回可见态（含标记整体长度）
    Summary(usize),
    /// `[reasoning-delta]` / 裸 `[reasoning]`：标记后切思考态（含标记整体长度）
    Reasoning(usize),
}

/// 查找文本中最早的思考标记（同位置时 Summary 长变体优先）
fn earliest_reasoning_mark(text: &str) -> Option<(usize, ReasoningMark)> {
    let delta = text.find(REASONING_DELTA_MARK).map(|i| (i, ReasoningMark::Reasoning(i + REASONING_DELTA_MARK.len())));
    let summary = text.find(REASONING_SUMMARY_MARK).map(|i| (i, ReasoningMark::Summary(i + REASONING_SUMMARY_MARK.len())));
    let bare = text.find(REASONING_MARK).map(|i| (i, ReasoningMark::Reasoning(i + REASONING_MARK.len())));
    [delta, summary, bare]
        .into_iter()
        .flatten()
        .min_by_key(|(i, _)| *i)
}

/// 剥离文本中的思考段，仅保留可见输出（模型口径清洗）。
///
/// 与前端 `routeTokenContent` 状态机同语义：
/// - 可见态遇 `[reasoning-delta]` / 裸 `[reasoning]` → 标记及其后内容均为思考，丢弃至文本结束；
/// - 可见态遇 `[reasoning]Summary("...")` → 摘要标记整体丢弃，其后恢复可见态；
/// - 思考态中仅 `[reasoning]Summary("...")` 能切回可见态，其余内容全部丢弃。
///
/// 用于：
/// 1. `strip_history_reasoning`：AiCallNode 喂模型前清洗（trim_history 剪裁之前），
///    剥离 assistant 正文行的思考段，保证模型上下文不含思考标记；
/// 2. `hist_to_entry`：里程碑检测前对 assistant 文本行剥离
///    （防思考内容误触发错误关键词、污染证据）。
pub fn strip_reasoning_segments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let mut in_reasoning = false;
    loop {
        if in_reasoning {
            // 思考态：仅 Summary 标记能切回可见态；未闭合 / 无标记则思考持续到文本结束
            let Some(idx) = rest.find(REASONING_SUMMARY_MARK) else {
                return out;
            };
            let after = &rest[idx + REASONING_SUMMARY_MARK.len()..];
            match after.find("\")") {
                Some(close) => {
                    rest = &after[close + 2..];
                    in_reasoning = false;
                }
                None => return out,
            }
        } else {
            // 可见态：找最早的思考起始标记
            let Some((idx, mark)) = earliest_reasoning_mark(rest) else {
                out.push_str(rest);
                return out;
            };
            out.push_str(&rest[..idx]);
            match mark {
                // Summary 长变体只剥离标记本体，保持可见态继续扫描
                ReasoningMark::Summary(end) => {
                    let after = &rest[end..];
                    match after.find("\")") {
                        Some(close) => rest = &after[close + 2..],
                        None => return out,
                    }
                }
                // delta / 裸 [reasoning]：切思考态，标记后内容整体丢弃
                ReasoningMark::Reasoning(start) => {
                    rest = &rest[start..];
                    in_reasoning = true;
                }
            }
        }
    }
}

/// 展示用 trace 行角色（子代理透出事件的历史回放载体）
///
/// 该 role 的行只服务于客户端历史渲染，不进入模型上下文：
/// - `load_recent_messages`（模型历史）按 `role <> 'trace'` 过滤；
/// - 里程碑检测跳过该行；
/// - 行内容为单条 `AgentEvent` 的 JSON（与 SSE `sink` 负载同构，前端可直接复用消费逻辑）。
pub const TRACE_ROLE: &str = "trace";

/// 需要落 trace 行的子代理事件种类（流式文本不落，保持降噪）。
///
/// `CompletionCall` 也落 trace：前端历史回放据此累加 token 用量行，
/// 与实时流 completion_call sink 的渲染保持一致。
fn is_trace_kind(kind: AgentEventKind) -> bool {
    matches!(
        kind,
        AgentEventKind::StepStart
            | AgentEventKind::ToolCall
            | AgentEventKind::ToolResult
            | AgentEventKind::StepComplete
            | AgentEventKind::CompletionCall
            | AgentEventKind::Error
    )
}

/// 追加一条展示 trace 行（序列化失败则静默跳过）
fn push_trace(turn: &mut Vec<HistoryMessage>, ev: &AgentEvent) {
    if let Ok(json) = serde_json::to_string(ev) {
        turn.push(HistoryMessage {
            role: TRACE_ROLE.into(),
            message: Some(json),
            tool_info: None,
            message_id: None,
        });
    }
}

/// 把一个 AgentEvent 按语义合并进本轮消息数组（聚合语义）。
///
/// - `StreamChunk` → 正文文本追加到末尾 assistant 纯文本行；无则新建
///                   （一轮回答只落 1 行；思考段以标记形式原样保留在正文行内落库，
///                   供前端历史回放渲染「思考过程」卡；喂模型前的清洗见
///                   `strip_history_reasoning`）
/// - `ToolCall`    → 新建 assistant 行（tool_name + tool_args）
/// - `ToolResult`  → 新建 tool 行（tool_name + tool_result）
/// - `Error`       → 落展示 trace 行（前端回放为红色错误条，与实时流 sink 一致）
/// - `CompletionCall` → 落展示 trace 行（前端回放累加 token 用量行），
///                  并把 provider 返回的 message_id 回填到本调用最后一条
///                  assistant 文本行（供回放时走结构化 assistant）
/// - 其余（StepStart / StepComplete / Workflow*）→ 不产生历史行
///   （StepComplete.output 恒等于本轮 StreamChunk 文本拼接，落库即重复）
///
/// 子代理透出事件（`agent_kind = Sub`，D5）不并入根 agent 模型历史：
/// 根历史中模型可见的子代理贡献仍由派发工具的 ToolResult（聚合报告）代表。
/// 但为了客户端历史回放能还原子代理工具调用，`is_trace_kind` 内的子事件
/// 与根级 `SubAgentStart/SubAgentComplete` 会落成 `role = trace` 的展示行
/// （不进模型上下文，见 [`TRACE_ROLE`]）。
///
/// ToolResult 的结果文本在 `ev.content` 上（由 agent_decorator 写入），
/// 兼容 `ev.output` 字段以备未来扩展。
pub fn merge_event_into_turn(turn: &mut Vec<HistoryMessage>, ev: &AgentEvent) {
    // 子代理事件不并入根 agent 模型历史(D5)，仅落展示 trace 行
    if ev.agent_kind == AgentKind::Sub {
        if is_trace_kind(ev.kind) {
            push_trace(turn, ev);
        }
        return;
    }
    // 派发生命周期事件（根级，agent_name = 派发工具名）→ 展示 trace 行
    if matches!(
        ev.kind,
        AgentEventKind::SubAgentStart | AgentEventKind::SubAgentComplete
    ) {
        push_trace(turn, ev);
        return;
    }
    match ev.kind {
        AgentEventKind::StreamChunk => {
            let Some(text) = ev.content.as_deref().filter(|s| !s.is_empty()) else {
                return;
            };
            // 思考标记原样保留（[reasoning-delta] / [reasoning] /
            // [reasoning]Summary 由 agent_decorator 包装产生）：落库行携带标记，
            // 供前端历史回放渲染「思考过程」卡；模型口径清洗见 strip_history_reasoning
            // 只看最后一条非 trace 行：trace 行是展示用的旁路数据，
            // 不应打断根正文的聚合（否则子代理事件会把一段回复拆成多行）
            let extend_idx = turn
                .iter()
                .rposition(|m| m.role != TRACE_ROLE)
                .filter(|&i| turn[i].role == "assistant" && turn[i].tool_info.is_none());
            if let Some(i) = extend_idx {
                turn[i]
                    .message
                    .get_or_insert_with(String::new)
                    .push_str(text);
            } else {
                turn.push(HistoryMessage {
                    role: "assistant".into(),
                    message: Some(text.to_string()),
                    tool_info: None,
                    message_id: None,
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
            message_id: None,
        }),
        AgentEventKind::ToolResult => turn.push(HistoryMessage {
            role: "tool".into(),
            message: None,
            tool_info: Some(ToolInfo {
                tool_name: ev.tool_name.clone(),
                tool_args: None,
                tool_result: ev.output.clone().or_else(|| ev.content.clone()),
            }),
            message_id: None,
        }),
        AgentEventKind::Error => {
            // 根级错误只落展示 trace 行（前端回放为红色错误条，与实时流 sink 一致）；
            // 不再建 assistant 文本行——错误文本作正文会与错误条重复渲染，
            // 且模型上下文中价值有限（工具自身错误已由 ToolResult 承载）
            push_trace(turn, ev);
        }
        AgentEventKind::CompletionCall => {
            // 落展示 trace 行：前端历史回放据此累加 token 用量行（与实时流一致）
            push_trace(turn, ev);
            // 该次 provider 调用的 id 落到"本次调用产生的最后一条 assistant 文本行"上;
            // 只打一次,不覆盖已有 id。同一次调用内 StreamChunk 先落文本行,
            // CompletionCall 在其后到达,故"最后一条无 id 的 assistant 文本行"即当前调用的那一行。
            if let Some(id) = ev.message_id.as_deref().filter(|s| !s.is_empty()) {
                if let Some(last) = turn.iter_mut().rev().find(|m| {
                    m.role == "assistant" && m.tool_info.is_none() && m.message_id.is_none()
                }) {
                    last.message_id = Some(id.to_string());
                }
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

    /// D5: 子代理事件不并入模型历史行；仅显示类事件落 trace 展示行
    #[test]
    fn merge_sub_agent_events_become_trace_rows() {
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
            {
                let mut e = sub_ev(AgentEventKind::CompletionCall, None);
                e.input_tokens = Some(1);
                e
            },
            sub_ev(AgentEventKind::Error, Some("子代理报错")),
            sub_ev(AgentEventKind::StepComplete, Some("子代理产出")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }
        // StepStart / ToolCall / ToolResult / Error / StepComplete / CompletionCall
        // = 6 条 trace 行（CompletionCall 供前端回放累加 token 用量行）
        assert_eq!(turn.len(), 6, "显示类子代理事件各落一条 trace 行");
        assert!(turn.iter().all(|h| h.role == TRACE_ROLE));
        assert!(
            turn.iter().all(|h| h.tool_info.is_none()),
            "trace 行不承载模型工具三元组"
        );
    }

    /// 根派发生命周期事件（SubAgentStart/Complete）落 trace 展示行
    #[test]
    fn merge_dispatch_lifecycle_become_trace_rows() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::SubAgentStart, Some("[{\"id\":null}]")),
            ev(AgentEventKind::SubAgentComplete, Some("汇总")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }
        assert_eq!(turn.len(), 2);
        assert!(turn.iter().all(|h| h.role == TRACE_ROLE));
    }

    /// 根/子事件交错时：根正文聚合不被 trace 行打断，子事件单独成行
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
        assert_eq!(turn.len(), 2);
        assert_eq!(turn[0].role, "assistant");
        assert_eq!(turn[0].message.as_deref(), Some("派发前派发后"));
        assert_eq!(turn[1].role, TRACE_ROLE);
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

        assert_eq!(turn.len(), 2, "StepStart/StepComplete 不入历史，CompletionCall 落 trace");
        assert_eq!(turn[0].role, "assistant");
        assert_eq!(turn[0].message.as_deref(), Some("Hello, world!"));
        assert!(turn[0].tool_info.is_none());
        assert_eq!(turn[1].role, TRACE_ROLE, "CompletionCall 落展示 trace 行");
    }

    /// CompletionCall 携带的 provider id 应回填到本次调用的 assistant 文本行
    #[test]
    fn merge_completion_call_attaches_message_id() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::StreamChunk, Some("第一段")),
            ev(AgentEventKind::StreamChunk, Some("第二段")),
            {
                let mut e = ev(AgentEventKind::CompletionCall, None);
                e.message_id = Some("msg_abc".into());
                e
            },
        ] {
            merge_event_into_turn(&mut turn, &e);
        }

        assert_eq!(turn.len(), 2);
        assert_eq!(turn[0].message.as_deref(), Some("第一段第二段"));
        assert_eq!(turn[0].message_id.as_deref(), Some("msg_abc"));
        assert_eq!(turn[1].role, TRACE_ROLE, "CompletionCall 同时落展示 trace 行");
    }

    /// 只有工具调用、没有文本的调用:CompletionCall 无行可落,不 panic 也不新建行
    #[test]
    fn merge_completion_call_without_text_is_noop() {
        let mut turn = Vec::new();
        for e in [
            {
                let mut e = ev(AgentEventKind::ToolCall, None);
                e.tool_name = Some("executeCommand".into());
                e.tool_args = Some("{}".into());
                e
            },
            {
                let mut e = ev(AgentEventKind::CompletionCall, None);
                e.message_id = Some("msg_tool_only".into());
                e
            },
        ] {
            merge_event_into_turn(&mut turn, &e);
        }

        assert_eq!(turn.len(), 2);
        assert!(turn[0].message_id.is_none(), "工具调用行不应拿到 id");
        assert_eq!(turn[1].role, TRACE_ROLE, "CompletionCall 仍落展示 trace 行");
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

    /// reasoning 标记原样保留在正文行内（供前端历史回放渲染「思考过程」卡）
    #[test]
    fn merge_keeps_reasoning_markers_for_display() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::StreamChunk, Some("[reasoning]思考中")),
            ev(AgentEventKind::StreamChunk, Some("[reasoning-delta]继续")),
            ev(AgentEventKind::StreamChunk, Some("答案")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }
        assert_eq!(turn.len(), 1);
        assert_eq!(
            turn[0].message.as_deref(),
            Some("[reasoning]思考中[reasoning-delta]继续答案")
        );
    }

    /// 混合 chunk（可见文本 + 思考段）原样保留（标记由前端解析 / 喂模型前清洗）
    #[test]
    fn merge_keeps_reasoning_in_mixed_chunk() {
        let mut turn = Vec::new();
        for e in [
            ev(AgentEventKind::StreamChunk, Some("可见文本[reasoning-delta]思考内容")),
            ev(AgentEventKind::StreamChunk, Some("[reasoning]旧格式思考")),
            ev(AgentEventKind::StreamChunk, Some("a[reasoning]Summary(\"摘要\")b")),
        ] {
            merge_event_into_turn(&mut turn, &e);
        }
        assert_eq!(turn.len(), 1);
        assert_eq!(
            turn[0].message.as_deref(),
            Some("可见文本[reasoning-delta]思考内容[reasoning]旧格式思考a[reasoning]Summary(\"摘要\")b")
        );
    }

    /// strip_reasoning_segments：与前端 routeTokenContent 同语义的状态机
    #[test]
    fn strip_reasoning_segments_matches_frontend_semantics() {
        // 纯可见 / 纯思考
        assert_eq!(strip_reasoning_segments("你好"), "你好");
        assert_eq!(strip_reasoning_segments("[reasoning-delta]思考"), "");
        assert_eq!(strip_reasoning_segments("[reasoning]思考"), "");
        // 可见前缀保留，思考段丢弃
        assert_eq!(strip_reasoning_segments("前[reasoning-delta]后"), "前");
        // Summary 标记只剥离本体，前后可见文本保留
        assert_eq!(
            strip_reasoning_segments("a[reasoning]Summary(\"摘要\")b"),
            "ab"
        );
        // 思考态中的 Summary 切回可见态，其后文本保留
        assert_eq!(
            strip_reasoning_segments("[reasoning-delta]思考[reasoning]Summary(\"摘要\")答案"),
            "答案"
        );
        // 未闭合 Summary 按思考态处理到文本结束
        assert_eq!(strip_reasoning_segments("a[reasoning]Summary(\"未闭合"), "a");
    }

    /// mem_to_ctx：正文原样透传（思考标记剥离已移至 strip_history_reasoning）
    #[test]
    fn mem_to_ctx_passes_content_through() {
        let m = SessionMemoryMessage {
            role: "assistant".into(),
            content: "正文[reasoning-delta]思考尾巴".into(),
            tool_name: None,
            tool_args: None,
            tool_result: None,
            message_id: None,
            created_at: None,
        };
        assert_eq!(mem_to_ctx(&m).content, "正文[reasoning-delta]思考尾巴");
        // 工具结果分支不受影响
        let m2 = SessionMemoryMessage {
            role: "tool".into(),
            content: String::new(),
            tool_name: Some("t".into()),
            tool_args: None,
            tool_result: Some("结果[reasoning-delta]".into()),
            message_id: None,
            created_at: None,
        };
        assert_eq!(mem_to_ctx(&m2).content, "结果[reasoning-delta]");
    }

    /// strip_history_reasoning：只清洗 assistant 文本行，纯思考行整行丢弃
    #[test]
    fn strip_history_reasoning_strips_assistant_and_drops_empty() {
        let history = vec![
            SessionMemoryMessage {
                role: "user".into(),
                content: "[reasoning-delta]用户原文".into(),
                tool_name: None,
                tool_args: None,
                tool_result: None,
                message_id: None,
                created_at: None,
            },
            SessionMemoryMessage {
                role: "assistant".into(),
                content: "答案[reasoning-delta]思考尾巴".into(),
                tool_name: None,
                tool_args: None,
                tool_result: None,
                message_id: None,
                created_at: None,
            },
            SessionMemoryMessage {
                role: "assistant".into(),
                content: "[reasoning]纯思考".into(),
                tool_name: None,
                tool_args: None,
                tool_result: None,
                message_id: None,
                created_at: None,
            },
            SessionMemoryMessage {
                role: "assistant".into(),
                content: String::new(),
                tool_name: Some("t".into()),
                tool_args: Some("{\"x\":\"[reasoning-delta]\"}".into()),
                tool_result: None,
                message_id: None,
                created_at: None,
            },
            SessionMemoryMessage {
                role: "tool".into(),
                content: String::new(),
                tool_name: Some("t".into()),
                tool_args: None,
                tool_result: Some("结果[reasoning-delta]".into()),
                message_id: None,
                created_at: None,
            },
        ];
        let out = strip_history_reasoning(&history);
        assert_eq!(out.len(), 4, "纯思考 assistant 行被丢弃");
        assert_eq!(out[0].role, "user");
        assert_eq!(out[0].content, "[reasoning-delta]用户原文", "user 行不剥");
        assert_eq!(out[1].role, "assistant");
        assert_eq!(out[1].content, "答案", "assistant 混合行剥离思考段");
        assert_eq!(
            out[2].tool_args.as_deref(),
            Some("{\"x\":\"[reasoning-delta]\"}"),
            "tool_call 行原样保留"
        );
        assert_eq!(
            out[3].tool_result.as_deref(),
            Some("结果[reasoning-delta]"),
            "tool 行原样保留"
        );
    }

    /// hist_to_entry：assistant 文本行剥离思考标记（防误触发 ToolError 里程碑），user 行原样
    #[test]
    fn hist_to_entry_strips_reasoning_for_assistant() {
        let h = HistoryMessage {
            role: "assistant".into(),
            message: Some("可见[reasoning-delta]思考".into()),
            tool_info: None,
            message_id: None,
        };
        assert_eq!(hist_to_entry(&h).message.as_deref(), Some("可见"));
        let u = HistoryMessage {
            role: "user".into(),
            message: Some("[reasoning-delta]用户原文".into()),
            tool_info: None,
            message_id: None,
        };
        assert_eq!(
            hist_to_entry(&u).message.as_deref(),
            Some("[reasoning-delta]用户原文")
        );
    }

    /// 无 StreamChunk 的轮不产生模型历史行（CompletionCall 仅落展示 trace 行）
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
        assert_eq!(turn.len(), 1, "无正文无工具的轮不产生模型历史行");
        assert_eq!(turn[0].role, TRACE_ROLE);
    }

    /// 根级 Error 只落展示 trace 行（前端回放为红色错误条，与实时流 sink 一致）
    #[test]
    fn merge_error_becomes_trace_row() {
        let mut turn = Vec::new();
        let mut e = ev(AgentEventKind::Error, None);
        e.error = Some("provider 超时".into());
        merge_event_into_turn(&mut turn, &e);
        assert_eq!(turn.len(), 1);
        assert_eq!(turn[0].role, TRACE_ROLE);
        // trace 行 JSON 应携带 error 字段（前端回放读 chunk.message）
        let json = turn[0].message.as_deref().unwrap();
        assert!(json.contains("provider 超时"), "trace JSON 需含错误文本: {json}");
    }

    /// CompletionCall trace 行需携带 token 用量（前端回放累加 tokenUsage 行）
    #[test]
    fn merge_completion_call_trace_carries_tokens() {
        let mut turn = Vec::new();
        let mut e = ev(AgentEventKind::CompletionCall, None);
        e.input_tokens = Some(120);
        e.output_tokens = Some(45);
        merge_event_into_turn(&mut turn, &e);
        assert_eq!(turn.len(), 1);
        let json = turn[0].message.as_deref().unwrap();
        assert!(json.contains("\"input_tokens\":120"), "trace JSON 需含 input_tokens: {json}");
        assert!(json.contains("\"output_tokens\":45"), "trace JSON 需含 output_tokens: {json}");
    }

    /// reason_text：三变体各自一句中文，UpstreamStreamError 拼接原始错误
    #[test]
    fn abnormal_termination_reason_text() {
        assert_eq!(
            AbnormalTermination::ClientDisconnected.reason_text(),
            "客户端连接已断开"
        );
        assert_eq!(
            AbnormalTermination::StreamIdleTimeout { idle_secs: 300 }.reason_text(),
            "模型响应流空闲超时（300 秒无任何事件）"
        );
        assert_eq!(
            AbnormalTermination::UpstreamStreamError { error: "boom".into() }.reason_text(),
            "上游模型流错误：boom"
        );
    }

    /// memory_row_text：system 行骨架统一带 [系统提示] 前缀 + 异常原因 + 重试提示
    #[test]
    fn abnormal_termination_memory_row_text() {
        for t in [
            AbnormalTermination::ClientDisconnected,
            AbnormalTermination::StreamIdleTimeout { idle_secs: 300 },
            AbnormalTermination::UpstreamStreamError { error: "boom".into() },
        ] {
            let row = t.memory_row_text();
            assert!(row.starts_with("[系统提示] 上一轮回答异常终止"), "行需带系统提示前缀: {row}");
            assert!(row.contains("已保存部分产出，如需完整结果请重新提出。"), "行需带重试提示: {row}");
        }
        assert!(
            AbnormalTermination::StreamIdleTimeout { idle_secs: 300 }
                .memory_row_text()
                .contains("300 秒")
        );
        assert!(
            AbnormalTermination::UpstreamStreamError { error: "boom".into() }
                .memory_row_text()
                .contains("boom")
        );
    }

    /// 首因优先：mark_abnormal_termination 已有标记时忽略后续写入（防连锁覆盖）
    #[test]
    fn mark_abnormal_termination_first_cause_wins() {
        let cell = Arc::new(Mutex::new(None));
        assert!(cell.lock().is_none(), "初始应为 None");
        // 直接经单元格模拟 helper 语义：首个原因优先
        let mark = |cell: &Arc<Mutex<Option<AbnormalTermination>>>, t: AbnormalTermination| {
            let mut g = cell.lock();
            if g.is_none() {
                *g = Some(t);
            }
        };
        mark(&cell, AbnormalTermination::UpstreamStreamError { error: "first".into() });
        mark(&cell, AbnormalTermination::ClientDisconnected);
        match &*cell.lock() {
            Some(AbnormalTermination::UpstreamStreamError { error }) => {
                assert_eq!(error, "first", "首个原因应被保留")
            }
            other => panic!("首因优先被破坏: {other:?}"),
        }
    }
}

// ============================================================================
// 跨层边界映射：domain SessionMemoryMessage ↔ agent_runtime HistoryMessage / ContextMessage
// 严格放在 agent_runtime 边界，避免 domain 反向依赖 agent_runtime 类型。
// ============================================================================

/// 持久化值对象 SessionMemoryMessage → 剪裁/喂 rig 用的 ContextMessage
///
/// tool 退化为文本（与 EventAgent::ctx_to_rig_message 一致，规避 rig
/// tool_call/tool_result 配对校验失败）：
/// - 有 tool_result → content=tool_result
/// - 有 tool_args  → content="[tool_call {name}] {args}"
/// - 否则         → content=content
///
/// 模型口径清洗已移至 `strip_history_reasoning`（AiCallNode 在 trim_history
/// 剪裁之前调用，见其文档）：本函数只做 tool 退化 + 字段平移，正文原样透传
/// （思考标记的剥离由清洗步统一负责）。
pub fn mem_to_ctx(m: &SessionMemoryMessage) -> ContextMessage {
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
        message_id: m.message_id.clone(),
    }
}

/// 模型口径清洗：剥离历史记忆中 assistant 正文行的思考段；
/// 清洗后为空的 assistant 文本行（纯思考轮次）整行丢弃，
/// 与改造前「纯思考片段不入历史」的模型历史形态保持一致。
///
/// 只清洗 assistant 文本行（无 tool_args/tool_result）：
/// reasoning 标记由 agent_decorator 包装模型输出产生，user/system/tool 行
/// 不可能携带；用户原文若含标记字样不做截断，避免误伤；工具参数/结果
/// 可能合法包含标记字样文本，原样保留。
///
/// 清洗时机对齐设计原则：AiCallNode 在 trim_history 剪裁之前调用
/// （见 ai_call_node::do_apply 第 2 步），保证进入 token 预算计算与
/// rig history 的内容不含思考标记——思考过程只落库展示，绝不进入模型上下文。
pub fn strip_history_reasoning(history: &[SessionMemoryMessage]) -> Vec<SessionMemoryMessage> {
    history
        .iter()
        .filter_map(|m| {
            if m.role != "assistant" || m.tool_args.is_some() || m.tool_result.is_some() {
                return Some(m.clone());
            }
            let content = strip_reasoning_segments(&m.content);
            if content.is_empty() {
                return None;
            }
            Some(SessionMemoryMessage { content, ..m.clone() })
        })
        .collect()
}

/// 本轮 HistoryMessage → 持久化 SessionMemoryMessage（tool_info 三字段平移）
pub fn hist_to_mem(h: &HistoryMessage) -> SessionMemoryMessage {
    let (tool_name, tool_args, tool_result) = match &h.tool_info {
        Some(t) => (t.tool_name.clone(), t.tool_args.clone(), t.tool_result.clone()),
        None => (None, None, None),
    };
    SessionMemoryMessage {
        role: h.role.clone(),
        content: h.message.clone().unwrap_or_default(),
        tool_name,
        tool_args,
        tool_result,
        message_id: h.message_id.clone(),
        // 落库时间由 DB DEFAULT（created_at）生成，写侧不填
        created_at: None,
    }
}

/// 本轮 HistoryMessage → 里程碑检测输入 MileStoneEntry
///
/// 规则对齐 ai_call_node::entry_from_event：assistant.tool_info→tool_name+tool_args；
/// tool.tool_info→tool_name+tool_result；其余保留 message。
///
/// assistant 文本行（无 tool_info）的 message 先经 `strip_reasoning_segments`
/// 剥离思考段：`match_assistant` 对 assistant 文本含错误关键词即触发 ToolError
/// 里程碑，`build_evidence` 取 message 截断 200 字——思考内容（如模型自述
/// "上次 failed"）会误触发并污染证据。user 行不剥（用户原文含标记字样是
/// 字面内容）；tool 行由 tool_info 分支承载，不涉及。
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
    } else if h.role == "assistant" {
        e.message = e.message.as_deref().map(strip_reasoning_segments);
    }
    e
}

/// 大模型非正常终止标记（动态上下文共享单元格的首因记录）
///
/// 三种触发场景：
/// - `ClientDisconnected`：前端主动断开（下游 tx.send 失败 = SSE 流被 drop）；
/// - `StreamIdleTimeout`：流空闲超时（idle 时长内无任何事件）；
/// - `UpstreamStreamError`：上游模型流错误（根级 AgentEventKind::Error 事件）。
///
/// SessionHandleNode 收尾 task 写入（首个原因优先，防连锁覆盖），
/// ErrorNode 经重建 ctx 注入同一单元格读取；持久化侧取 `memory_row_text`
/// 以 role='system' 历史行落库，经既有历史通道进入模型下一轮上下文。
#[derive(Debug, Clone)]
pub enum AbnormalTermination {
    /// 前端主动断开（下游 tx.send 失败 = SSE 流被 drop）
    ClientDisconnected,
    /// 流空闲超时（idle 时长内无任何事件）
    StreamIdleTimeout { idle_secs: u64 },
    /// 上游模型流错误（根级 AgentEventKind::Error 事件，携带原始错误文本）
    UpstreamStreamError { error: String },
}

impl AbnormalTermination {
    /// 人类可读原因（日志 + ErrorNode 补发事件的 error 字段）
    pub fn reason_text(&self) -> String {
        match self {
            AbnormalTermination::ClientDisconnected => "客户端连接已断开".to_string(),
            AbnormalTermination::StreamIdleTimeout { idle_secs } => {
                format!("模型响应流空闲超时（{} 秒无任何事件）", idle_secs)
            }
            AbnormalTermination::UpstreamStreamError { error } => {
                format!("上游模型流错误：{}", error)
            }
        }
    }

    /// 写入长期记忆的 system 行内容（方案C：错误记录作为对话时间线的一等公民，
    /// 经 load_recent_messages 历史通道进入模型下一轮上下文）
    pub fn memory_row_text(&self) -> String {
        match self {
            AbnormalTermination::ClientDisconnected => {
                "[系统提示] 上一轮回答异常终止（客户端连接断开）。已保存部分产出，如需完整结果请重新提出。".to_string()
            }
            AbnormalTermination::StreamIdleTimeout { idle_secs } => {
                format!(
                    "[系统提示] 上一轮回答异常终止（模型响应流空闲超过 {} 秒）。已保存部分产出，如需完整结果请重新提出。",
                    idle_secs
                )
            }
            AbnormalTermination::UpstreamStreamError { error } => {
                format!(
                    "[系统提示] 上一轮回答异常终止（上游模型流错误：{}）。已保存部分产出，如需完整结果请重新提出。",
                    error
                )
            }
        }
    }
}

/// ReAct 责任链动态上下文
///
/// 字段说明：
/// - `runner`：从 AgentRegistry 找到的目标 agent 执行器
/// - `event_sink` / `event_sequence`：domain 既有事件管道与序号生成器
/// - `context_service`：domain 业务层上下文处理服务（AiCallNode 调 build_prompt_context 富化、trim_history 剪裁）
/// - `milestone_tracker`：里程碑跟踪器（AiCallNode 每轮 detect 写入，MileStoneProvider 读取注入 prompt）
/// - `memory_repo`：长期记忆 + 里程碑快照仓储（RootNode 加载、AiCallNode 持久化、MileStoneProvider 兜底加载共用）
/// - `history_memory`：RootNode 从仓储加载的结构化历史记忆（最近 30 条，SessionMemoryMessage
///   原样形态，含思考标记），AiCallNode 喂模型前经 `strip_history_reasoning` 清洗
///   + `mem_to_ctx` 映射，再 trim_history 剪裁喂 rig（run_stream_with_history）
/// - `current_turn_messages`：本轮消息数组（RootNode 写入用户原信息富化前；
///   AiCallNode 写入流式片段聚合的 ai 回复含工具调用），供里程碑检测与持久化追加使用
/// - `enriched_message`：经 AiCallNode 富化后的最终消息
/// - `inner_stream`：AiCallNode 调 runner.run_stream() 拿到的事件流，UserFeedbackNode 取出做后处理
/// - `intent_service`：意图识别服务（None 表示未装配意图子系统；AiCallNode 富化前调 classify）
/// - `current_intent`：本轮分类出的当前意图（AiCallNode 写入，反馈回路读取并回写重分类结果）
/// - `abnormal_termination`：本轮异常终止标记（SessionHandleNode 收尾 task 写入并读取做分支；
///   ErrorNode 经重建 ctx 时克隆同一 Arc 读取原因。首个原因优先，先写者赢）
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

    /// 历史记忆：RootNode 加载的结构化历史（最近 30 条，SessionMemoryMessage 原样形态，
    /// 含思考标记）；AiCallNode 喂模型前经 `strip_history_reasoning` 清洗 + `mem_to_ctx` 映射
    pub history_memory: Vec<SessionMemoryMessage>,
    /// 富化后的最终消息（AiCallNode 写入，UserFeedbackNode 可读）
    pub enriched_message: Option<String>,
    /// 剪裁后的历史消息（AiCallNode 写入，留白扩展）
    pub pruned_history: Vec<String>,
    /// AiCallNode 从 runner.run_stream() 拿到的原始事件流
    pub inner_stream: Option<AgentEventStream>,
    /// 意图识别服务（None 表示未装配意图子系统：跳过分类与反馈回路，不影响主流程）
    pub intent_service: Option<Arc<IntentService>>,
    /// 本轮分类出的当前意图（AiCallNode 富化前写入；反馈回路读取，重分类时回写）
    pub current_intent: Arc<Mutex<Option<IntentResult>>>,
    /// 本轮异常终止标记。SessionHandleNode 收尾 task 写入并读取做分支；
    /// ErrorNode 经重建 ctx 时克隆同一 Arc 读取原因。首个原因优先（先写者赢，防连锁覆盖）。
    pub abnormal_termination: Arc<Mutex<Option<AbnormalTermination>>>,
    /// 本轮消息数组（RootNode 初始化为含用户原信息，AiCallNode 持续追加 ai 回复片段）
    pub current_turn_messages: Arc<Mutex<Vec<HistoryMessage>>>,
    /// 长期记忆服务（None = 未装配；SessionHandleNode 收尾期触发提取）
    pub long_memory_service: Option<Arc<LongMemoryService>>,
    /// 当前终端会话 id（长期记忆 flag 解析用：`{user_id}:{connection_id}`）
    pub terminal_session_id: Option<String>,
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
        intent_service: Option<Arc<IntentService>>,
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
            intent_service,
            current_intent: Arc::new(Mutex::new(None)),
            abnormal_termination: Arc::new(Mutex::new(None)),
            current_turn_messages: Arc::new(Mutex::new(Vec::new())),
            long_memory_service: None,
            terminal_session_id: None,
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

    /// 装配意图识别服务（None 表示跳过分类与反馈回路）
    pub fn with_intent_service(mut self, intent_service: Option<Arc<IntentService>>) -> Self {
        self.intent_service = intent_service;
        self
    }

    /// 装配长期记忆服务（None 表示未装配：跳过触发，不影响主流程）
    pub fn with_long_memory(
        mut self,
        service: Option<Arc<LongMemoryService>>,
        terminal_session_id: Option<String>,
    ) -> Self {
        self.long_memory_service = service;
        self.terminal_session_id = terminal_session_id;
        self
    }

    /// 注入异常终止标记单元格（ErrorNode 重建 ctx 时必须注入同一 Arc，
    /// 否则读到空标记、无法读取 SessionHandleNode 记录的原因）
    pub fn with_abnormal_termination(
        mut self,
        cell: Arc<Mutex<Option<AbnormalTermination>>>,
    ) -> Self {
        self.abnormal_termination = cell;
        self
    }

    /// 写入本轮异常终止标记（首个原因优先：已有标记时忽略后续写入，
    /// 防"上游错误后客户端又断开"的连锁覆盖）
    pub fn mark_abnormal_termination(&self, t: AbnormalTermination) {
        let mut guard = self.abnormal_termination.lock();
        if guard.is_none() {
            *guard = Some(t);
        }
    }

    /// 读取本轮异常终止标记快照（不取出，保留单元格供后续读取）
    pub fn abnormal_termination_snapshot(&self) -> Option<AbnormalTermination> {
        self.abnormal_termination.lock().clone()
    }
}
