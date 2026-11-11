//! AIAgentReActService — agent_runtime 的对外服务门面
//!
//! 介于 domain 和 trigger 之间：
//! - 持有 domain 的 AgentRegistry 引用
//! - 内部维护一条 ReAct 责任链（RootNode → AiCallNode → SessionHandleNode → UserFeedbackNode；
//!   异常终止时 SessionHandleNode 收尾 task 内经 NodeRegistry 真实调用 ErrorNode）
//! - 对外两个入口方法：
//!   - chat()：非流式，直接调 runner.run()，不走责任链
//!   - chat_stream()：流式，走责任链编排（富化/剪裁/流式消费/收尾持久化/异常处理）

use std::sync::Arc;

use domain::agent::service::armory::event::{AgentEvent, AgentEventKind};
use domain::agent::service::armory::runner::AgentEventStream;
use domain::agent::service::context::{ContextService, MileStoneTracker, SessionMemoryRepository};
use domain::agent::service::intent::IntentService;
use domain::agent::service::memory::longmemory::LongMemoryService;
use domain::agent::{AgentRegistry, SessionMemoryMessage, SessionMeta};
use domain::framework::chain_of_responsibility::{
    NodeRegistry, StrategyHandler, StrategyRouter, panic_handler,
};
use futures::channel::mpsc;
use futures::SinkExt;

use crate::context::ReActContext;
use crate::node::ai_call_node::AiCallNode;
use crate::node::error_node::ErrorNode;
use crate::node::root_node::RootNode;
use crate::node::session_handle_node::SessionHandleNode;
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
    /// 意图识别服务（注入 ReActContext.intent_service，AiCallNode 富化前分类 +
    /// 工具结果反馈回路共用；None 表示未装配意图子系统）
    intent_service: Option<Arc<IntentService>>,
    /// 长期记忆服务（注入 ReActContext，SessionHandleNode 收尾期触发提取；
    /// 召回由 ContextService 中的 LongMemoryContextProvider 负责）
    long_memory_service: Option<Arc<LongMemoryService>>,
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
        intent_service: Option<Arc<IntentService>>,
        long_memory_service: Option<Arc<LongMemoryService>>,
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
        let session_handle = Arc::new(SessionHandleNode::new(node_registry.clone(), panic_default.clone()));
        let error = Arc::new(ErrorNode::new(node_registry.clone(), panic_default));
        let user_feedback = Arc::new(UserFeedbackNode::new(
            node_registry.clone(),
            panic_handler::<ReActRequest, ReActContext, AgentEventStream>(),
        ));

        node_registry.register_dyn("rootNode", root.clone());
        node_registry.register_dyn("aiCallNode", ai_call);
        node_registry.register_dyn("sessionHandleNode", session_handle);
        node_registry.register_dyn("errorNode", error);
        node_registry.register_dyn("userFeedbackNode", user_feedback);

        Self {
            agent_registry,
            context_service,
            milestone_tracker,
            memory_repo,
            intent_service,
            long_memory_service,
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

    /// 查询指定会话的历史记忆消息（时间正序，最多 limit 条）
    ///
    /// 只读入口：由 trigger 层历史会话查询接口调用，直接透传 domain 仓储的
    /// `load_recent_messages`，不改动任何写入逻辑。
    pub async fn query_session_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<SessionMemoryMessage>> {
        self.memory_repo.load_recent_messages(session_id, limit).await
    }

    /// 查询指定会话的**展示用**历史消息（含子代理 trace 行，时间正序）
    ///
    /// 供 trigger 层"历史会话消息"接口使用：trace 行携带子代理事件 JSON，
    /// 客户端据此回放派发卡/子分组/嵌套工具卡；模型上下文走
    /// [`Self::query_session_messages`]（不含 trace 行）。
    pub async fn query_session_display_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<SessionMemoryMessage>> {
        self.memory_repo
            .load_display_messages(session_id, limit)
            .await
    }

    /// 查询某用户的所有会话元数据（按最近活跃时间倒序）
    ///
    /// 只读入口：供 trigger 层"会话列表"接口调用，透传 domain 仓储的
    /// `list_sessions_by_user`。
    pub async fn list_sessions_by_user(
        &self,
        user_id: &str,
    ) -> anyhow::Result<Vec<SessionMeta>> {
        self.memory_repo.list_sessions_by_user(user_id).await
    }

    /// 流式对话：走责任链 → RootNode → AiCallNode → SessionHandleNode → UserFeedbackNode
    /// （异常终止时 SessionHandleNode 收尾 task 内经 NodeRegistry 真实调用 ErrorNode）
    pub fn chat_stream(&self, req: ReActRequest) -> AgentEventStream {
        // 找不到 agent → 返回一个只发 Error 事件的 stream（参考 EventAgent spawn+mpsc）
        let vo = match self.agent_registry.get(&req.agent_id) {
            Some(vo) => vo,
            None => return Self::error_stream(req.agent_id, req.user_id, req.session_id),
        };

        // 构造责任链上下文（sink/seq 由装配期经 VO 透传：yml module.sinks 构建，
        //  在 AiCallNode 经 SinkService 对流经事件统一下沉）
        let ctx = ReActContext::new(
            vo.runner,
            vo.event_sink.clone(),
            vo.event_sequence.clone(),
            self.context_service.clone(),
            self.milestone_tracker.clone(),
            self.memory_repo.clone(),
            self.intent_service.clone(),
        )
        .with_long_memory(
            self.long_memory_service.clone(),
            req.terminal_session_id.clone(),
        );

        // 必须经 StrategyHandler::apply 进入责任链：
        // RootNode 用 impl_strategy_handler_for_multi_thread_router! 宏生成
        // StrategyHandler::apply（= multi_thread + do_apply），其 do_apply 负责
        // 加载历史记忆、记录 user 原消息，再 router 到 AiCallNode。
        // 若走 StrategyRouter::router/apply，会直接跳到下一个节点，
        // 导致 RootNode 的初始化被整体跳过（user 消息不落库、历史不加载）。
        StrategyHandler::apply(&*self.root, req, ctx)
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
