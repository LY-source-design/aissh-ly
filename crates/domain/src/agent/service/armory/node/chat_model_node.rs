// ChatModelNode — 装配 ChatModel + (可选)MCP 工具
// 对应 Java: pers.ly.domain.agent.service.armory.node.ChatModelNode
//
// 职责:目前 matter::mcp 模块未实现,暂时只做占位路由。
//       后续实现时:遍历 tool_mcp_list → McpClientFactory 选择实现 → build_tools →
//       RunningService 存入 McpClientRegistry(防 drop) →
//       (tools, peer) 存入 DynamicContext(供 AgentNode 构建 rig Agent)。

use std::sync::Arc;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::agent::service::armory::factory::ArmoryDynamicContext;
use crate::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use crate::impl_strategy_handler_for_multi_thread_router;

pub struct ChatModelNode {
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
}

impl ChatModelNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for ChatModelNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        self.default.clone()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for ChatModelNode {
    fn get(
        &self,
        _parameter: &ArmoryCommandEntity,
        _context: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        self.registry.get("agentNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for ChatModelNode {
    fn do_apply(
        &self,
        _cmd: ArmoryCommandEntity,
        ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - ChatModelNode");
        // matter::mcp 模块尚未实现,暂时跳过 MCP 工具装配
        tracing::info!("ChatModelNode: matter::mcp 模块未实现,跳过 MCP 工具装配");
        self.router(_cmd, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(ChatModelNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
