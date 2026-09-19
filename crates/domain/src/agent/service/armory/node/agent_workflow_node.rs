// AgentWorkFlowNode — 多 Agent 工作流装配编排
// 对应 Java: pers.ly.domain.agent.service.armory.node.AgentWorkFlowNode
//
// 职责：循环遍历 agent_workflows 配置列表，按 type 路由到对应的 workflow 节点，
//       所有 workflow 装配完成后路由到 RunnerNode。
//
// 路由：
//   workflow 为空 / 已遍历完 → RunnerNode
//   workflow.type = loop     → LoopNode
//   workflow.type = parallel → ParallelNode
//   workflow.type = sequential → SequentialNode
//
// 注意:索引递增由各 workflow 节点执行完后调用(见 loopNode/parallelNode/sequentialNode),
//      AgentWorkFlowNode 只负责路由分发 + 设置 current_agent_workflow。

use std::sync::Arc;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::agent::model::valobj::agent_type::AgentTypeEnum;
use crate::agent::service::armory::factory::ArmoryDynamicContext;
use crate::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use crate::impl_strategy_handler_for_multi_thread_router;

pub struct AgentWorkFlowNode {
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
}

impl AgentWorkFlowNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentWorkFlowNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        self.default.clone()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentWorkFlowNode {
    fn get(
        &self,
        cmd: &ArmoryCommandEntity,
        ctx: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        let workflows = &cmd.config.module.agent_workflows;
        let idx = ctx.get_current_step_index();

        // 已遍历完 或 列表为空 → 到 RunnerNode
        if workflows.is_empty() || idx >= workflows.len() {
            return self.registry.get("runnerNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>);
        }

        // 根据 type 路由
        let wf = &workflows[idx];
        match AgentTypeEnum::from_type(&wf.r#type) {
            Some(t) => {
                let node_name = match t {
                    AgentTypeEnum::Loop => "loopNode",
                    AgentTypeEnum::Parallel => "parallelNode",
                    AgentTypeEnum::Sequential => "sequentialNode",
                };
                self.registry.get(node_name).map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
            }
            None => {
                tracing::warn!("未知 workflow type: {}, 跳过", wf.r#type);
                self.registry.get("runnerNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
            }
        }
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentWorkFlowNode {
    fn do_apply(
        &self,
        cmd: ArmoryCommandEntity,
        mut ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - AgentWorkFlowNode");

        let workflows = &cmd.config.module.agent_workflows;
        let idx = ctx.get_current_step_index();

        // 已遍历完 或 列表为空 → 到 RunnerNode
        if workflows.is_empty() || idx >= workflows.len() {
            ctx.current_agent_workflow = None;
            tracing::info!("AgentWorkFlowNode: 无更多 workflow(idx={}/len={})，路由到 RunnerNode", idx, workflows.len());
            return self.router(cmd, ctx);
        }

        // 只设置当前 workflow,不递增索引!
        // 索引递增由各 workflow 节点执行完后调用 add_current_step_index()
        ctx.current_agent_workflow = Some(workflows[idx].clone());

        tracing::info!(
            "AgentWorkFlowNode: 路由到 type={} workflow={}, idx={}/{}",
            workflows[idx].r#type,
            workflows[idx].name,
            idx,
            workflows.len()
        );

        self.router(cmd, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AgentWorkFlowNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
