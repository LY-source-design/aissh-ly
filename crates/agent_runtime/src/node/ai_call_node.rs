//! AiCallNode — ReAct 责任链的第二节点
//!
//! 职责：
//! 1. 富化消息（调 ContextService::build_prompt_context）
//! 2. 清洗思考段 + 剪裁历史记忆（ctx.history_memory 经 strip_history_reasoning 清洗、
//!    mem_to_ctx 映射后 trim_history）→ 转化为 history 参数喂 EventAgent
//!    的 run_stream_with_history（显式 history bypass rig 原生记忆系统）
//! 2.5. runner 返回的事件流经 SinkService.attach()：流经每个事件时分配序列号并
//!     逐层下沉（"流经即下沉"），事件本体原样进入后续聚合/下发流程
//! 3. 流式片段按语义合并为本轮消息（merge_event_into_turn 累加成整条），
//!    追加到 current_turn_messages
//! 4. 路由到 UserFeedbackNode 做后处理
//! 5. 流结束后：利用本轮消息记录里程碑（detect_and_record_milestone），
//!    并持久化长期记忆（append_messages）+ 里程碑快照（save_milestones）

use std::sync::Arc;

use domain::agent::model::valobj::prompt_context::PromptContextVO;
use domain::agent::service::armory::event::{AgentEvent, AgentEventKind};
use domain::agent::service::armory::runner::AgentEventStream;
use domain::agent::service::context::{ContextMessage, EnrichContext, MemoryMessage, MileStoneEntry};
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;
use futures::channel::mpsc;
use futures::SinkExt;
use futures::StreamExt;

use crate::context::{hist_to_entry, hist_to_mem, mem_to_ctx, merge_event_into_turn, strip_history_reasoning, ReActContext, TRACE_ROLE};
use crate::request::ReActRequest;
use crate::sink::SinkService;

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

        // build_prompt_context 是 async，而 do_apply 是同步签名，故用 spawn+mpsc 桥接：
        // 在 task 内先富化 → 清洗思考段 → 剪裁历史 → 调 run_stream_with_history → 聚合本轮消息 →
        // 检测里程碑 → 持久化，事件通过 mpsc 推给下游。
        let (mut tx, rx) = mpsc::channel::<AgentEvent>(128);
        let runner = ctx.runner.clone();
        let context_service = ctx.context_service.clone();
        let memory_repo = ctx.memory_repo.clone();
        let user_id = req.user_id.clone();
        let session_id = req.session_id.clone();
        let terminal_session_id = req.terminal_session_id.clone();
        let raw_message = req.message.clone();
        // 本轮消息数组（RootNode 已注入用户原信息富化前）
        let current_turn = ctx.current_turn_messages.clone();
        // 历史记忆（RootNode 加载的结构化历史，MemoryMessage 原样形态含思考标记，
        // 喂模型前经 strip_history_reasoning 清洗 + mem_to_ctx 映射 + trim_history 剪裁）
        let history_memory = ctx.history_memory.clone();
        // 里程碑跟踪器（本轮 detect 写入，与 MileStoneProvider 共享）
        let tracker = ctx.milestone_tracker.clone();
        // 意图识别服务 + 本轮当前意图（分类在富化之前执行，保证
        // IntentContextProvider 经 tracker 读到当前意图注入 prompt）
        let intent_service = ctx.intent_service.clone();
        let current_intent = ctx.current_intent.clone();
        // 事件下沉服务（流经即下沉：序列号分配 + 逐层 sink 处理，事件本体不变）
        let sink_service = SinkService::from_domain_sink(
            ctx.event_sink.clone(),
            ctx.event_sequence.clone(),
        );

        tokio::spawn(async move {
            // ===== 0.5 意图分类（三层级联：缓存 → 规则 → LLM）=====
            // 必须在富化之前：分类结果经 tracker.update_context 写入，
            // IntentContextProvider 在 build_prompt_context 中读 tracker 注入 [用户意图]。
            // 未装配意图子系统（None）时整体跳过，不影响主流程。
            if let Some(svc) = &intent_service {
                let result = svc.classify(&session_id, &user_id, &raw_message).await;
                tracing::info!(
                    "[ReAct:AiCallNode] 意图分类完成: {} confidence={:.2}",
                    result.intent.label(),
                    result.confidence
                );
                *current_intent.lock() = Some(result);
            }

            // ===== 1. 富化消息 =====
            let pctx = EnrichContext {
                user_id: user_id.clone(),
                session_id: session_id.clone(),
                terminal_session_id: terminal_session_id.clone(),
            };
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

            // ===== 2. 模型口径清洗 + 剪裁历史记忆 → 喂 EventAgent 带 history 的 run =====
            // 设计原则：思考过程只落库展示。喂模型前先剥离 assistant 正文的思考段
            // （纯思考行丢弃，strip_history_reasoning），再做 MemoryMessage →
            // ContextMessage 结构映射（mem_to_ctx），最后 trim_history 在 token 预算内
            // 剪裁，以 ContextMessage 形态传入 run_stream_with_history（EventAgent 内部
            // 映射为 rig::completion::Message 并经 .history() bypass rig 原生记忆系统）
            let model_history = strip_history_reasoning(&history_memory);
            let ctx_history: Vec<ContextMessage> = model_history.iter().map(mem_to_ctx).collect();
            let trimmed = context_service.trim_history(&ctx_history, 0);
            // 流经即下沉：attach 后每个事件先分配序列号、逐层经 sink 处理，再原样进入聚合
            let mut stream = sink_service.attach(runner.run_stream_with_history(
                &user_id,
                &session_id,
                terminal_session_id.as_deref(),
                final_message,
                &trimmed,
            ));

            // ===== 3. 流式片段聚合成整条消息（同一条回复只落 1 行）=====
            while let Some(ev) = stream.next().await {
                {
                    let mut guard = current_turn.lock();
                    merge_event_into_turn(&mut guard, &ev);
                }
                // ===== 3.5 反馈回路：工具结果回报意图分类 =====
                // 失败（空结果或命中走偏标记）且原意图置信度 < 0.7 时，
                // 用候选意图递补（conf*0.8）或降级 UNKNOWN（仅一次，防连锁）。
                // 注意：parking_lot guard 不跨 await 持有，先克隆再调异步反馈。
                if matches!(ev.kind, AgentEventKind::ToolResult) {
                    if let Some(svc) = &intent_service {
                        let tool_result = ev.output.as_deref().or(ev.content.as_deref());
                        let current = { current_intent.lock().clone() };
                        if let Some(current) = current {
                            if let Some(reclassified) = svc
                                .report_feedback(&session_id, &current, tool_result)
                                .await
                            {
                                *current_intent.lock() = Some(reclassified);
                            }
                        }
                    }
                }
                if tx.send(ev).await.is_err() {
                    return; // 上层已 drop，中止
                }
            }

            // ===== 4. 利用本轮消息记录里程碑 =====
            // trace 展示行（子代理事件 JSON）不参与里程碑检测，保持既有口径
            let entries: Vec<MileStoneEntry> = {
                let guard = current_turn.lock();
                guard
                    .iter()
                    .filter(|h| h.role != TRACE_ROLE)
                    .map(hist_to_entry)
                    .collect()
            };
            let _ = tracker.detect_and_record_milestone(&session_id, &entries);

            // ===== 5. 持久化：长期记忆 + 里程碑快照 =====
            // a) 本轮消息（用户原信息 + ai 回复含工具调用）追加到长期记忆
            let mem_msgs: Vec<MemoryMessage> = {
                let guard = current_turn.lock();
                guard.iter().map(hist_to_mem).collect()
            };
            if let Err(e) = memory_repo.append_messages(&session_id, &mem_msgs).await {
                tracing::warn!(
                    "[ReAct:AiCallNode] 持久化长期记忆失败,session_id={}: {}",
                    session_id,
                    e
                );
            }
            // b) 当前里程碑全量快照覆盖
            let stones = tracker.get_milestones(&session_id);
            if let Err(e) = memory_repo.save_milestones(&session_id, &stones).await {
                tracing::warn!(
                    "[ReAct:AiCallNode] 持久化里程碑快照失败,session_id={}: {}",
                    session_id,
                    e
                );
            }
        });

        // 把 mpsc Receiver 包装为 AgentEventStream 注入 ctx.inner_stream
        ctx.inner_stream = Some(Box::pin(rx));

        // ===== 6. 路由到 UserFeedbackNode（后处理 + 最终返回）=====
        self.router(req, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AiCallNode, ReActRequest, ReActContext, AgentEventStream);
