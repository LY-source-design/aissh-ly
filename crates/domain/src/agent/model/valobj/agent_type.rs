// valobj::agent_type：Agent 工作流类型枚举
// 对应 Java 端 AgentTypeEnum：loop / parallel / sequential → 路由到不同节点

/// Agent 工作流类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTypeEnum {
    /// 循环执行
    Loop,
    /// 并行执行
    Parallel,
    /// 串行执行
    Sequential,
}

impl AgentTypeEnum {
    /// 从 yml 的 type 字段解析
    /// "loop" → Loop, "parallel" → Parallel, "sequential" → Sequential
    pub fn from_type(type_str: &str) -> Option<Self> {
        if type_str.is_empty() {
            return None;
        }
        match type_str.to_lowercase().as_str() {
            "loop" => Some(Self::Loop),
            "parallel" => Some(Self::Parallel),
            "sequential" => Some(Self::Sequential),
            _ => None,
        }
    }

    /// 获取对应的节点标识（对应 Java enum 的 node 字段）
    pub fn node_name(&self) -> &'static str {
        match self {
            Self::Loop => "loopAgentNode",
            Self::Parallel => "parallelAgentNode",
            Self::Sequential => "sequentialAgentNode",
        }
    }
}
