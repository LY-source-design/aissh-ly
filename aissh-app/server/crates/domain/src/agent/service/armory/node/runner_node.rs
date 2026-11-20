// RunnerNode — 最终装配 AgentRunner + 注册到 AgentRegistry
// 对应 Java: pers.ly.domain.agent.service.armory.node.RunnerNode
//
// Java 构建 InMemoryRunner(beginAgent, appName, plugins) → registerBean;
// Rust 直接从 agent_group 取 EventAgent(单 Agent)或 workflow runner → AgentRegistry.register。

use std::sync::Arc;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::agent::service::armory::factory::ArmoryDynamicContext;
use crate::agent::service::armory::runner::{AgentEntry, AgentRegistry, AgentRunner};
use crate::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
    panic_handler,
};
use crate::impl_strategy_handler_for_multi_thread_router;

pub struct RunnerNode {
    #[allow(dead_code)]
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    agent_registry: Arc<AgentRegistry>,
}

impl RunnerNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        agent_registry: Arc<AgentRegistry>,
    ) -> Self {
        Self { registry, agent_registry }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for RunnerNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        // 终止处理器：永远不会被调用，因为 RunnerNode.do_apply 直接返回 vo
        panic_handler()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for RunnerNode {
    fn get(
        &self,
        _parameter: &ArmoryCommandEntity,
        _context: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        None // 终止
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for RunnerNode {
    fn do_apply(
        &self,
        cmd: ArmoryCommandEntity,
        ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - RunnerNode");

        // 1. 读取配置
        let app_name = cmd.config.app_name.clone();
        let agent_info = &cmd.config.agent;
        let runner_cfg = &cmd.config.module.runner;

        // 2. 获取启动 agent
        let begin_agent_name = &runner_cfg.agent_name;
        let begin_entry = ctx.agent_group.get(begin_agent_name)
            .unwrap_or_else(|| panic!("Runner agent 未找到: {}，agent_group 有 {:?}", begin_agent_name, ctx.agent_group.keys().collect::<Vec<_>>()));

        // 3. 构建 AiAgentRegisterVO
        // Single: 已经是 EventAgent 装饰后的 dyn AgentRunner（产出 AgentEvent 流）
        // Workflow: 已经是 workflow runner 包装好的 dyn AgentRunner
        // event_sink/event_sequence: module 级统一 sink + 序列号,透传给 runtime 层
        // SinkService,由其在 run_stream 消费侧做事件下沉(domain 层不再持有 sink)
        let runner: Arc<dyn AgentRunner + Send + Sync> = match begin_entry {
            AgentEntry::Single(agent) => agent.clone(),
            AgentEntry::Workflow(runner) => runner.clone(),
        };

        let vo = AiAgentRegisterVO {
            app_name,
            agent_name: agent_info.agent_name.clone(),
            agent_id: agent_info.agent_id.clone(),
            agent_desc: agent_info.agent_desc.clone(),
            runner,
            event_sink: ctx.event_sink.clone(),
            event_sequence: ctx.event_sequence.clone(),
        };

        // 4. 注册到 AgentRegistry（对应 Java registerBean）
        self.agent_registry.register(&vo.agent_id, vo.clone());

        tracing::info!(
            "Agent 装配完成: id={}, name={}, 已注册到 AgentRegistry",
            vo.agent_id,
            vo.agent_name
        );

        // 5. 返回结果，router() 会调用 default_handler 终止链路
        vo
    }
}

impl_strategy_handler_for_multi_thread_router!(RunnerNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
