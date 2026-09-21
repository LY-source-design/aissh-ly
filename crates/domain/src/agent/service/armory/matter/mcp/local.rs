//! matter/mcp/local — LocalToolMcpCreateService
//!
//! 对应 Java LocalToolMcpCreateService:
//!   通过 Spring ApplicationContext.getBean(local.name) 查找本地 ToolCallbackProvider
//!
//! Rust 端无 IoC,改用 LocalToolRegistry(HashMap<String, DynamicTool>) 按 name 查找。
//! 这是一个简化占位:后续实际使用时,需要在 main.rs 或工厂初始化阶段
//! 通过 LocalToolRegistry.register() 注册本地工具。

use std::sync::Arc;

use crate::agent::model::valobj::agent_config::ToolMcp;

use super::client::ToolMcpCreateService;
use super::registry::McpClientRegistry;

/// 本地工具注册表 — 替代 Java ApplicationContext.getBean 查找
///
/// key = local.name (yml 配置中的标识)
/// value = 一个 BoxedFuture,每次调用都创建新的 DynamicTool(因为 DynamicTool 不 clone)
pub struct LocalToolRegistry {
    // 简化设计:直接存 DynamicTool 构造器
    // 但 DynamicTool 不实现 Clone,所以存构造器函数
    // 本次先留空:local 类型暂不实现具体查找逻辑,仅作为 trait 的 noop 实现
    tools: parking_lot::RwLock<std::collections::HashMap<String, ()>>,
}

impl LocalToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: parking_lot::RwLock::new(std::collections::HashMap::new()),
        }
    }

    pub fn register(&self, name: impl Into<String>) {
        self.tools.write().insert(name.into(), ());
    }

    pub fn has(&self, name: &str) -> bool {
        self.tools.read().contains_key(name)
    }
}

impl Default for LocalToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// 本地 MCP 创建服务 — 在 LocalToolRegistry 中按 name 查找本地工具
///
/// 注意:local 类型不走 rmcp 传输(它是进程内直接调用),
/// 所以本实现返回空 Vec + noop peer,实际本地工具应直接
/// 通过 rig 的 .tool() / .dynamic_tool() 注入而非 .rmcp_tools()。
/// 本 trait 方法签名统一了三种传输类型,但 local 需要特殊处理。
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

        // 验证本地工具是否已注册
        if !self.registry.has(&local.name) {
            anyhow::bail!(
                "本地工具 '{}' 未注册,请在 LocalToolRegistry 中 register()",
                local.name
            );
        }

        // local 类型不走 rmcp,返回空表示跳过
        // 本地工具应直接通过 rig .dynamic_tool() 注入
        tracing::info!("LocalToolMcpCreateService: '{}' 为本地工具,跳过 rmcp 通道", local.name);
        anyhow::bail!(
            "local 类型 MCP 暂不通过 rmcp 通道集成,请使用 rig .dynamic_tool() 直接注册 '{}'",
            local.name
        )
    }
}
