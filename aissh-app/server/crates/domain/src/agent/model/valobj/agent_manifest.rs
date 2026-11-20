// valobj::agent_manifest：Agent 清单值对象
// 描述"启用哪些 agent yml 配置文件"的索引结构，由 infrastructure 解析后驱动加载

use serde::Deserialize;

/// Agent 清单：声明启用哪些 Agent 配置文件
#[derive(Debug, Clone, Deserialize)]
pub struct AgentManifest {
    pub agents: Vec<AgentManifestEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AgentManifestEntry {
    /// 配置标识（最终用作 Map 的 key）
    pub id: String,
    /// 对应的 yml 文件名（相对于清单所在目录）
    pub file: String,
}
