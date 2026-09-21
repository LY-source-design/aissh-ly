//! matter/mcp/local — LocalToolRegistry + LocalToolMcpCreateService
//!
//! 对应 Java LocalToolMcpCreateService:
//!   通过 Spring ApplicationContext.getBean(local.name) 查找本地 ToolCallbackProvider
//!
//! Rust 端无 IoC,改用 LocalToolRegistry(HashMap<String, DynamicTool>) 按 name 查找。
//!
//! local 类型工具不走 rmcp 传输(进程内直接调用),在 ArmoryService 层由
//! init_local_tools() 收集为 Vec<DynamicTool>,经 ArmoryDynamicContext.local_tools
//! 传递给 AgentNode,通过 rig .dynamic_tools() 注入(与 Skills 同一通道)。
//!
//! LocalToolMcpCreateService.build_tool_callbacks() 不再被实际调用 —— init_mcp_tools
//! 会跳过 local 类型条目;本实现保留 trait 实现以维持 McpClientFactory.select() 的
//! 类型完整性,返回空 bundle 表明"local 不走 rmcp"。

use std::sync::Arc;

use parking_lot::RwLock;
use rig::tool::DynamicTool;

use crate::agent::model::valobj::agent_config::ToolMcp;

use super::client::ToolMcpCreateService;
use super::registry::McpClientRegistry;

/// 本地工具注册表 — 替代 Java ApplicationContext.getBean 查找
///
/// key = local.name(yml 配置中的标识)
/// value = DynamicTool(实现 Clone,装配期 clone 一份注入 agent)
///
/// 注册时机:app 层(main.rs)在创建 SSH 等服务后、装配 agent 前调用 register()。
/// 装配时机:ArmoryService.init_local_tools() 遍历 yml tool-mcp-list 的 local 条目,
///   按名查找并 clone。
pub struct LocalToolRegistry {
    tools: RwLock<std::collections::HashMap<String, DynamicTool>>,
}

impl LocalToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: RwLock::new(std::collections::HashMap::new()),
        }
    }

    /// 注册本地工具:name 对应 yml 中 local.name
    pub fn register(&self, name: impl Into<String>, tool: DynamicTool) {
        let key = name.into();
        tracing::info!("LocalToolRegistry: 注册本地工具 '{}'", key);
        self.tools.write().insert(key, tool);
    }

    pub fn has(&self, name: &str) -> bool {
        self.tools.read().contains_key(name)
    }

    /// 克隆一份 DynamicTool(装配期调用,每个 agent 各持一份)
    pub fn build(&self, name: &str) -> Option<DynamicTool> {
        self.tools.read().get(name).cloned()
    }

    /// 已注册工具数量(启动日志用)
    pub fn len(&self) -> usize {
        self.tools.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for LocalToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// 本地 MCP 创建服务 — 占位实现,保留以维持 McpClientFactory 三传输完整性
///
/// **注意**:local 类型不通过 rmcp 通道集成。ArmoryService.init_mcp_tools() 会跳过
/// local 条目,真正的 DynamicTool 收集在 init_local_tools() 中完成。
/// 本 trait 方法不会被实际调用;若被调用,返回错误提示使用 init_local_tools 通道。
pub struct LocalToolMcpCreateService {
    #[allow(dead_code)]
    registry: Arc<LocalToolRegistry>,
}

impl LocalToolMcpCreateService {
    pub fn new(registry: Arc<LocalToolRegistry>) -> Self {
        Self { registry }
    }
}

#[async_trait::async_trait]
impl ToolMcpCreateService for LocalToolMcpCreateService {
    async fn build_tool_callbacks(
        &self,
        tool_mcp: &ToolMcp,
        _registry: &McpClientRegistry,
    ) -> anyhow::Result<(Vec<rmcp::model::Tool>, rmcp::service::ServerSink)> {
        let local = tool_mcp.local.as_ref()
            .ok_or_else(|| anyhow::anyhow!("ToolMcp.local 为 None,LocalToolMcpCreateService 不应被选中"))?;

        // local 类型不走 rmcp,init_mcp_tools 应已跳过本条;若到达此处说明调用链异常
        anyhow::bail!(
            "local 类型 MCP '{}' 不通过 rmcp 通道,应由 ArmoryService.init_local_tools() 收集为 DynamicTool",
            local.name
        )
    }
}
