//! IPC 命令层 — 纯 IPC 单应用的网络出口
//!
//! 五个命令（前端由 dist/ipc-bridge.js 补丁调用）：
//!   * `api_request`        — fetch 补丁的普通分支：axum Router 作为
//!                            `tower::Service` 用 `oneshot` 进程内直调，
//!                            响应体 base64 一次性回传
//!   * `api_stream_request` — fetch 补丁的流式分支（chat_stream SSE）：
//!                            先发 `@meta:{json}` 帧，随后逐 chunk 发 base64 分片
//!   * `ws_connect`         — WebSocket 补丁：ui_tool_socket 的 IPC 替身，
//!                            注册 IpcUiChannel 连接并启动 hub → Channel 转发任务
//!   * `ws_send`            — 前端回传的选择/审批帧 → WaiterService 唤醒挂起工具
//!   * `ws_disconnect`      — 前端断开连接 → IpcUiChannel 注销
//!
//! ws_send 的帧格式（serde tag = "type"）与上游
//! `server/crates/tigger/src/http/ui_tool_socket.rs:135-156` 逐字段一致。
//!
//! 注：Tauri 仅为 `Channel<T>` 提供 `CommandArg` 实现（不支持 `Option<Channel<T>>`），
//! 故普通请求与流式请求拆为两个命令。

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::Router;
use base64::Engine;
use domain::agent::{ChooseResponse, CommandApprovalResponse, InteractionResult};
use futures::StreamExt;
use serde::Deserialize;
use tauri::ipc::Channel;
use tauri::State;
use tigger::AppState;
use tokio::sync::mpsc;
use tower::ServiceExt;

use crate::server::ipc_channel::IpcUiChannel;

pub mod types;

use types::IpcResponse;

/// meta 帧前缀（与 bridge.ts 的 META_PREFIX 对齐）
const META_PREFIX: &str = "@meta:";

/// 流式分片数兜底上限（防止异常服务端无限推送占满 IPC）
const MAX_STREAM_FRAMES: usize = 1_000_000;

/* ------------------------------------------------------------------ */
/* 共用：构造请求 + 进程内直调                                           */
/* ------------------------------------------------------------------ */

fn build_request(
    path: &str,
    method: &str,
    headers: &HashMap<String, String>,
    body: Option<&str>,
) -> Result<http::Request<Body>, String> {
    let bytes = match body {
        Some(b64) => base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map_err(|e| format!("请求体 base64 解码失败: {e}"))?,
        None => Vec::new(),
    };

    let mut builder = http::Request::builder()
        .method(method)
        .uri(format!("http://ipc.local{path}"));
    for (k, v) in headers {
        builder = builder.header(k.as_str(), v.as_str());
    }
    builder
        .body(Body::from(bytes))
        .map_err(|e| format!("构造请求失败: {e}"))
}

fn collect_headers(resp: &http::Response<Body>) -> Vec<(String, String)> {
    resp.headers()
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_string(),
                String::from_utf8_lossy(v.as_bytes()).to_string(),
            )
        })
        .collect()
}

/// `Router` 的 `Service::Error` 为 `Infallible`，用空 match 穷尽
async fn dispatch(
    router: &Router,
    req: http::Request<Body>,
) -> Result<http::Response<Body>, String> {
    match router.clone().oneshot(req).await {
        Ok(resp) => Ok(resp),
        Err(infallible) => match infallible {},
    }
}

/* ------------------------------------------------------------------ */
/* api_request — fetch 补丁（普通请求）                                  */
/* ------------------------------------------------------------------ */

/// 进程内直调 axum Router，一次性返回状态码 + 头 + base64 响应体
#[tauri::command]
pub async fn api_request(
    router: State<'_, Router>,
    path: String,
    method: String,
    headers: HashMap<String, String>,
    body: Option<String>,
) -> Result<IpcResponse, String> {
    let req = build_request(&path, &method, &headers, body.as_deref())?;
    let resp = dispatch(&router, req).await?;

    let status = resp.status().as_u16();
    let resp_headers = collect_headers(&resp);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .map_err(|e| format!("读取响应体失败: {e}"))?;

    Ok(IpcResponse {
        status,
        headers: resp_headers,
        body: Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
    })
}

/* ------------------------------------------------------------------ */
/* api_stream_request — fetch 补丁（SSE 流式请求）                       */
/* ------------------------------------------------------------------ */

/// 进程内直调 axum Router，按 chunk 逐帧回传
///
/// 协议：首帧 `@meta:{status,headers}`，其后每帧为一个 base64 分片；
/// 命令返回即流结束（前端据此 close ReadableStream）。
#[tauri::command]
pub async fn api_stream_request(
    router: State<'_, Router>,
    path: String,
    method: String,
    headers: HashMap<String, String>,
    body: Option<String>,
    channel: Channel<String>,
) -> Result<(), String> {
    let req = build_request(&path, &method, &headers, body.as_deref())?;
    let resp = dispatch(&router, req).await?;

    let meta = IpcResponse {
        status: resp.status().as_u16(),
        headers: collect_headers(&resp),
        body: None,
    };
    let meta_json =
        serde_json::to_string(&meta).map_err(|e| format!("meta 序列化失败: {e}"))?;
    if let Err(e) = channel.send(format!("{META_PREFIX}{meta_json}")) {
        return Err(format!("meta 帧发送失败（前端通道已断开）: {e}"));
    }

    let mut stream = resp.into_body().into_data_stream();
    let mut frames = 0usize;
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                if channel.send(b64).is_err() {
                    // 前端断开：停止拉取，静默结束
                    break;
                }
            }
            Err(e) => {
                tracing::warn!("[api_stream_request] 响应体读取中断: {e}");
                break;
            }
        }
        frames += 1;
        if frames >= MAX_STREAM_FRAMES {
            tracing::warn!("[api_stream_request] 分片数达上限 {MAX_STREAM_FRAMES}，强制截断");
            break;
        }
    }
    Ok(())
}

/* ------------------------------------------------------------------ */
/* ws_connect / ws_disconnect — WebSocket 补丁（ui_tool_socket 的替身）   */
/* ------------------------------------------------------------------ */

/// 注册前端连接并启动转发任务（IpcUiChannel 帧 → tauri Channel）
#[tauri::command]
pub async fn ws_connect(
    session_id: String,
    user_id: Option<String>,
    channel: Channel<String>,
    hub: State<'_, Arc<IpcUiChannel>>,
) -> Result<(), String> {
    if let Some(uid) = &user_id {
        tracing::info!(
            "[ws_connect] 前端连接建立: session={}, user={}",
            session_id,
            uid
        );
    } else {
        tracing::info!("[ws_connect] 前端连接建立: session={}", session_id);
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    hub.register(session_id.clone(), tx);

    // 转发任务：hub 推来的 JSON 帧 → 前端 Channel；
    // 前端断开（send 失败）时退出，残留注册项由 ws_disconnect
    // 或同 session 重连覆盖清理（语义同上游 UiSocketHub）
    tauri::async_runtime::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if channel.send(frame).is_err() {
                break;
            }
        }
    });

    Ok(())
}

/// 前端断开连接：注销 hub 注册项
#[tauri::command]
pub async fn ws_disconnect(
    session_id: String,
    hub: State<'_, Arc<IpcUiChannel>>,
) -> Result<(), String> {
    hub.unregister(&session_id);
    tracing::info!("[ws_disconnect] 前端连接关闭: session={}", session_id);
    Ok(())
}

/* ------------------------------------------------------------------ */
/* ws_send — 前端回传帧 → WaiterService                                  */
/* ------------------------------------------------------------------ */

/// 前端消息（按 type 判别；字段与 ui_tool_socket.rs:135-156 一致）
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum ClientMsg {
    /// 用户选择结果
    #[serde(rename = "choose_response")]
    ChooseResponse {
        #[serde(rename = "taskId")]
        task_id: String,
        #[serde(rename = "selectedIndex")]
        selected_index: usize,
        /// 选择「其他」时的自定义输入(可选)
        #[serde(rename = "customInput", default)]
        custom_input: Option<String>,
    },
    /// 命令审批结果(批准/拒绝)
    #[serde(rename = "command_approval_response")]
    CommandApprovalResponse {
        #[serde(rename = "taskId")]
        task_id: String,
        approved: bool,
    },
}

/// 按 taskId 唤醒挂起的 choose / sshExecute 工具
#[tauri::command]
pub async fn ws_send(frame: String, state: State<'_, AppState>) -> Result<(), String> {
    match serde_json::from_str::<ClientMsg>(&frame) {
        Ok(ClientMsg::ChooseResponse {
            task_id,
            selected_index,
            custom_input,
        }) => {
            let resp = ChooseResponse {
                task_id: task_id.clone(),
                selected_index,
                custom_input,
            };
            if state
                .waiter_service
                .writer(&task_id, InteractionResult::Choose(resp))
            {
                tracing::info!(
                    "[ws_send] 已回传方案选择: task_id={}, index={}",
                    task_id,
                    selected_index
                );
            } else {
                tracing::warn!(
                    "[ws_send] 方案选择无等待者(已超时/已过期): task_id={}",
                    task_id
                );
            }
        }
        Ok(ClientMsg::CommandApprovalResponse { task_id, approved }) => {
            let resp = CommandApprovalResponse {
                task_id: task_id.clone(),
                approved,
            };
            if state
                .waiter_service
                .writer(&task_id, InteractionResult::CommandApproval(resp))
            {
                tracing::info!(
                    "[ws_send] 已回传命令审批: task_id={}, approved={}",
                    task_id,
                    approved
                );
            } else {
                tracing::warn!(
                    "[ws_send] 命令审批无等待者(已超时/已过期): task_id={}",
                    task_id
                );
            }
        }
        Err(e) => tracing::warn!("[ws_send] 无法解析前端消息: {e}"),
    }
    Ok(())
}
