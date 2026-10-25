//! armory/event — Agent 执行事件通道

pub mod types;
pub mod sinks;
pub mod agent_decorator;

pub use types::{AgentEvent, AgentEventKind, AgentKind, EventSequence};
pub use sinks::{AgentEventSink, BroadcastSink, CompositeSink, LoggingSink, NoopSink, RecordingSink, build_from_configs};
pub use agent_decorator::EventAgent;
