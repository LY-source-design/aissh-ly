//! matter/mcp/sse_legacy — 旧版 HTTP+SSE 协议 MCP transport
//!
//! 对应 MCP 规范 2024-11-05:
//! 1. 客户端 GET 到 SSE 端点 → 服务器建立 SSE 连接
//! 2. 第一个 SSE event: endpoint → data 是 messages 的相对 URL
//! 3. 客户端 POST JSON-RPC 到 messages 端点
//! 4. 后续 SSE event: message → data 是 JSON-RPC 消息
//!
//! 百度 AppBuilder 等服务用的就是这个旧协议。
//! rmcp 2.2+ 已移除此 transport,只保留 Streamable HTTP,
//! 所以我们需要自己实现。

use std::error::Error;
use std::sync::{Arc, Mutex};

use futures::{SinkExt, StreamExt};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use sse_stream::SseStream;

/// 构造完整 SSE URL(拼接 base_uri + sse_endpoint)
pub fn build_sse_url(base_uri: &str, sse_endpoint: Option<&str>) -> String {
    match sse_endpoint {
        Some(ep) if !ep.is_empty() => {
            let base = base_uri.trim_end_matches('/');
            let ep = ep.trim_start_matches('/');
            format!("{}/{}", base, ep)
        }
        _ => base_uri.to_string(),
    }
}

/// 将相对 endpoint URL 拼成绝对 URL
fn join_messages_url(base_uri: &str, relative_endpoint: &str) -> String {
    // relative_endpoint 形如 "/v2/ai_search/mcp/messages?session_id=xxx"
    // base_uri 形如 "http://appbuilder.baidu.com/v2/ai_search/mcp/sse?api_key=..."
    if relative_endpoint.starts_with("http://") || relative_endpoint.starts_with("https://") {
        return relative_endpoint.to_string();
    }
    // 提取 scheme + host + port 部分
    // "http://appbuilder.baidu.com/v2/..." -> "http://appbuilder.baidu.com"
    let scheme_end = base_uri.find("://").map(|i| i + 3).unwrap_or(0);
    let after_scheme = &base_uri[scheme_end..];
    let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let authority = &base_uri[..scheme_end + authority_end];
    let ep = relative_endpoint.trim_start_matches('/');
    format!("{}/{}", authority, ep)
}

/// 旧 SSE 协议 transport
///
/// 用 rmcp 的 SinkStreamTransport 适配:
/// - Sink 侧: POST JSON-RPC 到 messages 端点
/// - Stream 侧: 解析 SSE,提取 message event 里的 JSON-RPC 消息
pub struct LegacySseTransport {
    client: reqwest::Client,
    /// POST 的消息端点 URL(握手后填入)
    messages_url: Mutex<Option<String>>,
    /// SSE 流(从 GET 返回的响应体解析)
    sse_rx: Mutex<Option<futures::channel::mpsc::Receiver<String>>>,
}

impl LegacySseTransport {
    /// 创建 transport 并完成 SSE 握手(同步等待第一个 endpoint event)
    pub async fn connect(
        sse_url: &str,
        headers: Vec<(String, String)>,
    ) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .build()?;

        // 1. GET SSE 端点建立连接
        let mut req = client
            .get(sse_url)
            .header(ACCEPT, "text/event-stream")
            .header("Cache-Control", "no-cache");
        for (k, v) in headers {
            if let Ok(name) = http::HeaderName::from_bytes(k.as_bytes()) {
                if let Ok(val) = http::HeaderValue::from_str(&v) {
                    req = req.header(name, val);
                }
            }
        }

        let resp = req.send().await?;
        if !resp.status().is_success() {
            return Err(anyhow::anyhow!(
                "SSE GET 失败: HTTP {} - {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            ));
        }

        // 2. 解析 SSE 流,第一个 event 应该是 endpoint
        let bytes_stream = resp.bytes_stream();
        let sse_stream = SseStream::from_bytes_stream(bytes_stream);

        // 用 mpsc channel 桥接:后台 task 解析 SSE 发送消息到 channel,
        // transport 的 Stream impl 从 channel 读
        let (mut sse_tx, sse_rx) = futures::channel::mpsc::channel::<String>(256);
        let sse_url_owned = sse_url.to_string();
        let mut stream = sse_stream;

        // 先等第一个 endpoint event
        let mut messages_url: Option<String> = None;
        let mut sse_events: Vec<String> = Vec::new();

        while let Some(sse_result) = stream.next().await {
            match sse_result {
                Ok(sse) => {
                    let event_name = sse.event.clone().unwrap_or_default();
                    let data = sse.data.clone().unwrap_or_default();

                    if event_name == "endpoint" {
                        // 找到 endpoint,拼绝对 URL
                        let absolute = join_messages_url(&sse_url_owned, &data);
                        messages_url = Some(absolute.clone());
                        tracing::info!(
                            "LegacySSE: 发现 messages 端点 → {}",
                            absolute
                        );
                        // 继续把已经收到的 message event 转发
                        for msg in sse_events.drain(..) {
                            let _ = sse_tx.send(msg).await;
                        }
                        break;
                    } else if event_name == "message" {
                        // 先暂存,等拿到 endpoint 再发
                        sse_events.push(data);
                    }
                }
                Err(e) => {
                    tracing::warn!("LegacySSE: SSE 解析错误: {}", e);
                    break;
                }
            }
        }

        let messages_url = match messages_url {
            Some(u) => u,
            None => {
                return Err(anyhow::anyhow!(
                    "LegacySSE: 未收到 endpoint event,SSE URL={}",
                    sse_url_owned
                ));
            }
        };

        // 3. 后台 task:持续读取 SSE,把 message event 发到 channel
        tokio::spawn(async move {
            while let Some(sse_result) = stream.next().await {
                match sse_result {
                    Ok(sse) => {
                        let event_name = sse.event.clone().unwrap_or_default();
                        if event_name == "message" {
                            let data = sse.data.clone().unwrap_or_default();
                            if !data.is_empty() {
                                // 忽略 send 错误(channel 关闭时)
                                let _ = sse_tx.send(data).await;
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("LegacySSE: SSE 读取错误: {}", e);
                        break;
                    }
                }
            }
            tracing::info!("LegacySSE: SSE 流结束");
        });

        Ok(Self {
            client,
            messages_url: Mutex::new(Some(messages_url)),
            sse_rx: Mutex::new(Some(sse_rx)),
        })
    }

    /// 发送 JSON-RPC 消息(POST 到 messages 端点)
    async fn send_json(&self, json: &str) -> Result<(), reqwest::Error> {
        let url = self
            .messages_url
            .lock()
            .unwrap()
            .clone()
            .expect("messages_url 未初始化");

        let resp = self
            .client
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(json.to_string())
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            tracing::warn!("LegacySSE: POST 消息失败 HTTP {}: {}", status, body);
        }
        Ok(())
    }
}

// ===== rmcp Transport 适配 =====

use rmcp::service::{RoleClient, TxJsonRpcMessage, RxJsonRpcMessage};
use rmcp::transport::Transport;

/// rmcp Transport impl for 旧 SSE 协议
///
/// rmcp 需要 Transport trait 有 send + receive 方法。
/// 我们用 SinkStreamTransport 的模式:
/// - Sink: send 调用 → POST JSON-RPC
/// - Stream: receive 调用 → 从 SSE channel 读下一个 message event
pub struct LegacySseTransportAdaptor {
    transport: Arc<LegacySseTransport>,
    rx: futures::channel::mpsc::Receiver<String>,
}

impl LegacySseTransport {
    pub fn adapt(self) -> LegacySseTransportAdaptor {
        let rx = self.sse_rx.lock().unwrap().take().expect("rx 未初始化");
        LegacySseTransportAdaptor {
            transport: Arc::new(self),
            rx,
        }
    }
}

/// rmcp Transport Error 类型
#[derive(Debug)]
pub enum LegacySseError {
    Reqwest(reqwest::Error),
    Json(serde_json::Error),
    ChannelClosed,
}

impl std::fmt::Display for LegacySseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LegacySseError::Reqwest(e) => write!(f, "HTTP error: {}", e),
            LegacySseError::Json(e) => write!(f, "JSON error: {}", e),
            LegacySseError::ChannelClosed => write!(f, "SSE channel closed"),
        }
    }
}

impl Error for LegacySseError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            LegacySseError::Reqwest(e) => Some(e),
            LegacySseError::Json(e) => Some(e),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for LegacySseError {
    fn from(e: reqwest::Error) -> Self { LegacySseError::Reqwest(e) }
}

impl From<serde_json::Error> for LegacySseError {
    fn from(e: serde_json::Error) -> Self { LegacySseError::Json(e) }
}

impl Transport<RoleClient> for LegacySseTransportAdaptor {
    type Error = LegacySseError;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send + 'static {
        let transport = self.transport.clone();
        async move {
            let json = serde_json::to_string(&item)?;
            transport.send_json(&json).await?;
            Ok(())
        }
    }

    #[allow(refining_impl_trait)]
    fn receive(
        &mut self,
    ) -> impl std::future::Future<Output = Option<RxJsonRpcMessage<RoleClient>>> + Send + '_ {
        async {
            match self.rx.next().await {
                Some(json_str) => {
                    match serde_json::from_str::<RxJsonRpcMessage<RoleClient>>(&json_str) {
                        Ok(msg) => Some(msg),
                        Err(e) => {
                            tracing::warn!(
                                "LegacySSE: JSON-RPC 解析失败: {}\n原始: {}",
                                e,
                                json_str.chars().take(200).collect::<String>()
                            );
                            None
                        }
                    }
                }
                None => None,
            }
        }
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}
