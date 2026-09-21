//! matter/mcp/factory — McpClientFactory
//!
//! 对应 Java DefaultMcpClientFactory:
//!   根据 tool_mcp 中 local/sse/stdio 哪个非 None 来选对应实现
//!
//! Rust 端用工厂模式:持有三个实现的 Arc,按配置选。

use std::sync::Arc;

use crate::agent::model::valobj::agent_config::ToolMcp;

use super::client::ToolMcpCreateService;
use super::local::{LocalToolMcpCreateService, LocalToolRegistry};
use super::sse::SseToolMcpCreateService;
use super::stdio::StdioToolMcpCreateService;

/// MCP 客户端工厂 — 根据配置选择传输实现
///
/// 对应 Java: DefaultMcpClientFactory.getTooMcpCreateService(ToolMcp) → TooMcpCreateService
pub struct McpClientFactory {
    local: Arc<LocalToolMcpCreateService>,
    sse: Arc<SseToolMcpCreateService>,
    stdio: Arc<StdioToolMcpCreateService>,
}

impl McpClientFactory {
    pub fn new(local_tool_registry: Arc<LocalToolRegistry>) -> Self {
        Self {
            local: Arc::new(LocalToolMcpCreateService::new(local_tool_registry)),
            sse: Arc::new(SseToolMcpCreateService::new()),
            stdio: Arc::new(StdioToolMcpCreateService::new()),
        }
    }

    /// 根据 tool_mcp 配置选择对应的 ToolMcpCreateService 实现
    ///
    /// 优先级: sse > stdio > local (与 Java 端一致)
    pub fn select(&self, tool_mcp: &ToolMcp) -> anyhow::Result<Arc<dyn ToolMcpCreateService>> {
        // 必须且只能选一种
        let has_sse = tool_mcp.sse.is_some();
        let has_stdio = tool_mcp.stdio.is_some();
        let has_local = tool_mcp.local.is_some();

        match (has_sse, has_stdio, has_local) {
            (true, false, false) => Ok(self.sse.clone()),
            (false, true, false) => Ok(self.stdio.clone()),
            (false, false, true) => Ok(self.local.clone()),
            (false, false, false) => Err(anyhow::anyhow!(
                "ToolMcp 必须配置 sse/stdio/local 之一"
            )),
            _ => Err(anyhow::anyhow!(
                "ToolMcp 只能配置一种传输类型,当前 sse={}, stdio={}, local={}",
                has_sse, has_stdio, has_local
            )),
        }
    }

    pub fn local(&self) -> &Arc<LocalToolMcpCreateService> {
        &self.local
    }

    pub fn sse(&self) -> &Arc<SseToolMcpCreateService> {
        &self.sse
    }

    pub fn stdio(&self) -> &Arc<StdioToolMcpCreateService> {
        &self.stdio
    }
}
