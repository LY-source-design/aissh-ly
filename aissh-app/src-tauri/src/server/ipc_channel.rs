//! IpcUiChannel — `UiChoiceChannel` 的纯 IPC 自实现
//!
//! 回传链路：工具请求 → IpcUiChannel → mpsc → ws_connect 的转发任务 →
//! tauri::ipc::Channel<String> → 前端 WebSocket 补丁（onmessage）。
//! 上行链路：前端 ws_send → waiter_service.writer(...)。
//!
//! 帧 JSON 字段与 tigger/src/http/ui_tool_socket.rs:83-103 逐字段对齐。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use domain::agent::{
    CommandApprovalRequest, ChooseRequest, UiChoiceChannel,
};
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::mpsc;

/// session_id → 前端连接发送端（覆盖旧连接，语义同 tigger 的 UiSocketHub）
pub struct IpcUiChannel {
    conns: Mutex<HashMap<String, mpsc::UnboundedSender<String>>>,
}

impl Default for IpcUiChannel {
    fn default() -> Self {
        Self {
            conns: Mutex::new(HashMap::new()),
        }
    }
}

impl IpcUiChannel {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册前端连接（覆盖同 session 旧连接）
    pub fn register(&self, session_id: String, tx: mpsc::UnboundedSender<String>) {
        self.conns.lock().insert(session_id, tx);
    }

    /// 注销前端连接
    pub fn unregister(&self, session_id: &str) {
        self.conns.lock().remove(session_id);
    }

    /// 向指定会话推送一帧（返回是否送达）
    fn push_frame(&self, session_id: &str, frame: String) -> bool {
        let conns = self.conns.lock();
        match conns.get(session_id) {
            Some(tx) => tx.send(frame).is_ok(),
            None => false,
        }
    }
}

#[async_trait]
impl UiChoiceChannel for IpcUiChannel {
    /// 方案选择请求推送（字段与 ui_tool_socket.rs:83-93 对齐）
    async fn notify_choose(&self, session_id: &str, req: ChooseRequest) -> bool {
        let frame = json!({
            "type": "choose_request",
            "taskId": req.task_id,
            "question": req.question,
            "options": req.options,
        })
        .to_string();
        self.push_frame(session_id, frame)
    }

    /// 命令审批请求推送（字段与 ui_tool_socket.rs:95-103 对齐）
    async fn notify_command_approval(
        &self,
        session_id: &str,
        req: CommandApprovalRequest,
    ) -> bool {
        let frame = json!({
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

/// 供 ipc::ws_connect 转发任务在连接断开时注销用
pub type SharedUiChannel = Arc<IpcUiChannel>;
