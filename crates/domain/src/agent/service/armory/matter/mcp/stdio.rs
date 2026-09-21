//! matter/mcp/stdio — StdioToolMcpCreateService (子进程传输)
//!
//! 对应 Java StdioToolMcpCreateService:
//!   StdioClientTransport + ServerParameters(command/args/env) + initialize()
//!
//! Rust 端用 rmcp 2.2 的 TokioChildProcess。

use tokio::process::Command;

use rmcp::model::ClientInfo;
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use rmcp::ServiceExt;

use crate::agent::model::valobj::agent_config::{StdioServerParameters, ToolMcp};

use super::client::ToolMcpCreateService;
use super::registry::McpClientRegistry;

/// Stdio MCP 创建服务
pub struct StdioToolMcpCreateService;

impl StdioToolMcpCreateService {
    pub fn new() -> Self {
        Self
    }

    fn build_transport(&self, stdio: &StdioServerParameters) -> anyhow::Result<TokioChildProcess> {
        let params = &stdio.server_parameters;
        let cmd = Command::new(&params.command);
        let transport = TokioChildProcess::new(cmd.configure(|c| {
            c.args(&params.args);
            for (k, v) in &params.env {
                c.env(k, v);
            }
        }))
        .map_err(|e| anyhow::anyhow!("Spawn stdio MCP 子进程失败 (command={}): {}", params.command, e))?;

        Ok(transport)
    }
}

impl Default for StdioToolMcpCreateService {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl ToolMcpCreateService for StdioToolMcpCreateService {
    async fn build_tool_callbacks(
        &self,
        tool_mcp: &ToolMcp,
        registry: &McpClientRegistry,
    ) -> anyhow::Result<(Vec<rmcp::model::Tool>, rmcp::service::ServerSink)> {
        let stdio = tool_mcp.stdio.as_ref()
            .ok_or_else(|| anyhow::anyhow!("ToolMcp.stdio 为 None,StdioToolMcpCreateService 不应被选中"))?;

        let transport = self.build_transport(stdio)?;

        // 连接 + 握手
        let client = ClientInfo::default()
            .serve(transport)
            .await
            .map_err(|e| anyhow::anyhow!("Stdio MCP 连接失败 (command={}): {}", stdio.server_parameters.command, e))?;

        // 超时保护
        let timeout = std::time::Duration::from_secs(stdio.request_timeout);
        let tools = tokio::time::timeout(
            timeout,
            client.list_all_tools(),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Stdio MCP list_tools 超时 ({}s)", stdio.request_timeout))?
        .map_err(|e| anyhow::anyhow!("Stdio MCP list_tools 失败: {}", e))?;

        let tool_names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
        tracing::info!(
            "Stdio MCP 初始化成功 (name={}, command={}), 发现 {} 个工具: {:?}",
            stdio.name,
            stdio.server_parameters.command,
            tools.len(),
            tool_names
        );

        let peer = registry.register(client);

        Ok((tools, peer))
    }
}
