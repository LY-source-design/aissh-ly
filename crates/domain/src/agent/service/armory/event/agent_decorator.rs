//! EventAgent — 装饰 rig 原生 Agent,拦截全生命周期的流式输出
//!
//! 核心:调 Agent.runner(message).stream().await,逐个消费 MultiTurnStreamItem
//! 把每个 item 转成 AgentEvent 发给 sink。
//!
//! 两个入口:
//! - run():非流式,内部消费完 stream,攒成 String 返回。事件同步发 sink
//! - run_stream():流式,spawn task 消费 stream,事件同时发 sink + 推 mpsc channel 给上层
//!
//! 关键设计:把 stream item 转换逻辑抽成纯函数 convert_stream_item,返回 Vec<AgentEvent>
//! 两个入口都调它,避免逻辑重复。

use std::sync::Arc;

use async_trait::async_trait;
use futures::{SinkExt, StreamExt};

use super::types::{AgentEvent, AgentEventKind};
use super::{AgentEventSink, EventSequence};
use crate::agent::service::armory::runner::{AgentEventStream, AgentRunner as DomainAgentRunner};
use crate::agent::service::context::ContextMessage;
use crate::agent::service::interaction::ToolSessionId;

pub struct EventAgent {
    agent: Arc<rig::agent::Agent>,
    agent_name: String,
    sink: Arc<dyn AgentEventSink>,
    seq: Arc<EventSequence>,
}

impl EventAgent {
    pub fn new(
        agent: Arc<rig::agent::Agent>,
        agent_name: impl Into<String>,
        sink: Arc<dyn AgentEventSink>,
        seq: Arc<EventSequence>,
    ) -> Self {
        Self {
            agent,
            agent_name: agent_name.into(),
            sink,
            seq,
        }
    }

    pub fn agent_name(&self) -> &str { &self.agent_name }

    /// 将 terminalSessionId 注入到用户消息前缀,使 LLM 能拿到真实值
    ///
    /// 对齐 Java AiCallNode.setCurrentTerminalSession() + PromptService 动态 prompt:
    /// Java 用 ThreadLocal 绑定 + prompt 拼接环境信息;Rust 无 ThreadLocal,
    /// 改为直接在消息前注入 terminalSessionId 上下文块,LLM 读到后原样传入工具。
    ///
    /// start_ev.input 记录原始用户消息(日志干净),agent.runner() 收到注入后的完整消息。
    fn inject_terminal_context(message: String, terminal_session_id: Option<&str>) -> String {
        match terminal_session_id
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            Some(tid) => format!(
                "[系统上下文] 当前 SSH 终端会话 ID: {tid}\n\
                 调用 executeCommand 工具时,请将此 ID 原样作为 terminalSessionId 参数传入。\n\n\
                 {message}"
            ),
            None => message,
        }
    }

    async fn emit(&self, mut event: AgentEvent) {
        event.sequence = self.seq.next();
        self.sink.on_event(event).await;
    }

    /// 把一个 rig MultiTurnStreamItem 转成 0~N 个 AgentEvent(纯函数,不持有状态)
    /// run() 和 run_stream() 共用此函数,保证两条路径的事件语义一致
    fn convert_stream_item(
        item: rig::agent::MultiTurnStreamItem,
        name: &str,
        user_id: &str,
        session_id: &str,
        collected_text: &mut String,
    ) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        match item {
            // 流式 assistant 输出
            rig::agent::MultiTurnStreamItem::StreamAssistantItem(content) => {
                match content {
                    rig::streaming::StreamedAssistantContent::Text(text_block) => {
                        let mut ev = AgentEvent::new(
                            AgentEventKind::StreamChunk, name, user_id, session_id, 0,
                        );
                        ev.content = Some(text_block.text.clone());
                        collected_text.push_str(&text_block.text);
                        events.push(ev);
                    }
                    rig::streaming::StreamedAssistantContent::Reasoning { reasoning, .. } => {
                        let all_text = reasoning.content.iter().map(|rc| format!("{:?}", rc)).collect::<Vec<_>>().join(" ");
                        let mut ev = AgentEvent::new(
                            AgentEventKind::StreamChunk, name, user_id, session_id, 0,
                        );
                        ev.content = Some(format!("[reasoning]{}", all_text));
                        events.push(ev);
                    }
                    rig::streaming::StreamedAssistantContent::ReasoningDelta { reasoning, .. } => {
                        let mut ev = AgentEvent::new(
                            AgentEventKind::StreamChunk, name, user_id, session_id, 0,
                        );
                        ev.content = Some(format!("[reasoning-delta]{}", reasoning));
                        events.push(ev);
                    }
                    _ => {} // ToolCall 完整事件由 ToolExecutionCommitted 处理
                }
            }

            // 工具执行已提交(确定执行了)
            rig::agent::MultiTurnStreamItem::ToolExecutionCommitted { tool_call, internal_call_id } => {
                let mut ev = AgentEvent::new(
                    AgentEventKind::ToolCall, name, user_id, session_id, 0,
                );
                ev.tool_name = Some(tool_call.function.name.clone());
                ev.tool_args = Some(tool_call.function.arguments.to_string());
                ev.internal_call_id = Some(internal_call_id);
                events.push(ev);
            }

            // 工具结果
            rig::agent::MultiTurnStreamItem::StreamUserItem(content) => {
                match content {
                    rig::streaming::StreamedUserContent::ToolResult { tool_result, internal_call_id } => {
                        let result_text = tool_result.content.iter().map(|c| format!("{:?}", c)).collect::<Vec<_>>().join(" ");
                        let mut ev = AgentEvent::new(
                            AgentEventKind::ToolResult, name, user_id, session_id, 0,
                        );
                        ev.tool_name = Some(tool_result.name.clone());
                        ev.internal_call_id = Some(internal_call_id);
                        ev.content = Some(result_text);
                        events.push(ev);
                    }
                }
            }

            // 一次 completion call 的 token 统计
            rig::agent::MultiTurnStreamItem::CompletionCall(call) => {
                let mut ev = AgentEvent::new(
                    AgentEventKind::CompletionCall, name, user_id, session_id, 0,
                );
                ev.input_tokens = Some(call.usage.input_tokens);
                ev.output_tokens = Some(call.usage.output_tokens);
                events.push(ev);
            }

            rig::agent::MultiTurnStreamItem::ModelTurnRetried { turn } => {
                tracing::warn!("[EventAgent:{}] ModelTurnRetried turn={}", name, turn);
            }

            rig::agent::MultiTurnStreamItem::FinalResponse(_resp) => { /* collected_text 已累积 */ }
        }
        events
    }

    /// 非流式入口:消费完 stream,逐个发 sink,攒成 String 返回
    async fn run_with_events(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> anyhow::Result<String> {
        // terminal_session_id 注入到消息前缀(对齐 Java AiCallNode 绑定 + PromptService 注入)
        if let Some(tid) = terminal_session_id {
            tracing::info!("[EventAgent:{}] terminal_session_id={}", self.agent_name, tid);
        }
        let full_message = Self::inject_terminal_context(message.clone(), terminal_session_id);

        let mut start_ev = AgentEvent::new(
            AgentEventKind::StepStart, &self.agent_name, user_id, session_id, 0,
        );
        start_ev.input = Some(message.clone()); // 日志记原始消息
        self.emit(start_ev).await;

        let mut collected_text = String::new();
        // 注入会话标识:choose 工具经 ToolContext 读取,用于定位前端 WebSocket 连接
        let mut tool_ctx = rig::tool::ToolContext::new();
        tool_ctx.insert(ToolSessionId(session_id.to_string()));
        let mut stream = self
            .agent
            .runner(full_message)
            .tool_context(tool_ctx)
            .stream()
            .await;

        while let Some(item) = stream.next().await {
            match item {
                Ok(stream_item) => {
                    let events = Self::convert_stream_item(
                        stream_item, &self.agent_name, user_id, session_id, &mut collected_text,
                    );
                    for ev in events {
                        self.emit(ev).await;
                    }
                }
                Err(e) => {
                    let mut err_ev = AgentEvent::new(
                        AgentEventKind::Error, &self.agent_name, user_id, session_id, 0,
                    );
                    err_ev.error = Some(e.to_string());
                    self.emit(err_ev).await;
                    return Err(anyhow::anyhow!("stream error: {}", e));
                }
            }
        }

        let mut complete_ev = AgentEvent::new(
            AgentEventKind::StepComplete, &self.agent_name, user_id, session_id, 0,
        );
        complete_ev.output = Some(collected_text.clone());
        self.emit(complete_ev).await;

        Ok(collected_text)
    }

    /// 流式入口辅助:在 spawn task 里发 event 到 sink + 推 channel
    /// 返回 true 表示正常继续,false 表示遇到错误应中止
    async fn push_event(
        tx: &mut futures::channel::mpsc::Sender<AgentEvent>,
        sink: &Arc<dyn AgentEventSink>,
        seq: &Arc<EventSequence>,
        mut ev: AgentEvent,
    ) -> bool {
        ev.sequence = seq.next();
        // 先发 sink(日志先记),再推 channel(给上层 stream)
        sink.on_event(ev.clone()).await;
        // 推 channel 失败说明上层已 drop,返回 false 中止
        tx.send(ev).await.is_ok()
    }

    /// 流式事件流的底层 spawn 实现 — run_stream / run_stream_with_history 共用。
    ///
    /// `rig_history` 非空时经 rig [`AgentRunner::history`](rig::agent::AgentRunner::history)
    /// 注入,显式 history 一旦传入即完全 bypass rig 原生记忆系统(不 load 不 save);
    /// 为空则走 rig 默认无历史路径,等价改造前行为。
    fn spawn_event_stream(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
        rig_history: Vec<rig::completion::Message>,
    ) -> AgentEventStream {
        let agent = self.agent.clone();
        let name = self.agent_name.clone();
        let sink = self.sink.clone();
        let seq = self.seq.clone();
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let terminal_session_id = terminal_session_id.map(|s| s.to_string());

        let (mut tx, rx) = futures::channel::mpsc::channel::<AgentEvent>(128);

        // spawn task:消费 rig stream,逐个 event 发 sink + 推 channel
        // sink 和 stream 两路并发事件,保证 LoggingSink/RecordingSink/BroadcastSink 全部能收到
        tokio::spawn(async move {
            // terminal_session_id 注入到消息前缀(对齐 Java AiCallNode 绑定 + PromptService 注入)
            if let Some(ref tid) = terminal_session_id {
                tracing::info!("[EventAgent:{}] terminal_session_id={}", name, tid);
            }
            let full_message = Self::inject_terminal_context(
                message.clone(),
                terminal_session_id.as_deref(),
            );

            // 1. StepStart → sink + tx
            let mut start = AgentEvent::new(
                AgentEventKind::StepStart, &name, &user_id, &session_id, 0,
            );
            start.input = Some(message); // 日志记原始消息
            if !Self::push_event(&mut tx, &sink, &seq, start).await {
                return; // 上层已 drop,中止
            }

            // 2. 消费 rig stream,每个 item 转 events,逐个发 sink + tx
            let mut collected_text = String::new();
            // 注入会话标识:choose 工具经 ToolContext 读取,用于定位前端 WebSocket 连接
            let mut tool_ctx = rig::tool::ToolContext::new();
            tool_ctx.insert(ToolSessionId(session_id.clone()));
            // 非空 rig_history 经 .history() 注入,绕过 rig 原生记忆;空则走默认
            let runner = agent.runner(full_message);
            let runner = if rig_history.is_empty() {
                runner
            } else {
                runner.history(rig_history)
            };
            let mut stream = runner.tool_context(tool_ctx).stream().await;

            while let Some(item) = stream.next().await {
                match item {
                    Ok(stream_item) => {
                        let events = Self::convert_stream_item(
                            stream_item, &name, &user_id, &session_id, &mut collected_text,
                        );
                        for ev in events {
                            if !Self::push_event(&mut tx, &sink, &seq, ev).await {
                                return; // 上层已 drop,中止
                            }
                        }
                    }
                    Err(e) => {
                        let mut err = AgentEvent::new(
                            AgentEventKind::Error, &name, &user_id, &session_id, 0,
                        );
                        err.error = Some(e.to_string());
                        let _ = Self::push_event(&mut tx, &sink, &seq, err).await;
                        return; // 错误中止
                    }
                }
            }

            // 3. StepComplete → sink + tx
            let mut end = AgentEvent::new(
                AgentEventKind::StepComplete, &name, &user_id, &session_id, 0,
            );
            end.output = Some(collected_text.clone());
            let _ = Self::push_event(&mut tx, &sink, &seq, end).await;
            // tx drop 后,rx 自然结束,上层 stream 收到 None
        });

        Box::pin(rx)
    }
}

#[async_trait]
impl DomainAgentRunner for EventAgent {
    async fn run(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> anyhow::Result<String> {
        self.run_with_events(user_id, session_id, terminal_session_id, message).await
    }

    fn run_stream(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> AgentEventStream {
        // 无外部历史,委托给 spawn_event_stream 传空 history(等价改造前行为)
        self.spawn_event_stream(user_id, session_id, terminal_session_id, message, Vec::new())
    }

    fn run_stream_with_history(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
        history: &[ContextMessage],
    ) -> AgentEventStream {
        // ContextMessage → rig::completion::Message 映射:当前仅纯文本消息
        // (system/user/assistant)能精确映射;tool 角色因 ContextMessage 无
        // tool_call_id/tool_name 字段,退化为 user 文本以避免 rig 因
        // tool_call/tool_result 不配对校验失败。后续 ContextMessage 结构化后修正。
        let rig_history: Vec<rig::completion::Message> =
            history.iter().map(ctx_to_rig_message).collect();
        self.spawn_event_stream(user_id, session_id, terminal_session_id, message, rig_history)
    }
}

/// ContextMessage → rig::completion::Message 映射(纯文本路径)。
///
/// 当前 ContextMessage 只有 {role, content: String},无法表达 tool 消息所需的
/// tool_call_id + tool_name 结构。故 tool 角色退化为 user 文本,避免 rig 因
/// tool_call/tool_result 不配对校验失败。后续 ContextMessage 结构化后修正。
fn ctx_to_rig_message(m: &ContextMessage) -> rig::completion::Message {
    match m.role.as_str() {
        "system" => rig::completion::Message::system(&m.content),
        "user" => rig::completion::Message::user(&m.content),
        "assistant" => rig::completion::Message::assistant(&m.content),
        "tool" => rig::completion::Message::user(format!("[tool result] {}", m.content)),
        _ => rig::completion::Message::user(&m.content),
    }
}
