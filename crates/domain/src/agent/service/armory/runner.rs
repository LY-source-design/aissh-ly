//! AgentRunner — Domain 层的 Agent 统一接口
//!
//! 实现者：
//! - EventAgent(event/agent_decorator.rs) — 装饰 rig 原生 Agent,产出事件流
//! - SequentialWorkflowRunner / LoopWorkflowRunner / ParallelWorkflowRunner — 工作流 runners
//!
//! 两个方法:
//! - run():非流式,传 message → 等完整 String 返回
//! - run_stream():流式,返回 AgentEvent 的 stream,逐个 yield 事件
//!
//! 调用方根据 streaming flag 一个 if 选择调哪个:
//!   if streaming { runner.run_stream(...) } else { runner.run(...).await }
//!
//! 事件下沉不在本层:实现者只负责产出 AgentEvent 流(sequence=0 占位),
//! 序列号分配与 sink 下沉由 runtime 层 SinkService 在消费侧统一处理。
//! trait 不带默认实现 —— 每个 AgentRunner 实现者必须明确写 run_stream。

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use futures::{Stream, StreamExt};

use crate::agent::service::armory::event::types::{AgentEvent, AgentEventKind};
use crate::agent::service::context::ContextMessage;

/// 流式 run 返回的事件 stream 类型(所有权的 'static stream)
pub type AgentEventStream = Pin<Box<dyn Stream<Item = AgentEvent> + Send>>;

/// Domain 层统一 Agent 运行接口
#[async_trait]
pub trait AgentRunner: Send + Sync {
    /// 非流式入口:传 message,等完整 String 返回
    ///
    /// terminal_session_id:SSH 终端会话 ID(对齐 Java ChatRequestDTO.terminalSessionId),
    /// 由 HTTP 层从请求 DTO 传入,经 case 层透传到 agent 执行期。当前仅传导,实际
    /// 绑定到 SSH 工具的逻辑(Java AiCallNode.setCurrentTerminalSession)属 case 层,
    /// 后续实现。
    async fn run(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> anyhow::Result<String>;

    /// 流式入口:传 message,返回事件 stream(逐个 yield AgentEvent)
    /// 实现者需在 spawn task 里同步发 sink + 推 mpsc channel 给上层
    fn run_stream(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> AgentEventStream;

    /// 带历史消息的流式入口 — 在 prompt 前注入剪裁后的会话历史。
    ///
    /// 为"上下文压缩/会话历史自管"预留的官方入口:调用方把持久化存储里
    /// 加载并剪裁后的活动窗口作为 `history` 传入,经 rig 的
    /// [`AgentRunner::history`](rig::agent::AgentRunner::history) 注入,
    /// 显式 history 一旦传入即完全 bypass rig 原生记忆系统(不 load 不 save)。
    ///
    /// 默认实现忽略 history 退化为 `run_stream`,保证 workflow runner 等
    /// 不需要外部历史的实现者零改动;只有真正调 rig 的 `EventAgent` override
    /// 此方法才会把 history 映射为 `rig::completion::Message` 并经 `.history()` 喂给 rig。
    fn run_stream_with_history(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
        history: &[ContextMessage],
    ) -> AgentEventStream {
        let _ = history;
        self.run_stream(user_id, session_id, terminal_session_id, message)
    }
}

/// Agent 入口 — 可能是单个 Agent 或一个 Workflow
#[derive(Clone)]
pub enum AgentEntry {
    /// 单个 Agent(EventAgent 装饰后的 rig Agent)
    Single(Arc<dyn AgentRunner>),
    /// 子 Workflow
    Workflow(Arc<dyn AgentRunner>),
}

/// 黑盒消费事件流:收集执行输出(StepComplete/WorkflowComplete 的 output),
/// 遇到 Error 事件转为 Err。不产出 sink 事件——子代理内部过程黑盒化,
/// 后续需要可见性时在此处/派发工具处扩展。
pub async fn collect_stream_output(mut stream: AgentEventStream) -> anyhow::Result<String> {
    let mut output = String::new();
    while let Some(ev) = stream.next().await {
        match ev.kind {
            AgentEventKind::StepComplete | AgentEventKind::WorkflowComplete => {
                if let Some(o) = ev.output {
                    output = o;
                }
            }
            AgentEventKind::Error => {
                anyhow::bail!(ev.error.unwrap_or_else(|| "agent 执行失败".to_string()));
            }
            _ => {}
        }
    }
    Ok(output)
}

#[async_trait]
impl AgentRunner for AgentEntry {
    async fn run(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> anyhow::Result<String> {
        match self {
            AgentEntry::Single(r) => r.run(user_id, session_id, terminal_session_id, message).await,
            AgentEntry::Workflow(r) => r.run(user_id, session_id, terminal_session_id, message).await,
        }
    }

    fn run_stream(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
    ) -> AgentEventStream {
        match self {
            AgentEntry::Single(r) => r.run_stream(user_id, session_id, terminal_session_id, message),
            AgentEntry::Workflow(r) => r.run_stream(user_id, session_id, terminal_session_id, message),
        }
    }

    fn run_stream_with_history(
        &self,
        user_id: &str,
        session_id: &str,
        terminal_session_id: Option<&str>,
        message: String,
        history: &[ContextMessage],
    ) -> AgentEventStream {
        match self {
            AgentEntry::Single(r) => r.run_stream_with_history(user_id, session_id, terminal_session_id, message, history),
            AgentEntry::Workflow(r) => r.run_stream_with_history(user_id, session_id, terminal_session_id, message, history),
        }
    }
}

// ============================================================================
// AgentRegistry
// ============================================================================

#[derive(Default)]
pub struct AgentRegistry {
    map: parking_lot::RwLock<HashMap<String, crate::agent::model::valobj::agent_register::AiAgentRegisterVO>>,
}

impl AgentRegistry {
    pub fn new() -> Self { Self { map: parking_lot::RwLock::new(HashMap::new()) } }
    pub fn register(&self, id: &str, vo: crate::agent::model::valobj::agent_register::AiAgentRegisterVO) { self.map.write().insert(id.to_string(), vo); }
    pub fn get(&self, id: &str) -> Option<crate::agent::model::valobj::agent_register::AiAgentRegisterVO> { self.map.read().get(id).cloned() }
    pub fn len(&self) -> usize { self.map.read().len() }
    pub fn is_empty(&self) -> bool { self.len() == 0 }

    /// 返回所有已注册 agent 的克隆快照
    pub fn list_all(&self) -> Vec<(String, crate::agent::model::valobj::agent_register::AiAgentRegisterVO)> {
        self.map.read().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
}
