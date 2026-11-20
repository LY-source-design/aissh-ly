// AiApiNode — 装配 AI API 客户端
// 对应 Java: pers.ly.domain.agent.service.armory.node.AiApiNode
//
// 职责：从 ArmoryCommandEntity.config.module.ai_api 读取配置，
//       构建 rig::providers::openai::CompletionsClient，注入 ArmoryDynamicContext.openai_client。
//
// 使用 Chat Completions API（而非 rig 默认的 Responses API）：
// Responses 回放历史时会把 assistant 构造成 {"type":"output_text",...} 结构化 part，
// 经中转网关（NewAPI 等）转成 chat completions 后会被严格校验的上游（agnes 等）400 拒绝。

use std::sync::Arc;

use rig::providers::openai;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::agent::service::armory::factory::ArmoryDynamicContext;
use crate::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use crate::impl_strategy_handler_for_multi_thread_router;

pub struct AiApiNode {
    /// 节点注册表（查找下一个节点，避免循环引用）
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    /// 默认终止处理器
    default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
}

impl AiApiNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AiApiNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        self.default.clone()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AiApiNode {
    fn get(
        &self,
        _parameter: &ArmoryCommandEntity,
        _context: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        // 路由到 ChatModelNode
        self.registry.get("chatModelNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AiApiNode {
    fn do_apply(
        &self,
        cmd: ArmoryCommandEntity,
        mut ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - AiApiNode");

        // 1. 读取 AI API 配置
        let ai_api = &cmd.config.module.ai_api;

        // 2. 构建 rig openai Completions Client（显式走 /chat/completions）
        let builder = openai::Client::builder()
            .base_url(&ai_api.base_url)
            .api_key(&ai_api.api_key);

        // rig 的 CompletionsClient 固定使用 /chat/completions，不支持自定义路径
        if ai_api.completions_path != "/v1/chat/completions" {
            tracing::warn!(
                "rig CompletionsClient 不支持自定义 completions-path: {}, 将使用 /chat/completions",
                ai_api.completions_path
            );
        }

        let client = builder.build().expect("构建 openai Client 失败").completions_api();

        // 3. 注入动态上下文
        ctx.openai_client = Some(Arc::new(client));

        // 4. 路由到下一个节点
        self.router(cmd, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AiApiNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
