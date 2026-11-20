//! matter/mcp/client — ToolMcpCreateService trait
//!
//! 对应 Java TooMcpCreateService.java:
//!   ToolCallback[] buildToolCallback(ToolMcp toolMcp) throws Exception;
//!
//! Rust 端签名差异:
//!   1. build_tool_callbacks 是 async (rmcp 传输初始化 + list_tools 都是 async)
//!   2. 返回 (Vec<rmcp::model::Tool>, rmcp::service::ServerSink) —
//!      rig 0.42 的 AgentBuilder.rmcp_tools() 需要这两个参数;
//!      ServerSink = Peer<RoleClient>,用于后续 call_tool 调用
//!   3. McpClientRegistry 用于持有 RunningService 防 drop

use async_trait::async_trait;
use rmcp::model::Tool;

use crate::agent::model::valobj::agent_config::ToolMcp;

use super::registry::McpClientRegistry;

/// MCP 工具构建服务接口
///
/// 对应 Java: TooMcpCreateService.buildToolCallback(ToolMcp) → ToolCallback[]
#[async_trait]
pub trait ToolMcpCreateService: Send + Sync {
    /// 根据 tool_mcp 配置创建 MCP 工具列表 + ServerSink
    ///
    /// # 参数
    /// - `tool_mcp`: yml 中 tool-mcp-list 的单个条目
    /// - `registry`: 传入 registry,构建出的 RunningService 需注册进去防 drop
    ///
    /// # 返回
    /// - `Vec<Tool>`: rmcp model 的工具定义列表,直接传给 rig AgentBuilder.rmcp_tools()
    /// - `ServerSink`: 即 Peer<RoleClient>,用于后续 call_tool 调用
    async fn build_tool_callbacks(
        &self,
        tool_mcp: &ToolMcp,
        registry: &McpClientRegistry,
    ) -> anyhow::Result<(Vec<Tool>, rmcp::service::ServerSink)>;
}
