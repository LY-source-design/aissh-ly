//! SinkService — runtime 层事件下沉服务
//!
//! domain 的 EventAgent/WorkflowRunner 只产出 AgentEvent 流、不持有 sink；
//! 事件下沉统一收敛到本层：调用方把 runner.run_stream() 返回的事件流交给
//! SinkService.attach()，流经每个事件时分配序列号并逐层经 SinkHandle
//! 实现类处理后原样 yield —— "流经即下沉"。

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;

use domain::agent::service::armory::event::{AgentEvent, AgentEventSink, EventSequence};
use domain::agent::service::armory::runner::AgentEventStream;

/// 事件下沉处理接口（可插拔、层层扩展）
#[async_trait]
pub trait SinkHandle: Send + Sync {
    async fn handle(&self, event: &AgentEvent);
}

/// domain AgentEventSink → SinkHandle 适配器
/// 复用 domain 既有 LoggingSink / RecordingSink / BroadcastSink / CompositeSink
pub struct DomainSinkHandle {
    sink: Arc<dyn AgentEventSink>,
}

impl DomainSinkHandle {
    pub fn new(sink: Arc<dyn AgentEventSink>) -> Self {
        Self { sink }
    }
}

#[async_trait]
impl SinkHandle for DomainSinkHandle {
    async fn handle(&self, event: &AgentEvent) {
        self.sink.on_event(event.clone()).await;
    }
}

/// 事件下沉服务：SinkHandle 链 + 全局序列号生成器
pub struct SinkService {
    handles: Vec<Arc<dyn SinkHandle>>,
    seq: Arc<EventSequence>,
}

impl SinkService {
    pub fn new(handles: Vec<Arc<dyn SinkHandle>>, seq: Arc<EventSequence>) -> Self {
        Self { handles, seq }
    }

    /// 用 domain sink 快捷构造（单层 DomainSinkHandle）
    pub fn from_domain_sink(sink: Arc<dyn AgentEventSink>, seq: Arc<EventSequence>) -> Self {
        Self::new(vec![Arc::new(DomainSinkHandle::new(sink))], seq)
    }

    /// 空 service：仅透传不下沉（无 sink 场景）
    pub fn noop() -> Self {
        Self::new(Vec::new(), Arc::new(EventSequence::default()))
    }

    /// 包装事件流：流经即下沉。
    /// 每个事件先 `sequence = seq.next()`，再逐层经 handle 处理，最后原样 yield。
    pub fn attach(&self, stream: AgentEventStream) -> AgentEventStream {
        let handles = self.handles.clone();
        let seq = self.seq.clone();
        Box::pin(stream.then(move |mut ev| {
            let handles = handles.clone();
            let seq = seq.clone();
            async move {
                ev.sequence = seq.next();
                for h in &handles {
                    h.handle(&ev).await;
                }
                ev
            }
        }))
    }
}
