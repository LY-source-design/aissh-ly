// AgentNode — 装配 rig Agent + EventAgent 装饰器（对应 Java LlmAgent）
// 对应 Java: pers.ly.domain.agent.service.armory.node.AgentNode
//
// Java 遍历 agents 配置 → LlmAgent.builder() → 放入 agent_group;
// Rust 遍历 agents 配置 → rig AgentBuilder → Agent → EventAgent(装饰器,发 Sink 事件) → 放入 agent_group。
//
// EventAgent 是装饰器模式:包装 rig 原生 Agent,拦截 .runner().stream() 的每个 MultiTurnStreamItem,
// 转成 AgentEvent 发给 Sink。WorkflowRunner 零改动 — 事件在 EventAgent 层自动发出。
//
// sink 来源:module 级统一 sink(由 factory.create_context 从 module.sinks 构建),
// 本 yml 内所有 agent + workflow 共享同一份。AgentNode 不再 per-agent 构建 sink。
//
// 注:matter::mcp 模块尚未实现,rmcp_tools 集成暂时禁用。

use std::sync::Arc;

use rig::client::AgentClientExt;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::agent::service::armory::event::EventAgent;
use crate::agent::service::armory::factory::ArmoryDynamicContext;
use crate::agent::service::armory::runner::AgentEntry;
use crate::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use crate::impl_strategy_handler_for_multi_thread_router;

pub struct AgentNode {
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
}

impl AgentNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        self.default.clone()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentNode {
    fn get(
        &self,
        _parameter: &ArmoryCommandEntity,
        _context: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        self.registry.get("agentWorkFlowNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentNode {
    fn do_apply(
        &self,
        cmd: ArmoryCommandEntity,
        mut ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - AgentNode");

        let openai_client = ctx.openai_client.as_ref().expect("openai_client 未初始化");
        let agents_config = &cmd.config.module.agents;
        let model_name = &cmd.config.module.chat_model.model;

        // 构建每个 rig Agent + EventAgent 装饰器
        // sink 使用 module 级统一 sink(ctx.event_sink,由 factory.create_context 从 module.sinks 构建)
        for agent_cfg in agents_config {
            tracing::info!("开始装配 Agent: {}", agent_cfg.name);

            let rig_agent = openai_client
                .agent(model_name)
                .preamble(&agent_cfg.instruction)
                .default_max_turns(5)
                .build();

            // 用 EventAgent 装饰 rig Agent — 自动拦截流式输出、发 Sink 事件
            // sink 是 module 级统一 sink,本 yml 内所有 agent + workflow 共享
            let event_agent = EventAgent::new(
                Arc::new(rig_agent),
                agent_cfg.name.clone(),
                ctx.event_sink.clone(),         // module 级统一 sink
                ctx.event_sequence.clone(),    // 序列号全局共享
            );

            ctx.agent_group.insert(
                agent_cfg.name.clone(),
                AgentEntry::Single(Arc::new(event_agent)),
            );

            tracing::info!(
                "Agent 装配成功(EventAgent 装饰, module 级统一 sink): {} (无 MCP 工具)",
                agent_cfg.name
            );
        }

        self.router(cmd, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AgentNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
