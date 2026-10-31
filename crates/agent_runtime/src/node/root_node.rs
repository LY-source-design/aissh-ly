//! RootNode — ReAct 责任链入口节点
//!
//! 职责：接收 ReActRequest + ReActContext，做必要的初始化，然后路由到下一个节点 AiCallNode。
//!
//! 初始化内容：
//! 1. 利用责任链多线程数据加载能力，并行从 SessionMemoryRepository 加载：
//!    - 历史记忆：最近 30 条结构化长期记忆（MemoryMessage → ContextMemory），写入 ctx.history_memory
//!    - 里程碑快照：全量里程碑，回填 milestone_tracker 内存（幂等，冷启动恢复）
//!    主线程等待 join 完成后再路由到下一节点。
//! 2. 写入会话元数据（首轮落归属+标题：取用户首个问题前缀截断；后续轮仅刷新活跃时间）。
//! 3. 把用户原信息（富化前）追加到 ctx.current_turn_messages，作为本轮首条 user 消息。

use std::sync::Arc;

use domain::agent::service::armory::runner::AgentEventStream;
use domain::agent::service::context::SessionMeta;
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;
use parking_lot::Mutex;

use crate::context::{mem_to_ctx, HistoryMessage, ReActContext};
use crate::request::ReActRequest;

/// 每会话加载的历史记忆条数上限
const HISTORY_MEMORY_LIMIT: usize = 30;

/// 会话标题最大字符数（按字符计，截断时不会切坏多字节字符）
const SESSION_TITLE_MAX_CHARS: usize = 30;

/// 取用户消息前缀作为会话标题（按字符截断，超长即截）
fn truncate_title(message: &str) -> String {
    let trimmed = message.trim();
    if trimmed.chars().count() <= SESSION_TITLE_MAX_CHARS {
        trimmed.to_string()
    } else {
        trimmed.chars().take(SESSION_TITLE_MAX_CHARS).collect()
    }
}

pub struct RootNode {
    registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
}

impl RootNode {
    pub fn new(
        registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
        default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ReActRequest, ReActContext, AgentEventStream> for RootNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>> {
        self.default.clone()
    }
}

impl StrategyMapper<ReActRequest, ReActContext, AgentEventStream> for RootNode {
    fn get(
        &self,
        _parameter: &ReActRequest,
        _context: &ReActContext,
    ) -> Option<Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>> {
        // 路由到 AiCallNode
        self.registry.get("aiCallNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ReActRequest, ReActContext, AgentEventStream> for RootNode {
    fn do_apply(&self, req: ReActRequest, mut ctx: ReActContext) -> AgentEventStream {
        tracing::info!(
            "[ReAct:RootNode] agent_id={} session_id={}",
            req.agent_id,
            req.session_id
        );

        // ===== 1. 多线程并行加载历史记忆 + 里程碑快照 + 写入会话元数据，主线程等待 =====
        let repo = ctx.memory_repo.clone();
        let tracker = ctx.milestone_tracker.clone();
        let sid = req.session_id.clone();
        let meta = SessionMeta {
            session_id: sid.clone(),
            user_id: req.user_id.clone(),
            agent_id: req.agent_id.clone(),
            title: truncate_title(&req.message),
            created_at: None,
            updated_at: None,
        };
        let (mem_res, snap_res, meta_res) = tokio::task::block_in_place(|| {
            let h = tokio::runtime::Handle::current();
            h.block_on(async {
                let mem_fut = repo.load_recent_messages(&sid, HISTORY_MEMORY_LIMIT);
                let snap_fut = repo.load_milestones(&sid);
                let meta_fut = repo.upsert_session_meta(&meta);
                futures::future::join3(mem_fut, snap_fut, meta_fut).await
            })
        });

        // ===== 1. 先建空历史列表，再尝试加载并加入 =====
        // 加载失败时保持空列表（语义上"没有历史"而非"加载出错"），供 AiCallNode 剪裁喂 rig
        ctx.history_memory = Vec::new();
        match mem_res {
            Ok(v) => ctx.history_memory.extend(v.iter().map(mem_to_ctx)),
            Err(e) => tracing::warn!(
                "[ReAct:RootNode] 加载历史记忆失败,session_id={}: {}",
                sid,
                e
            ),
        }

        // 里程碑快照 → 回填 tracker 内存（幂等：内存非空不动）
        if let Ok(snap) = snap_res {
            tracker.load_from_snapshot(&sid, snap);
        } else if let Err(e) = snap_res {
            tracing::warn!(
                "[ReAct:RootNode] 加载里程碑快照失败,session_id={}: {}",
                sid,
                e
            );
        }

        // 会话元数据写入失败不阻塞主流程，仅告警
        if let Err(e) = meta_res {
            tracing::warn!(
                "[ReAct:RootNode] 写入会话元数据失败,session_id={}: {}",
                sid,
                e
            );
        }

        // ===== 2. 先建空本轮消息列表，再记录用户原信息（富化前）=====
        let mut turn = Vec::new();
        turn.push(HistoryMessage {
            role: "user".into(),
            message: Some(req.message.clone()),
            tool_info: None,
            message_id: None,
        });
        ctx.current_turn_messages = Arc::new(Mutex::new(turn));

        // 路由到下一个节点（AiCallNode）
        self.router(req, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(RootNode, ReActRequest, ReActContext, AgentEventStream);
