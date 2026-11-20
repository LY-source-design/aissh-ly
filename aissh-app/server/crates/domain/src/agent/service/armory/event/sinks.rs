//! Sink trait + 内置实现:LoggingSink / BroadcastSink / RecordingSink / CompositeSink / NoopSink

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::broadcast;

use super::types::AgentEvent;

// ============================================================================
// Sink trait
// ============================================================================

/// 事件消费 trait(可插拔)
#[async_trait]
pub trait AgentEventSink: Send + Sync + std::any::Any {
    async fn on_event(&self, event: AgentEvent);
}

// ============================================================================
// LoggingSink — tracing 日志输出(后端调试)
// ============================================================================

pub struct LoggingSink;

#[async_trait]
impl AgentEventSink for LoggingSink {
    async fn on_event(&self, event: AgentEvent) {
        match event.kind {
            super::types::AgentEventKind::StepStart => {
                tracing::info!("[evt#{}] StepStart: {}", event.sequence, event.agent_name)
            }
            super::types::AgentEventKind::StepComplete => {
                let out = event.output.as_deref().unwrap_or("");
                let out = truncate_chars(out, 120);
                tracing::info!(
                    "[evt#{}] StepComplete: {} → {}",
                    event.sequence,
                    event.agent_name,
                    out
                )
            }
            super::types::AgentEventKind::WorkflowStart => {
                tracing::info!("[evt#{}] WorkflowStart: {}", event.sequence, event.agent_name)
            }
            super::types::AgentEventKind::WorkflowComplete => {
                let out = event.output.as_deref().unwrap_or("");
                let out = truncate_chars(out, 120);
                tracing::info!(
                    "[evt#{}] WorkflowComplete: {} → {}",
                    event.sequence,
                    event.agent_name,
                    out
                )
            }
            super::types::AgentEventKind::Error => {
                tracing::error!(
                    "[evt#{}] Error: {} → {}",
                    event.sequence,
                    event.agent_name,
                    event.error.as_deref().unwrap_or("")
                )
            }
            super::types::AgentEventKind::StreamChunk => {
                // 流式 chunk 只在 debug 级别,避免日志爆炸
                tracing::debug!(
                    "[evt#{}] StreamChunk: {} ({}B)",
                    event.sequence,
                    event.agent_name,
                    event.content.as_deref().map(|c| c.len()).unwrap_or(0)
                )
            }
            super::types::AgentEventKind::ToolCall => {
                tracing::info!(
                    "[evt#{}] ToolCall: {} → {} (args={})",
                    event.sequence,
                    event.agent_name,
                    event.tool_name.as_deref().unwrap_or("?"),
                    event.tool_args.as_deref().unwrap_or("")
                )
            }
            super::types::AgentEventKind::ToolResult => {
                tracing::info!(
                    "[evt#{}] ToolResult: {} → {} ({}B)",
                    event.sequence,
                    event.agent_name,
                    event.tool_name.as_deref().unwrap_or("?"),
                    event.content.as_deref().map(|c| c.len()).unwrap_or(0)
                )
            }
            super::types::AgentEventKind::CompletionCall => {
                tracing::info!(
                    "[evt#{}] CompletionCall: {} tokens: in={}, out={}",
                    event.sequence,
                    event.agent_name,
                    event.input_tokens.unwrap_or(0),
                    event.output_tokens.unwrap_or(0)
                )
            }
            super::types::AgentEventKind::SubAgentStart => {
                let tasks = event.input.as_deref().unwrap_or("");
                let tasks = truncate_chars(tasks, 120);
                tracing::info!(
                    "[evt#{}] SubAgentStart: {} (dispatch={}) tasks: {}",
                    event.sequence,
                    event.agent_name,
                    event.dispatch_id.as_deref().unwrap_or("?"),
                    tasks
                )
            }
            super::types::AgentEventKind::SubAgentComplete => {
                let out = event.output.as_deref().unwrap_or("");
                let out = truncate_chars(out, 120);
                tracing::info!(
                    "[evt#{}] SubAgentComplete: {} (dispatch={}) → {}",
                    event.sequence,
                    event.agent_name,
                    event.dispatch_id.as_deref().unwrap_or("?"),
                    out
                )
            }
        }
    }
}

// ============================================================================
// BroadcastSink — 前端 SSE 推送
// ============================================================================

#[derive(Clone)]
pub struct BroadcastSink {
    sender: broadcast::Sender<AgentEvent>,
}

impl BroadcastSink {
    /// 创建广播 Sink + 返回 Receiver(前端 SSE 订阅用)
    pub fn new(buffer: usize) -> (Self, broadcast::Receiver<AgentEvent>) {
        let (tx, rx) = broadcast::channel(buffer);
        (Self { sender: tx }, rx)
    }

    /// 从已有 Sender 构造(多会话共享)
    pub fn from_sender(sender: broadcast::Sender<AgentEvent>) -> Self {
        Self { sender }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.sender.subscribe()
    }
}

#[async_trait]
impl AgentEventSink for BroadcastSink {
    async fn on_event(&self, event: AgentEvent) {
        let _ = self.sender.send(event);
    }
}

// ============================================================================
// RecordingSink — 回放/测试
// ============================================================================

pub struct RecordingSink {
    events: Mutex<Vec<AgentEvent>>,
}

impl RecordingSink {
    pub fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    /// 取出所有事件并清空
    pub fn drain(&self) -> Vec<AgentEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    pub fn len(&self) -> usize {
        self.events.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 获取事件快照(不清空)
    pub fn snapshot(&self) -> Vec<AgentEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl Default for RecordingSink {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl AgentEventSink for RecordingSink {
    async fn on_event(&self, event: AgentEvent) {
        self.events.lock().unwrap().push(event);
    }
}

// ============================================================================
// CompositeSink — 组合多个 Sink(广播),单个失败不影响其他
// ============================================================================

pub struct CompositeSink {
    sinks: Vec<std::sync::Arc<dyn AgentEventSink>>,
}

impl CompositeSink {
    pub fn new(sinks: Vec<std::sync::Arc<dyn AgentEventSink>>) -> Self {
        Self { sinks }
    }
}

#[async_trait]
impl AgentEventSink for CompositeSink {
    async fn on_event(&self, event: AgentEvent) {
        for sink in &self.sinks {
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                sink.on_event(event.clone()),
            )
            .await;
        }
    }
}

// ============================================================================
// NoopSink — 默认空实现,装配时未注入 sink 用
// ============================================================================

pub struct NoopSink;

#[async_trait]
impl AgentEventSink for NoopSink {
    async fn on_event(&self, _event: AgentEvent) {}
}

// ============================================================================
// 从 SinkConfig 构建 Sink 实例
// ============================================================================

use crate::agent::model::valobj::agent_config::SinkConfig;

/// 根据单个 SinkConfig 创建对应的 Sink 实例
/// config 中的参数用于定制 Sink 行为(如 broadcast 的 buffer 大小)
pub fn build_sink(cfg: &SinkConfig) -> Arc<dyn AgentEventSink> {
    let stype = cfg.sink_type();
    let config = cfg.config();

    match stype {
        "logging" => Arc::new(LoggingSink),
        "recording" => Arc::new(RecordingSink::new()),
        "broadcast" => {
            // 支持 config.buffer,默认 1024
            let buffer = config
                .get("buffer")
                .and_then(|v| v.as_u64())
                .unwrap_or(1024) as usize;
            Arc::new(BroadcastSink::new(buffer).0)
        }
        "noop" | "" => Arc::new(NoopSink),
        other => {
            tracing::warn!("未知 sink type '{}'，回退到 NoopSink", other);
            Arc::new(NoopSink)
        }
    }
}

/// 根据 SinkConfig 列表构建单个 Sink
/// 如果只有一个配置,直接返回;多个则组合成 CompositeSink
/// 空列表返回 NoopSink(无事件输出)
pub fn build_from_configs(configs: &[SinkConfig]) -> Arc<dyn AgentEventSink> {
    if configs.is_empty() {
        return Arc::new(NoopSink);
    }
    if configs.len() == 1 {
        return build_sink(&configs[0]);
    }
    let sinks: Vec<Arc<dyn AgentEventSink>> = configs.iter().map(build_sink).collect();
    Arc::new(CompositeSink::new(sinks))
}

// ============================================================================
// 辅助函数
// ============================================================================

/// 按字符安全截断(避免 UTF-8 中间截断 panic)
fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().take(max_chars).collect::<String>()
    }
}
