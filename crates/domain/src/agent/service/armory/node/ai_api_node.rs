// AiApiNode — 装配 AI API 客户端
// 对应 Java: pers.ly.domain.agent.service.armory.node.AiApiNode
//
// 职责：从 ArmoryCommandEntity.config.module.ai_api 读取配置，
//       构建 rig::providers::openai::Client，注入 ArmoryDynamicContext.openai_client。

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

        // 2. 构建 rig openai Client
        let builder = openai::Client::builder()
            .base_url(&ai_api.base_url)
            .api_key(&ai_api.api_key);

        // rig 的 openai Client 不支持自定义 completions_path（它总是用 /v1/chat/completions）
        // 如果配置了非默认路径，暂记 warning
        if ai_api.completions_path != "/v1/chat/completions" {
            tracing::warn!(
                "rig openai Client 暂不支持自定义 completions-path: {}, 将使用默认值",
                ai_api.completions_path
            );
        }

        let client = builder.build().expect("构建 openai Client 失败");

        // 3. 注入动态上下文
        ctx.openai_client = Some(Arc::new(client));

        // 4. 路由到下一个节点
        self.router(cmd, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AiApiNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
