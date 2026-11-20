// service::config_service：Agent 配置服务（domain 层对已加载配置的统一访问入口）
//
// 职责：
//   - 持有启动时从 yml 加载好的 Map<String, AgentConfig>
//   - 提供查询方法供 domain 其他 service / trigger 层装配 agent 时使用
//
// 注意：这个 service 不负责"加载"，加载是 infrastructure 的事情；
//       它只负责"持有已加载的数据 + 提供查询"，所以不需要依赖 infrastructure。

use std::collections::HashMap;

use crate::agent::model::valobj::agent_config::AgentConfig;

/// Agent 配置服务：启动时构造一次，之后只读访问
#[derive(Debug, Default)]
pub struct AgentConfigService {
    configs: HashMap<String, AgentConfig>,
}

impl AgentConfigService {
    pub fn new(configs: HashMap<String, AgentConfig>) -> Self {
        Self { configs }
    }

    pub fn get(&self, id: &str) -> Option<&AgentConfig> {
        self.configs.get(id)
    }

    pub fn get_all(&self) -> &HashMap<String, AgentConfig> {
        &self.configs
    }

    pub fn ids(&self) -> impl Iterator<Item = &String> {
        self.configs.keys()
    }

    pub fn len(&self) -> usize {
        self.configs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.configs.is_empty()
    }
}
