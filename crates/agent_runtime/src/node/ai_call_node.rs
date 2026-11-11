//! AiCallNode — ReAct 责任链的第二节点
//!
//! 职责（纯模型调用准备，不含流式消费）：
//! 1. 富化消息（意图分类 + 调 ContextService::build_prompt_context）
//! 2. 清洗思考段 + 剪裁历史记忆（ctx.history_memory 经 strip_history_reasoning 清洗、
//!    mem_to_ctx 映射后 trim_history）→ 转化为 history 参数喂 EventAgent
//!    的 run_stream_with_history（显式 history bypass rig 原生记忆系统）
//! 2.5. runner 返回的事件流经 SinkService.attach()：流经每个事件时分配序列号并
//!     逐层下沉（"流经即下沉"），事件本体原样进入后续聚合/下发流程
//! 3. 把准备好的事件流注入 ctx.inner_stream，路由到 SessionHandleNode
//!    （流式循环 / 异常检测 / 反馈回路 / 里程碑 / 持久化均由 SessionHandleNode 负责）

use std::sync::Arc;

use domain::agent::model::valobj::prompt_context::PromptContextVO;
use domain::agent::service::armory::runner::AgentEventStream;
use domain::agent::service::context::{ContextMessage, EnrichContext};
use domain::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use domain::impl_strategy_handler_for_multi_thread_router;

use crate::context::{mem_to_ctx, strip_history_reasoning, ReActContext};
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
        // 路由到 SessionHandleNode（流式消费与收尾持久化）
        self.registry.get("sessionHandleNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ReActRequest, ReActContext, AgentEventStream> for AiCallNode {
    fn do_apply(&self, req: ReActRequest, mut ctx: ReActContext) -> AgentEventStream {
        tracing::info!(
            "[ReAct:AiCallNode] agent_id={} session_id={}",
            req.agent_id,
            req.session_id
        );

        // 富化三步（意图分类 / build_prompt_context）是 async 而 do_apply 同步签名，
        // 仿 RootNode 既有模式用 block_in_place + block_on（原 spawn+mpsc 桥接的原因
        // 是不想把流式循环留在 do_apply；现在流式循环归 SessionHandleNode，
        // 本节点只需同步拿到"准备好的消息 + 历史"即可）
        let runner = ctx.runner.clone();
        let context_service = ctx.context_service.clone();
        let user_id = req.user_id.clone();
        let session_id = req.session_id.clone();
        let terminal_session_id = req.terminal_session_id.clone();
        let raw_message = req.message.clone();
        // 历史记忆（RootNode 加载的结构化历史，SessionMemoryMessage 原样形态含思考标记，
        // 喂模型前经 strip_history_reasoning 清洗 + mem_to_ctx 映射 + trim_history 剪裁）
        let history_memory = ctx.history_memory.clone();
        // 意图识别服务 + 本轮当前意图（分类在富化之前执行，保证
        // IntentContextProvider 经 tracker 读到当前意图注入 prompt）
        let intent_service = ctx.intent_service.clone();
        let current_intent = ctx.current_intent.clone();
        // 事件下沉服务（流经即下沉：序列号分配 + 逐层 sink 处理，事件本体不变）
        let sink_service = SinkService::from_domain_sink(
            ctx.event_sink.clone(),
            ctx.event_sequence.clone(),
        );

        let (final_message, trimmed) = tokio::task::block_in_place(|| {
            let h = tokio::runtime::Handle::current();
            h.block_on(async {
                // ===== 0.5 意图分类（三层级联：缓存 → 规则 → LLM）=====
                // 必须在富化之前：分类结果写入 current_intent，IntentContextProvider
                // 在 build_prompt_context 中读 tracker 注入 [用户意图]。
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
                // （纯思考行丢弃，strip_history_reasoning），再做 SessionMemoryMessage →
                // ContextMessage 结构映射（mem_to_ctx），最后 trim_history 在 token 预算内
                // 剪裁，以 ContextMessage 形态传入 run_stream_with_history（EventAgent 内部
                // 映射为 rig::completion::Message 并经 .history() bypass rig 原生记忆系统）
                let model_history = strip_history_reasoning(&history_memory);
                let ctx_history: Vec<ContextMessage> = model_history.iter().map(mem_to_ctx).collect();
                let trimmed = context_service.trim_history(&ctx_history, 0);

                (final_message, trimmed)
            })
        });

        // run_stream_with_history / attach 均为同步函数（内部自行 spawn）
        let stream = sink_service.attach(runner.run_stream_with_history(
            &user_id,
            &session_id,
            terminal_session_id.as_deref(),
            final_message.clone(),
            &trimmed,
        ));

        ctx.enriched_message = Some(final_message);
        ctx.inner_stream = Some(stream);

        // ===== 3. 路由到 SessionHandleNode（流式循环 / 异常检测 / 收尾持久化）=====
        self.router(req, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AiCallNode, ReActRequest, ReActContext, AgentEventStream);
