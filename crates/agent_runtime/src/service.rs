//! AIAgentReActService — agent_runtime 的对外服务门面
//!
//! 介于 domain 和 trigger 之间：
//! - 持有 domain 的 AgentRegistry 引用
//! - 内部维护一条 ReAct 责任链（RootNode → AiCallNode → UserFeedbackNode）
//! - 对外两个入口方法：
//!   - chat()：非流式，直接调 runner.run()，不走责任链
//!   - chat_stream()：流式，走责任链编排（富化/剪裁/后处理留白）

use std::sync::Arc;

use domain::agent::service::armory::event::{AgentEvent, AgentEventKind, AgentEventSink, EventSequence, NoopSink};
use domain::agent::service::armory::runner::AgentEventStream;
use domain::agent::service::context::{ContextService, MileStoneTracker, SessionMemoryRepository};
use domain::agent::AgentRegistry;
use domain::framework::chain_of_responsibility::{NodeRegistry, StrategyRouter, panic_handler};
use futures::channel::mpsc;
use futures::SinkExt;

use crate::context::ReActContext;
use crate::node::ai_call_node::AiCallNode;
use crate::node::root_node::RootNode;
use crate::node::user_feedback_node::UserFeedbackNode;
use crate::request::ReActRequest;

/// ReAct 责任链服务
///
/// 持有：
/// - `agent_registry`：domain 的 AgentRegistry，chat/chat_stream 从中查 runner
/// - `node_registry`：ReAct 责任链节点注册表
/// - `root`：责任链入口（RootNode）
pub struct AIAgentReActService {
    agent_registry: Arc<AgentRegistry>,
    /// domain 业务层上下文处理服务（注入 ReActContext，供 AiCallNode 调用）
    context_service: Arc<ContextService>,
    /// 里程碑跟踪器单例（注入 ReActContext，AiCallNode 每轮 detect 写入；
    /// 与 MileStoneProvider 共享同一实例）
    milestone_tracker: Arc<MileStoneTracker>,
    /// 长期记忆 + 里程碑快照仓储（注入 ReActContext.memory_repo，
    /// RootNode 加载 / AiCallNode 持久化 / MileStoneProvider 兜底共用）
    memory_repo: Arc<dyn SessionMemoryRepository>,
    #[allow(unused)]
    node_registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    root: Arc<dyn StrategyRouter<ReActRequest, ReActContext, AgentEventStream>>,
}

impl AIAgentReActService {
    pub fn new(
        agent_registry: Arc<AgentRegistry>,
        context_service: Arc<ContextService>,
        milestone_tracker: Arc<MileStoneTracker>,
        memory_repo: Arc<dyn SessionMemoryRepository>,
    ) -> Self {
        let node_registry = Arc::new(NodeRegistry::<
            ReActRequest,
            ReActContext,
            AgentEventStream,
        >::new());

        // 中间节点 default 用 panic_handler（不应走到）
        let panic_default = panic_handler::<ReActRequest, ReActContext, AgentEventStream>();

        let root = Arc::new(RootNode::new(node_registry.clone(), panic_default.clone()));
        let ai_call = Arc::new(AiCallNode::new(node_registry.clone(), panic_default.clone()));
        let user_feedback = Arc::new(UserFeedbackNode::new(node_registry.clone(), panic_default));

        node_registry.register_dyn("rootNode", root.clone());
        node_registry.register_dyn("aiCallNode", ai_call);
        node_registry.register_dyn("userFeedbackNode", user_feedback);

        Self {
            agent_registry,
            context_service,
            milestone_tracker,
            memory_repo,
            node_registry,
            root,
        }
    }

    /// 非流式对话：直接调 domain runner.run()，不走责任链
    pub async fn chat(&self, req: ReActRequest) -> anyhow::Result<String> {
        let vo = self
            .agent_registry
            .get(&req.agent_id)
            .ok_or_else(|| anyhow::anyhow!("agent '{}' 未注册", req.agent_id))?;

        vo.runner
            .run(&req.user_id, &req.session_id, req.terminal_session_id.as_deref(), req.message)
            .await
    }

    /// 流式对话：走责任链 → RootNode → AiCallNode → UserFeedbackNode
    pub fn chat_stream(&self, req: ReActRequest) -> AgentEventStream {
        // 找不到 agent → 返回一个只发 Error 事件的 stream（参考 EventAgent spawn+mpsc）
        let vo = match self.agent_registry.get(&req.agent_id) {
            Some(vo) => vo,
            None => return Self::error_stream(req.agent_id, req.user_id, req.session_id),
        };

        // 构造责任链上下文（NoopSink 占位，后处理节点真正消费的是 inner_stream；
        //  domain 侧的 sink 行为由 runner 内部自己处理）
        let ctx = ReActContext::new(
            vo.runner,
            Arc::new(NoopSink) as Arc<dyn AgentEventSink>,
            Arc::new(EventSequence::default()),
            self.context_service.clone(),
            self.milestone_tracker.clone(),
            self.memory_repo.clone(),
        );

        self.root.router(req, ctx)
    }

    /// 未注册 agent 的错误流（spawn task 推一个 Error 事件后 close）
    fn error_stream(agent_id: String, user_id: String, session_id: String) -> AgentEventStream {
        let (mut tx, rx) = mpsc::channel::<AgentEvent>(1);
        tokio::spawn(async move {
            let mut err = AgentEvent::new(
                AgentEventKind::Error,
                &agent_id,
                &user_id,
                &session_id,
                0,
            );
            err.error = Some(format!("agent '{}' 未注册", agent_id));
            let _ = tx.send(err).await;
        });
        Box::pin(rx)
    }
}
