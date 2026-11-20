// valobj::agent_register：装配结果值对象
// 对应 Java 端 AiAgentRegisterVO
// Java 持有 InMemoryRunner，Rust 持有 Arc<dyn AgentRunner>

use std::sync::Arc;

use crate::agent::service::armory::event::{AgentEventSink, EventSequence};
use crate::agent::service::armory::runner::AgentRunner;

/// Agent 注册值对象（装配完成后注册到 factory 的 registered 表）
#[derive(Clone)]
pub struct AiAgentRegisterVO {
    /// agent 应用名称
    pub app_name: String,
    /// agent 名称
    pub agent_name: String,
    /// agent 的 id
    pub agent_id: String,
    /// agent 的描述
    pub agent_desc: String,
    /// agent 的执行器（对应 Java InMemoryRunner）
    pub runner: Arc<dyn AgentRunner + Send + Sync>,
    /// 事件下沉 sink（来自 yml module.sinks,透传给 runtime 层 SinkService 消费侧）
    pub event_sink: Arc<dyn AgentEventSink>,
    /// 全局事件序列号分配器（runtime 层 SinkService 消费侧逐事件分配）
    pub event_sequence: Arc<EventSequence>,
}
