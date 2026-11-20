//! SessionHandleNode — ReAct 责任链的第三节点
//!
//! 职责（流式消费 + 收尾持久化 + 异常分支）：
//! 1. 从 ctx.inner_stream 取出 AiCallNode 准备好的事件流，逐个消费：
//!    - 空闲超时包裹每个 next（时长内无任何事件即判异常终止）；
//!    - 事件按语义合并进本轮消息（merge_event_into_turn）；
//!    - 根级 Error 事件打上游错误标记（子代理 Error 不打标）；
//!    - 工具结果回报意图分类（反馈回路，自 AiCallNode 迁移）；
//!    - 转发下游；tx.send 失败即前端已断开，打客户端断开标记并中止；
//! 2. 收尾（正常/异常都执行）：里程碑检测 → 异常时追加 system 错误行
//!    （方案C）→ 持久化长期记忆 + 里程碑快照；
//! 3. 分支：异常标记存在 → 经 NodeRegistry 真实调用 ErrorNode（处理流程留白），
//!    其产出事件前转进客户端通道。
//!
//! 同步链形状不变（Root → AiCall → SessionHandle → UserFeedback）：router 是同步的，
//! 而异常标记只能在流式消费期间异步产生，故异常分支落地为收尾 task 内的条件分支。

use std::sync::Arc;
use std::time::Duration;

use domain::agent::service::armory::event::{AgentEvent, AgentEventKind, AgentKind};
use domain::agent::service::armory::runner::AgentEventStream;
use domain::agent::service::context::{MileStoneEntry, SessionMemoryMessage};
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;
use futures::channel::mpsc;
use futures::SinkExt;
use futures::StreamExt;

use crate::context::{
    hist_to_entry, hist_to_mem, merge_event_into_turn, AbnormalTermination, HistoryMessage,
    ReActContext, TRACE_ROLE,
};
use crate::request::ReActRequest;

/// 流空闲超时：时长内无任何事件（含工具执行间隙）即判异常终止。
/// 工具执行（sshExecute marker 等待、子代理派发）期间无事件属正常，故默认放宽到 5 分钟；
/// 可用环境变量 AISSH_STREAM_IDLE_TIMEOUT_SECS 覆盖。
const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 300;

/// 解析流空闲超时时长（env 覆盖，解析失败回落默认值）
fn idle_timeout() -> Duration {
    let secs = std::env::var("AISSH_STREAM_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

pub struct SessionHandleNode {
    registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
    default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
}

impl SessionHandleNode {
    pub fn new(
        registry: Arc<NodeRegistry<ReActRequest, ReActContext, AgentEventStream>>,
        default: Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ReActRequest, ReActContext, AgentEventStream> for SessionHandleNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>> {
        self.default.clone()
    }
}

impl StrategyMapper<ReActRequest, ReActContext, AgentEventStream> for SessionHandleNode {
    fn get(
        &self,
        _parameter: &ReActRequest,
        _context: &ReActContext,
    ) -> Option<Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>> {
        // 同步链固定走向 UserFeedbackNode；异常分支在收尾 task 内
        // （router 同步执行完毕时异常标记尚未产生，无法在此路由）
        self.registry.get("userFeedbackNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ReActRequest, ReActContext, AgentEventStream> for SessionHandleNode {
    fn do_apply(&self, req: ReActRequest, mut ctx: ReActContext) -> AgentEventStream {
        tracing::info!(
            "[ReAct:SessionHandleNode] agent_id={} session_id={}",
            req.agent_id,
            req.session_id
        );

        let inner = ctx.inner_stream.take().unwrap_or_else(|| {
            // 兜底：AiCallNode 未注入 stream，返回空 stream
            Box::pin(futures::stream::empty::<AgentEvent>())
        });

        // ===== 克隆 task 所需 =====
        let memory_repo = ctx.memory_repo.clone();
        let tracker = ctx.milestone_tracker.clone();
        let intent_service = ctx.intent_service.clone();
        let current_intent = ctx.current_intent.clone();
        let current_turn = ctx.current_turn_messages.clone();
        let abnormal_termination = ctx.abnormal_termination.clone();
        let long_memory_service = ctx.long_memory_service.clone();
        let terminal_session_id = ctx.terminal_session_id.clone();
        let registry = self.registry.clone();
        // ErrorNode 重建 ctx 所需（克隆 Arc）
        let runner = ctx.runner.clone();
        let event_sink = ctx.event_sink.clone();
        let event_sequence = ctx.event_sequence.clone();
        let context_service = ctx.context_service.clone();
        // 收尾 task 需要 req 的会话标识 + ErrorNode 真实调用；router 用原 req
        let req_task = req.clone();
        let session_id = req.session_id.clone();

        let (mut tx, rx) = mpsc::channel::<AgentEvent>(128);
        tokio::spawn(async move {
            // ===== 1. 流式循环 + 异常检测（空闲超时包裹每个 next）=====
            let idle_timeout = idle_timeout();
            let idle_secs = idle_timeout.as_secs();
            // 首个异常原因优先（先写者赢，防连锁覆盖）
            let mark_abnormal = |t: AbnormalTermination| {
                let mut guard = abnormal_termination.lock();
                if guard.is_none() {
                    *guard = Some(t);
                }
            };
            let mut stream = inner;
            loop {
                match tokio::time::timeout(idle_timeout, stream.next()).await {
                    Err(_elapsed) => {
                        // 流空闲超时：工具执行间隙无事件属正常，故阈值放宽（见常量注释）
                        tracing::warn!(
                            "[ReAct:SessionHandleNode] 流空闲超时,session_id={}: {} 秒无事件",
                            session_id,
                            idle_secs
                        );
                        mark_abnormal(AbnormalTermination::StreamIdleTimeout { idle_secs });
                        break;
                    }
                    Ok(None) => break, // 流自然结束
                    Ok(Some(ev)) => {
                        {
                            let mut guard = current_turn.lock();
                            merge_event_into_turn(&mut guard, &ev);
                        }
                        // 根级 Error 事件 → 打上游错误标记（子代理 Error 不打标，
                        // 保持"子代理错误不中断根流"的现有语义）
                        if matches!(ev.kind, AgentEventKind::Error) && ev.agent_kind != AgentKind::Sub
                        {
                            mark_abnormal(AbnormalTermination::UpstreamStreamError {
                                error: ev.error.clone().unwrap_or_else(|| "unknown".into()),
                            });
                        }
                        // ===== 反馈回路：工具结果回报意图分类（自 AiCallNode 迁移）=====
                        // 失败（空结果或命中走偏标记）且原意图置信度 < 0.7 时，
                        // 用候选意图递补（conf*0.8）或降级 UNKNOWN（仅一次，防连锁）。
                        // 注意：parking_lot guard 不跨 await 持有，先克隆再调异步反馈。
                        if matches!(ev.kind, AgentEventKind::ToolResult)
                            && let Some(svc) = &intent_service
                        {
                            let tool_result = ev.output.as_deref().or(ev.content.as_deref());
                            let current = { current_intent.lock().clone() };
                            if let Some(current) = current
                                && let Some(reclassified) = svc
                                    .report_feedback(&session_id, &current, tool_result)
                                    .await
                            {
                                *current_intent.lock() = Some(reclassified);
                            }
                        }
                        // 前端断开检测：tx.send 失败即客户端已不在
                        if tx.send(ev).await.is_err() {
                            tracing::info!(
                                "[ReAct:SessionHandleNode] 客户端断开,session_id={}",
                                session_id
                            );
                            mark_abnormal(AbnormalTermination::ClientDisconnected);
                            break;
                        }
                    }
                }
            }

            // ===== 2. 收尾：里程碑 + 持久化（正常/异常都执行）=====
            // a) 里程碑检测（在本轮 system 行追加之前执行，entries 仍过滤 trace，口径不变）
            let entries: Vec<MileStoneEntry> = {
                let guard = current_turn.lock();
                guard
                    .iter()
                    .filter(|h| h.role != TRACE_ROLE && h.role != "system")
                    .map(hist_to_entry)
                    .collect()
            };
            let _ = tracker.detect_and_record_milestone(&session_id, &entries);

            // b) 异常标记存在 → 向 current_turn 追加一条 system 错误行（方案C：
            //    错误记录作为对话时间线的一等公民，经历史通道进入模型下一轮上下文）
            let flag = abnormal_termination.lock().clone();
            if let Some(t) = &flag {
                let mut guard = current_turn.lock();
                guard.push(HistoryMessage {
                    role: "system".into(),
                    message: Some(t.memory_row_text()),
                    tool_info: None,
                    message_id: None,
                });
            }

            // c) 持久化：长期记忆 + 里程碑快照（失败仅 warn，同既有口径）
            let mem_msgs: Vec<SessionMemoryMessage> = {
                let guard = current_turn.lock();
                guard.iter().map(hist_to_mem).collect()
            };
            if let Err(e) = memory_repo.append_messages(&session_id, &mem_msgs).await {
                tracing::warn!(
                    "[ReAct:SessionHandleNode] 持久化长期记忆失败,session_id={}: {}",
                    session_id,
                    e
                );
            } else if let Some(svc) = &long_memory_service {
                // d) 长期记忆触发（APPEND 成功后；失败仅 warn，绝不影响主链路）
                let user_msg = current_turn
                    .lock()
                    .iter()
                    .find(|h| h.role == "user")
                    .and_then(|h| h.message.clone())
                    .unwrap_or_default();
                if !user_msg.is_empty() {
                    svc.trigger_evaluator()
                        .evaluate(
                            &user_msg,
                            &session_id,
                            &req_task.user_id,
                            terminal_session_id.as_deref(),
                        )
                        .await;
                }
            }
            let stones = tracker.get_milestones(&session_id);
            if let Err(e) = memory_repo.save_milestones(&session_id, &stones).await {
                tracing::warn!(
                    "[ReAct:SessionHandleNode] 持久化里程碑快照失败,session_id={}: {}",
                    session_id,
                    e
                );
            }

            // ===== 3. 分支：异常 → 经 NodeRegistry 真实调用 ErrorNode（处理流程留白）=====
            if let Some(t) = flag {
                if let Some(err_node) = registry
                    .get("errorNode")
                    .map(|r| r as Arc<dyn StrategyHandler<ReActRequest, ReActContext, AgentEventStream>>)
                {
                    // 重建最小 ctx（各字段均为克隆的 Arc）+ 注入同一异常标记单元格，
                    // 否则 ErrorNode 读到空标记
                    let err_ctx = ReActContext::new(
                        runner,
                        event_sink,
                        event_sequence,
                        context_service,
                        tracker,
                        memory_repo,
                        intent_service,
                    )
                    .with_abnormal_termination(abnormal_termination.clone());
                    // 真实调用：走 StrategyHandler::apply（= multi_thread + do_apply）。
                    // 不能走 router()：ErrorNode 的 get 返回 None 会落到 panic_handler。
                    let err_stream = StrategyHandler::apply(&*err_node, req_task, err_ctx);
                    // 前转 ErrorNode 产出的事件（客户端已不在时发送自然失败，无害）
                    let mut err_stream = err_stream;
                    while let Some(ev) = err_stream.next().await {
                        if tx.send(ev).await.is_err() {
                            break;
                        }
                    }
                } else {
                    tracing::warn!(
                        "[ReAct:SessionHandleNode] errorNode 未注册,session_id={}, 异常原因: {}",
                        session_id,
                        t.reason_text()
                    );
                }
            }
        });

        ctx.inner_stream = Some(Box::pin(rx));

        // ===== 4. 路由到 UserFeedbackNode（原样返回 rx，终节点）=====
        self.router(req, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(SessionHandleNode, ReActRequest, ReActContext, AgentEventStream);
