// armory/service：ArmoryService 对外入口
// 对应 Java 端 ArmoryService.acceptArmoryAgents

use std::sync::Arc;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_config::AgentConfig;
use crate::agent::service::armory::factory::ArmoryFactory;
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;

/// Agent 装配服务
pub struct ArmoryService {
    factory: Arc<ArmoryFactory>,
}

impl ArmoryService {
    pub fn new(factory: Arc<ArmoryFactory>) -> Self {
        Self { factory }
    }

    /// 批量装配 agent（对应 Java acceptArmoryAgents）
    ///
    /// 对每个 AgentConfig 创建 ArmoryCommandEntity + 空 DynamicContext，
    /// 启动装配责任链，完成后注册到 AgentRegistry。
    pub fn accept_armory_agents(&self, configs: Vec<AgentConfig>) -> anyhow::Result<()> {
        for cfg in configs {
            let agent_id = cfg.agent.agent_id.clone();
            tracing::info!("开始装配 agent: id={}, name={}", agent_id, cfg.agent.agent_name);

            let cmd = ArmoryCommandEntity::new(cfg);
            let ctx = self.factory.create_context(&cmd.config.module);

            // 从 NodeRegistry 拿 RootNode，启动责任链
            let root_node = self.factory.node_registry().get("rootNode")
                .expect("RootNode 未注册，需先调用 factory.init_nodes()");

            // RootNode 是 Arc<dyn StrategyRouter>，可以直接 router()
            let _vo: AiAgentRegisterVO = root_node.router(cmd, ctx);

            tracing::info!("agent 装配完成: id={}", agent_id);
        }
        Ok(())
    }

    pub fn factory(&self) -> &Arc<ArmoryFactory> {
        &self.factory
    }
}
