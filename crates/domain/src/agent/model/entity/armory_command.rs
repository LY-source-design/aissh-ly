// entity::armory_command：装配命令实体
// 对应 Java 端 ArmoryCommandEntity

use crate::agent::model::valobj::agent_config::AgentConfig;

/// 装配命令（携带一个 agent 的完整配置）
#[derive(Debug, Clone)]
pub struct ArmoryCommandEntity {
    pub config: AgentConfig,
}

impl ArmoryCommandEntity {
    pub fn new(config: AgentConfig) -> Self {
        Self { config }
    }
}
