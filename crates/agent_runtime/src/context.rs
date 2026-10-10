//! ReActContext — ReAct 责任链的动态上下文（D）
//!
//! 承载责任链各节点之间共享的可变状态：runner 引用、事件 sink、序列号、
//! 富化后消息、剪裁后历史、内部 stream 等等。
//! 每个节点 do_apply 都会接收并修改这个上下文。

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use domain::agent::service::armory::event::{AgentEventSink, EventSequence};
use domain::agent::service::armory::runner::{AgentEventStream, AgentRunner};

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
/// - `data_objects`：节点间任意 KV 透传扩展槽（按需使用）
pub struct ReActContext {
    pub runner: Arc<dyn AgentRunner + Send + Sync>,
    pub event_sink: Arc<dyn AgentEventSink>,
    pub event_sequence: Arc<EventSequence>,

    /// 富化后的最终消息（AiCallNode 写入，UserFeedbackNode 可读）
    pub enriched_message: Option<String>,
    /// 剪裁后的历史消息（AiCallNode 写入）
    pub pruned_history: Vec<String>,
    /// AiCallNode 从 runner.run_stream() 拿到的原始事件流
    pub inner_stream: Option<AgentEventStream>,
    /// 节点间扩展槽（弱类型）
    pub data_objects: HashMap<String, Arc<dyn Any + Send + Sync>>,
}

impl ReActContext {
    pub fn new(
        runner: Arc<dyn AgentRunner + Send + Sync>,
        event_sink: Arc<dyn AgentEventSink>,
        event_sequence: Arc<EventSequence>,
    ) -> Self {
        Self {
            runner,
            event_sink,
            event_sequence,
            enriched_message: None,
            pruned_history: Vec::new(),
            inner_stream: None,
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
