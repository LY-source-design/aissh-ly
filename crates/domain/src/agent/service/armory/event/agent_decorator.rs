//! EventAgent — 纯 rig→AgentEvent 适配器,拦截全生命周期的流式输出
//!
//! 核心:调 Agent.runner(message).stream().await,逐个消费 MultiTurnStreamItem
//! 把每个 item 转成 AgentEvent 推给上层 stream。
//!
//! 两个入口:
//! - run():非流式,内部走 run_stream + 黑盒收集,攒成 String 返回
//! - run_stream():流式,spawn task 消费 stream,推 mpsc channel 给上层
//!
//! 本类不持有 sink/seq,不含事件下沉业务代码;序列号分配与 sink 下沉由
//! runtime 层 SinkService 在消费侧统一处理。
//!
//! 关键设计:把 stream item 转换逻辑抽成纯函数 convert_stream_item,返回 Vec<AgentEvent>
//! 两个入口都调它,避免逻辑重复。

use std::sync::Arc;

use async_trait::async_trait;
use futures::{SinkExt, StreamExt};

use super::types::{AgentEvent, AgentEventKind};
use crate::agent::service::armory::runner::{
    AgentEventStream, AgentRunner as DomainAgentRunner, collect_stream_output,
};
use crate::agent::service::context::ContextMessage;
use crate::agent::service::interaction::{
    ToolEventTx, ToolParentAgentName, ToolSessionId, ToolTerminalSessionId, ToolUserId,
};

pub struct EventAgent {
    agent: Arc<rig::agent::Agent>,
    agent_name: String,
}

impl EventAgent {
    pub fn new(agent: Arc<rig::agent::Agent>, agent_name: impl Into<String>) -> Self {
        Self { agent, agent_name: agent_name.into() }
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

    /// 非流式入口:统一走 run_stream + 黑盒收集(与非流式子代理路径同一模式)
    async fn run_with_events(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> anyhow::Result<String> {
        collect_stream_output(self.run_stream(user_id, session_id, terminal_session_id, message)).await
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
                    // 工具调用实时发射（流式/历史渲染对齐的关键）：
                    // ToolExecutionCommitted 要等整个工具批次执行结束后才与
                    // ToolResult 批量 emit（rig 语义，非实时），长时工具（如子代理
                    // 派发）执行期间前端拿不到根卡，sub_agent_start 打不到标，
                    // DispatchCard 缺失；而历史回放不依赖事件时序故完整——
                    // 两套渲染不一致的根因。StreamAssistantItem(ToolCall) 在模型
                    // 输出完整调用的瞬间即 emit，改从这里发根 ToolCall 事件。
                    rig::streaming::StreamedAssistantContent::ToolCall { tool_call, internal_call_id } => {
                        let mut ev = AgentEvent::new(
                            AgentEventKind::ToolCall, name, user_id, session_id, 0,
                        );
                        ev.tool_name = Some(tool_call.function.name.clone());
                        ev.tool_args = Some(tool_call.function.arguments.to_string());
                        ev.internal_call_id = Some(internal_call_id);
                        events.push(ev);
                    }
                    _ => {} // ToolCallDelta 增量不转换（完整调用见 ToolCall 分支）
                }
            }

            // 工具执行已提交(确定执行了) — ToolCall 事件已由
            // StreamAssistantItem(ToolCall) 实时发射，此处不再重复发
            // （否则同一调用两张根卡 / 落两行历史）
            rig::agent::MultiTurnStreamItem::ToolExecutionCommitted { .. } => {}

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
                ev.message_id = call.message_id.clone();
                events.push(ev);
            }

            rig::agent::MultiTurnStreamItem::ModelTurnRetried { turn } => {
                tracing::warn!("[EventAgent:{}] ModelTurnRetried turn={}", name, turn);
            }

            rig::agent::MultiTurnStreamItem::FinalResponse(_resp) => { /* collected_text 已累积 */ }
        }
        events
    }

    /// 流式事件流的底层 spawn 实现 — run_stream / run_stream_with_history 共用。
    ///
    /// `rig_history` 非空时经 rig [`AgentRunner::history`](rig::agent::AgentRunner::history)
    /// 注入,显式 history 一旦传入即完全 bypass rig 原生记忆系统(不 load 不 save);
    /// 为空则走 rig 默认无历史路径,等价改造前行为。
    ///
    /// 本层只产出事件(sequence=0 占位),序列号分配与 sink 下沉由 runtime 层
    /// SinkService 在消费侧统一处理。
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
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let terminal_session_id = terminal_session_id.map(|s| s.to_string());

        let (mut tx, rx) = futures::channel::mpsc::channel::<AgentEvent>(128);

        // spawn task:消费 rig stream,逐个 event 推 channel(sequence=0 占位,
        // 序列号分配与 sink 下沉由 runtime SinkService 在消费侧统一处理)
        tokio::spawn(async move {
            // terminal_session_id 注入到消息前缀(对齐 Java AiCallNode 绑定 + PromptService 注入)
            if let Some(ref tid) = terminal_session_id {
                tracing::info!("[EventAgent:{}] terminal_session_id={}", name, tid);
            }
            let full_message = Self::inject_terminal_context(
                message.clone(),
                terminal_session_id.as_deref(),
            );

            // 1. StepStart → tx
            let mut start = AgentEvent::new(
                AgentEventKind::StepStart, &name, &user_id, &session_id, 0,
            );
            start.input = Some(message); // 日志记原始消息
            if tx.send(start).await.is_err() {
                return; // 上层已 drop,中止
            }

            // 2. 消费 rig stream,每个 item 转 events,逐个推 tx
            let mut collected_text = String::new();
            // 注入会话标识:choose 工具经 ToolContext 读取,用于定位前端 WebSocket 连接
            // 注入用户标识:子代理调度工具经 ToolContext 读取,保证子 agent 事件 user_id 归属正确
            // 注入终端会话标识:子代理调度工具经 ToolContext 读取,透传给子 agent,
            // 使子 agent 的 executeCommand 能拿到真实 terminalSessionId
            // 注入事件发送端:子代理派发工具经 ToolContext 读取,把 enrich 后的子 agent
            // 事件转发进本 agent 事件流(嵌套派发时即子 agent 自身的流)
            // 注入父 agent 名:派发工具写入子代理事件的 parent_agent_name,供客户端归组渲染
            let mut tool_ctx = rig::tool::ToolContext::new();
            tool_ctx.insert(ToolSessionId(session_id.clone()));
            tool_ctx.insert(ToolUserId(user_id.clone()));
            if let Some(ref tid) = terminal_session_id {
                tool_ctx.insert(ToolTerminalSessionId(tid.clone()));
            }
            tool_ctx.insert(ToolEventTx(tx.clone()));
            tool_ctx.insert(ToolParentAgentName(name.clone()));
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
                            if tx.send(ev).await.is_err() {
                                return; // 上层已 drop,中止
                            }
                        }
                    }
                    Err(e) => {
                        let mut err = AgentEvent::new(
                            AgentEventKind::Error, &name, &user_id, &session_id, 0,
                        );
                        err.error = Some(e.to_string());
                        let _ = tx.send(err).await;
                        return; // 错误中止
                    }
                }
            }

            // 3. StepComplete → tx
            let mut end = AgentEvent::new(
                AgentEventKind::StepComplete, &name, &user_id, &session_id, 0,
            );
            end.output = Some(collected_text.clone());
            let _ = tx.send(end).await;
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
        let rig_history: Vec<rig::completion::Message> = history
            .iter()
            .enumerate()
            .map(|(idx, m)| ctx_to_rig_message(idx, m))
            .collect();
        self.spawn_event_stream(user_id, session_id, terminal_session_id, message, rig_history)
    }
}

/// ContextMessage → rig::completion::Message 映射(纯文本路径)。
///
/// 当前 ContextMessage 只有 {role, content: String},无法表达 tool 消息所需的
/// tool_call_id + tool_name 结构。故 tool 角色退化为 user 文本,避免 rig 因
/// tool_call/tool_result 不配对校验失败。后续 ContextMessage 结构化后修正。
///
/// assistant 必须走结构化分支:rig 的 Responses API 转换器只按 `id` 是否为
/// `Some` 判定——`Some` 产出 `content: [{type:"output_text",...}]`(dict 数组),
/// `None` 退化为 easy-input 纯字符串,StepFun 等上游会因 `dict_type` 校验直接 400。
/// 有 provider id 用真实 id;缺失(存量数据/工具调用行)时合成请求内唯一本地 id。
fn ctx_to_rig_message(index: usize, m: &ContextMessage) -> rig::completion::Message {
    match m.role.as_str() {
        "system" => rig::completion::Message::system(&m.content),
        "user" => rig::completion::Message::user(&m.content),
        "assistant" => {
            let id = m
                .message_id
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("msg_local_{index}"));
            rig::completion::Message::Assistant {
                id: Some(id),
                content: vec![rig::completion::AssistantContent::Text(
                    rig::message::Text::new(m.content.clone()),
                )],
            }
        }
        "tool" => rig::completion::Message::user(format!("[tool result] {}", m.content)),
        _ => rig::completion::Message::user(&m.content),
    }
}
