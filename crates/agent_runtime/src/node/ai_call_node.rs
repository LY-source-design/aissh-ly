//! AiCallNode — ReAct 责任链的第二节点
//!
//! 职责：
//! 1. 富化消息（调 ContextService::build_prompt_context）
//! 2. 剪裁历史消息（留白，暂未实现）
//! 3. 调用 domain 业务层 runner.run_stream()，把返回的 stream 注入 ctx.inner_stream
//! 4. 路由到 UserFeedbackNode 做后处理

use std::sync::Arc;

use domain::agent::model::valobj::prompt_context::PromptContextVO;
use domain::agent::service::armory::event::{AgentEvent, AgentEventKind};
use domain::agent::service::armory::runner::AgentEventStream;
use domain::agent::service::context::{EnrichContext, MileStoneEntry};
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;
use futures::channel::mpsc;
use futures::SinkExt;
use futures::StreamExt;

use crate::context::ReActContext;
use crate::request::ReActRequest;

pub struct AiCallNode {
    registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
}

impl AiCallNode {
    pub fn new(
        registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
        default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ReActRequest, ReActContext, AgentEventStream> for AiCallNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>> {
        self.default.clone()
    }
}

impl StrategyMapper<ReActRequest, ReActContext, AgentEventStream> for AiCallNode {
    fn get(
        &self,
        _parameter: &ReActRequest,
        _context: &ReActContext,
    ) -> Option<Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>> {
        // 路由到 UserFeedbackNode
        self.registry.get("userFeedbackNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ReActRequest, ReActContext, AgentEventStream> for AiCallNode {
    fn do_apply(&self, req: ReActRequest, mut ctx: ReActContext) -> AgentEventStream {
        tracing::info!(
            "[ReAct:AiCallNode] agent_id={} session_id={}",
            req.agent_id,
            req.session_id
        );

        // ===== 1. 富化消息（调 domain ContextService::build_prompt_context）=====
        // build_prompt_context 是 async，而 do_apply 是同步签名，故用 spawn+mpsc 桥接：
        // 在 task 内先调 build_prompt_context 得到 PromptContextVO，取 .prompt 作为最终消息，
        // 再调 runner.run_stream，把事件通过 mpsc 推给下游。
        let (mut tx, rx) = mpsc::channel::<AgentEvent>(128);
        let runner = ctx.runner.clone();
        let context_service = ctx.context_service.clone();
        let user_id = req.user_id.clone();
        let session_id = req.session_id.clone();
        let terminal_session_id = req.terminal_session_id.clone();
        let raw_message = req.message.clone();
        // 克隆 history_message 的 Arc，供 spawn task 内追加每个流式片段聚合而成的整体消息
        let history_message = ctx.history_message.clone();
        // 克隆 milestone_tracker 的 Arc，供 spawn task 内本轮结束后调 detect 写入里程碑
        let tracker = ctx.milestone_tracker.clone();

        tokio::spawn(async move {
            // 先把用户原始消息（未富化）追加到历史消息数组，
            // 作为本次对话的 user 角色记录，后续流式片段依次接在后面
            {
                let mut guard = history_message.lock();
                guard.push(crate::context::HistoryMessage {
                    role: "user".into(),
                    message: Some(raw_message.clone()),
                    tool_info: None,
                });
            }

            // 本轮会话检测输入：先放入 user 消息，后续每个流式片段按 kind 映射追加
            let mut entries: Vec<MileStoneEntry> = vec![MileStoneEntry {
                role: "user".into(),
                message: Some(raw_message.clone()),
                ..Default::default()
            }];

            let pctx = EnrichContext {
                user_id: user_id.clone(),
                session_id: session_id.clone(),
                terminal_session_id: terminal_session_id.clone(),
            };
            // 调 domain 上下文服务：按 order 降序执行所有 provider 富化，
            // 返回 PromptContextVO，当前取 .prompt 作为最终消息
            let final_vo = context_service
                .build_prompt_context(&raw_message, &pctx)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(
                        "[ReAct:AiCallNode] build_prompt_context 失败,回退原消息: {}",
                        e
                    );
                    PromptContextVO::new(raw_message.clone())
                });
            let final_message = final_vo.prompt;

            tracing::info!(
                "[ReAct:AiCallNode] 富化完成,最终消息:\n{}",
                final_message
            );

            // ===== 2. 剪裁历史消息（留白）=====
            // 剪裁逻辑：从持久化存储加载会话历史，按 token 上限/相关性筛选，
            // 写入 ctx.pruned_history（Vec<String>）。
            // 当前留空，由 domain 层自行管理历史（runner 内部维护）。

            // ===== 3. 调用 domain 业务层 run_stream =====
            // 每个流式片段（AgentEvent）先聚合成 HistoryMessage 整体
            // （role + message + tool_info：参数和结果），追加到 ctx.history_message，
            // 再通过 mpsc 转发给下游节点。
            let mut stream = runner.run_stream(
                &user_id,
                &session_id,
                terminal_session_id.as_deref(),
                final_message,
            );
            while let Some(ev) = stream.next().await {
                // 把当前流式片段聚合成历史消息整体并追加到数组
                let hm = crate::context::HistoryMessage::from(&ev);
                {
                    let mut guard = history_message.lock();
                    guard.push(hm);
                }
                // 按 kind 映射为里程碑检测输入
                if let Some(e) = entry_from_event(&ev) {
                    entries.push(e);
                }
                if tx.send(ev).await.is_err() {
                    return;
                }
            }

            // 本轮对话结束：检测并记录里程碑（写入 tracker，供下一轮 MileStoneProvider 注入 prompt）
            let _ = tracker.detect_and_record_milestone(&session_id, &entries);
        });

        // 把 mpsc Receiver 包装为 AgentEventStream 注入 ctx.inner_stream
        ctx.inner_stream = Some(Box::pin(rx));

        // ===== 4. 路由到 UserFeedbackNode（后处理 + 最终返回）=====
        self.router(req, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AiCallNode, ReActRequest, ReActContext, AgentEventStream);

/// 把单个 AgentEvent 流式片段映射为里程碑检测输入（MileStoneEntry）
///
/// 映射规则与 HistoryMessage::from 一致：
/// - StreamChunk → role=assistant, message=content
/// - ToolCall    → role=assistant, tool_name+tool_args
/// - ToolResult  → role=tool, tool_name+tool_result(output)
/// - StepComplete→ role=assistant, message=output
/// - Error       → role=assistant, message=error（rules 中按工具错误关键词检测）
/// - 其他类型 → None（不入检测输入）
fn entry_from_event(ev: &AgentEvent) -> Option<MileStoneEntry> {
    match ev.kind {
        AgentEventKind::StreamChunk => Some(MileStoneEntry {
            role: "assistant".into(),
            message: ev.content.clone(),
            ..Default::default()
        }),
        AgentEventKind::ToolCall => Some(MileStoneEntry {
            role: "assistant".into(),
            tool_name: ev.tool_name.clone(),
            tool_args: ev.tool_args.clone(),
            ..Default::default()
        }),
        AgentEventKind::ToolResult => Some(MileStoneEntry {
            role: "tool".into(),
            tool_name: ev.tool_name.clone(),
            tool_result: ev.output.clone(),
            ..Default::default()
        }),
        AgentEventKind::StepComplete => Some(MileStoneEntry {
            role: "assistant".into(),
            message: ev.output.clone(),
            ..Default::default()
        }),
        AgentEventKind::Error => Some(MileStoneEntry {
            role: "assistant".into(),
            message: ev.error.clone(),
            ..Default::default()
        }),
        _ => None,
    }
}
