//! ui_tool_socket — 前端交互 WebSocket 控制器
//!
//! 承载 agent 的两类人机交互:
//!   GET /api/v1/ui_tool_socket?sessionId=&userId=
//!
//! 1. 方案选择:agent 的 choose 工具经 [`UiChoiceChannel`] 向该连接推送方案
//!    列表(choose_request),前端渲染后把用户选择回传(choose_response),本模块
//!    按 taskId 唤醒挂起的 choose 工具;
//! 2. 命令审批:AI 命令守卫命中拦截策略时,sshExecute 工具经
//!    [`UiChoiceChannel::notify_command_approval`] 推送审批请求
//!    (command_approval_request),前端渲染审批面板后把用户批准/拒绝回传
//!    (command_approval_response),本模块按 taskId 唤醒挂起的工具。
//!
//! [`UiSocketHub`] 以 sessionId 维护活跃连接:连接建立时注册、断开时移除;
//! 同一 session 重连会覆盖旧连接(旧连接发送失败后自然退出)。

use std::collections::HashMap;

use async_trait::async_trait;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    response::IntoResponse,
    routing::get,
    Router,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;

use domain::agent::{
    ChooseRequest, ChooseResponse, CommandApprovalRequest, CommandApprovalResponse,
    InteractionResult, UiChoiceChannel,
};

use crate::http::agent_controller::AppState;

// ============================================================================
// UiSocketHub — 活跃前端连接的 sessionId 索引
// ============================================================================

/// 前端交互连接中心:sessionId → 推送通道
///
/// 实现 domain [`UiChoiceChannel`],承载两类交互推送:
///   - 方案选择(choose_request):choose 工具向指定会话推送方案列表;
///   - 命令审批(command_approval_request):sshExecute 命令守卫向指定会话推送审批请求。
///
/// 通道内消息为已序列化的 JSON 帧。
#[derive(Default)]
pub struct UiSocketHub {
    senders: parking_lot::Mutex<HashMap<String, mpsc::UnboundedSender<String>>>,
}

impl UiSocketHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册会话连接(重连覆盖旧通道)
    fn register(&self, session_id: String, tx: mpsc::UnboundedSender<String>) {
        self.senders.lock().insert(session_id, tx);
    }

    /// 注销会话连接
    fn unregister(&self, session_id: &str) {
        self.senders.lock().remove(session_id);
    }

    /// 向指定会话推送 JSON 帧;无连接返回 false
    fn push_frame(&self, session_id: &str, frame: String) -> bool {
        match self.senders.lock().get(session_id) {
            Some(tx) => tx.send(frame).is_ok(),
            None => false,
        }
    }
}

#[async_trait]
impl UiChoiceChannel for UiSocketHub {
    async fn notify_choose(&self, session_id: &str, req: ChooseRequest) -> bool {
        let frame = serde_json::json!({
            "type": "choose_request",
            "taskId": req.task_id,
            "question": req.question,
            "options": req.options,
        })
        .to_string();
        self.push_frame(session_id, frame)
    }

    async fn notify_command_approval(&self, session_id: &str, req: CommandApprovalRequest) -> bool {
        let frame = serde_json::json!({
            "type": "command_approval_request",
            "taskId": req.task_id,
            "command": req.command,
            "reason": req.reason,
            "mode": req.mode,
        })
        .to_string();
        self.push_frame(session_id, frame)
    }
}

// ============================================================================
// 路由
// ============================================================================

/// 创建前端交互路由(带 /api/v1 前缀)
pub fn ui_tool_routes() -> Router<AppState> {
    Router::new().route("/api/v1/ui_tool_socket", get(ui_tool_socket))
}

/// WebSocket 连接查询参数
#[derive(Debug, Deserialize)]
pub struct UiSocketQuery {
    /// 对话 sessionId(与 chat 请求的 sessionId 一致)
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// 用户标识(可选,当前仅用于日志)
    #[serde(rename = "userId", default)]
    pub user_id: Option<String>,
}

async fn ui_tool_socket(
    ws: WebSocketUpgrade,
    Query(q): Query<UiSocketQuery>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, q, state))
}

/// 前端消息(按 type 判别)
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

/// 单个连接的生命周期:
///   - 注册推送通道,启动下发任务(把 hub 推来的帧写回 WebSocket)
///   - 循环读取前端消息,把 choose_response / command_approval_response
///     按 taskId 唤醒挂起的 choose / sshExecute 工具
///   - 断开时注销通道并中止下发任务
async fn handle_socket(socket: WebSocket, q: UiSocketQuery, state: AppState) {
    let session_id = q.session_id;
    if let Some(ref uid) = q.user_id {
        tracing::info!(
            "[ui_tool_socket] 前端连接建立: session={}, user={}",
            session_id, uid
        );
    } else {
        tracing::info!("[ui_tool_socket] 前端连接建立: session={}", session_id);
    }

    let (mut ws_tx, mut ws_rx) = socket.split();

    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    state.ui_socket_hub.register(session_id.clone(), tx);

    // 下发任务:hub 推来的 JSON 帧 → WebSocket
    let forward = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if ws_tx.send(Message::Text(frame.into())).await.is_err() {
                break;
            }
        }
    });

    // 接收循环:前端回传的选择结果 → waiter_service 唤醒挂起的工具
    let waiter = state.waiter_service.clone();
    while let Some(Ok(msg)) = ws_rx.next().await {
        match msg {
            Message::Text(text) => {
                match serde_json::from_str::<ClientMsg>(text.as_str()) {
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
                        if waiter.writer(&task_id, InteractionResult::Choose(resp)) {
                            tracing::info!(
                                "[ui_tool_socket] 已回传方案选择: session={}, task_id={}, index={}",
                                session_id, task_id, selected_index
                            );
                        } else {
                            tracing::warn!(
                                "[ui_tool_socket] 方案选择无等待者(已超时/已过期): task_id={}",
                                task_id
                            );
                        }
                    }
                    Ok(ClientMsg::CommandApprovalResponse { task_id, approved }) => {
                        let resp = CommandApprovalResponse {
                            task_id: task_id.clone(),
                            approved,
                        };
                        if waiter.writer(&task_id, InteractionResult::CommandApproval(resp)) {
                            tracing::info!(
                                "[ui_tool_socket] 已回传命令审批: session={}, task_id={}, approved={}",
                                session_id, task_id, approved
                            );
                        } else {
                            tracing::warn!(
                                "[ui_tool_socket] 命令审批无等待者(已超时/已过期): task_id={}",
                                task_id
                            );
                        }
                    }
                    Err(e) => tracing::warn!("[ui_tool_socket] 无法解析前端消息: {}", e),
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    state.ui_socket_hub.unregister(&session_id);
    forward.abort();
    tracing::info!("[ui_tool_socket] 前端连接关闭: session={}", session_id);
}
