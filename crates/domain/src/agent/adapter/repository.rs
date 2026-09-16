// adapter::repository：Agent 配置仓储端口
// DDD：domain 定义端口契约，infrastructure 提供具体实现（如从 yml 文件读取）

use std::collections::HashMap;

use crate::agent::model::valobj::agent_config::AgentConfig;

/// Agent 配置仓储端口：读取配置得到 `Map<配置标识, AgentConfig>`
pub trait AgentConfigRepository {
    fn load_all(
        &self,
    ) -> Result<HashMap<String, AgentConfig>, Box<dyn std::error::Error + Send + Sync>>;
}
