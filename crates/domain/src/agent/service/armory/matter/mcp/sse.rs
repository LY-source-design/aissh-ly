//! matter/mcp/sse — SSE MCP 创建服务
//!
//! 优先尝试 rmcp 的 StreamableHttpClientTransport(新版 Streamable HTTP 协议,单端点),
//! 如果失败(405 Method Not Allowed),自动回退到 LegacySseTransport(旧版 HTTP+SSE 协议,
//! 双通道:GET 建 SSE 流 + endpoint discovery + POST messages)。
//!
//! 百度 AppBuilder 等使用旧 SSE 协议的服务会走 fallback 路径。

use rmcp::model::ClientInfo;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;

use crate::agent::model::valobj::agent_config::ToolMcp;

use super::client::ToolMcpCreateService;
use super::registry::McpClientRegistry;
use super::sse_legacy::{LegacySseTransportAdaptor, build_sse_url};

/// SSE MCP 创建服务
pub struct SseToolMcpCreateService;

impl SseToolMcpCreateService {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SseToolMcpCreateService {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl ToolMcpCreateService for SseToolMcpCreateService {
    async fn build_tool_callbacks(
        &self,
        tool_mcp: &ToolMcp,
        registry: &McpClientRegistry,
    ) -> anyhow::Result<(Vec<rmcp::model::Tool>, rmcp::service::ServerSink)> {
        let sse = tool_mcp.sse.as_ref()
            .ok_or_else(|| anyhow::anyhow!("ToolMcp.sse 为 None,SseToolMcpCreateService 不应被选中"))?;

        // 拼接完整 SSE URL
        let sse_url = build_sse_url(&sse.base_uri, sse.sse_endpoint.as_deref());

        // 构建 headers
        let mut headers = std::collections::HashMap::new();
        let mut header_vec: Vec<(String, String)> = Vec::new();
        for (key, value) in &sse.headers {
            let header_name = http::HeaderName::from_bytes(key.as_bytes())
                .map_err(|e| anyhow::anyhow!("Invalid header name '{}': {}", key, e))?;
            let header_value = http::HeaderValue::from_str(value)
                .map_err(|e| anyhow::anyhow!("Invalid header value '{}': {}", value, e))?;
            headers.insert(header_name, header_value);
            header_vec.push((key.clone(), value.clone()));
        }

        // === 路径 1:尝试新版 Streamable HTTP ===
        tracing::debug!("尝试 Streamable HTTP transport: {}", sse_url);
        let streamable_result = async {
            let mut config = StreamableHttpClientTransportConfig::with_uri(sse_url.as_str());
            if !headers.is_empty() {
                config = config.custom_headers(headers);
            }
            let transport = StreamableHttpClientTransport::from_config(config);
            let client = ClientInfo::default()
                .serve(transport)
                .await
                .map_err(|e| anyhow::anyhow!("Streamable HTTP 连接失败: {}", e))?;
            Ok::<_, anyhow::Error>(client)
        }.await;

        let client = match streamable_result {
            Ok(client) => {
                tracing::info!("Streamable HTTP transport 成功: {}", sse_url);
                client
            }
            Err(e) => {
                // 如果是 405 / 旧协议不支持,走 legacy SSE
                let err_str = format!("{}", e);
                let is_method_not_allowed = err_str.contains("405") || err_str.contains("Method Not Allowed");
                if !is_method_not_allowed {
                    // 其他错误直接返回
                    return Err(anyhow::anyhow!("Streamable HTTP 失败 (非 405): {}", err_str));
                }
                tracing::warn!("Streamable HTTP 返回 405,回退到 Legacy SSE transport");

                // === 路径 2:Legacy SSE 协议 ===
                let legacy_transport = super::sse_legacy::LegacySseTransport::connect(
                    &sse_url,
                    header_vec,
                ).await.map_err(|e| {
                    anyhow::anyhow!("Legacy SSE 连接失败 (url={}): {}", sse_url, e)
                })?;

                let adaptor: LegacySseTransportAdaptor = legacy_transport.adapt();
                ClientInfo::default()
                    .serve(adaptor)
                    .await
                    .map_err(|e| anyhow::anyhow!("Legacy SSE serve 失败: {}", e))?
            }
        };

        // 超时保护:用 request_timeout 包裹 list_tools
        let timeout = std::time::Duration::from_millis(sse.request_timeout);
        let tools = tokio::time::timeout(
            timeout,
            client.list_all_tools(),
        )
        .await
        .map_err(|_| anyhow::anyhow!("SSE MCP list_tools 超时 ({}ms)", sse.request_timeout))?
        .map_err(|e| anyhow::anyhow!("SSE MCP list_tools 失败: {}", e))?;

        let tool_names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
        tracing::info!(
            "SSE MCP 初始化成功 (name={}, url={}), 发现 {} 个工具: {:?}",
            sse.name,
            sse_url,
            tools.len(),
            tool_names
        );

        // 注册 RunningService 防 drop,拿到 peer(ServerSink)
        let peer = registry.register(client);

        Ok((tools, peer))
    }
}
