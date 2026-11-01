//! server/approval — 人工审批共享助手(命令 / 文件写操作通用)
//!
//! ssh_tool(executeCommand 命令守卫) 与 file_tool(writeFile/editFile/appendFile
//! 文件守卫) 的审批逻辑完全同构:登记等待槽位 → 经 UiChoiceChannel 推送前端
//! 审批面板 → 挂起等待用户点选(超时视为拒绝)。抽取为本模块避免两份复制。
//!
//! 复用现有 `CommandApprovalRequest`(command 字段承载操作文本:命令原文或
//! `writeFile /path` 形式的文件操作描述)与前端审批面板,前端零改动。

use std::time::Duration;

use uuid::Uuid;

use crate::agent::service::interaction::{
    CommandApprovalRequest, InteractionResult, UiChoiceChannel,
};
use crate::agent::service::waiter_service::WaiterService;
use crate::ssh::service::GuardMode;

/// 审批等待的最长时长(秒):与 choose 对齐,超时视为拒绝,避免工具永久挂起
pub const APPROVAL_TIMEOUT_SECS: u64 = 300;

/// 请求前端人工审批,返回用户是否批准
///
/// - chat_session_id 为空 → `Err(...)`:无法定位前端连接,安全拒绝
/// - `waiter.put(task_id)` → `ui.notify_command_approval` 返回 false →
///   `waiter.cancel` → `Err(...)`:前端确认渠道不可用(未建立 WebSocket)
/// - `timeout(300s, rx)`:
///   - `CommandApproval(resp)` 且 `approved` → `Ok(true)` 批准执行
///   - `approved=false` / 连接关闭(rx 被丢弃) / 超时 / Choose 变体(防御)
///     → `Ok(false)` 拒绝执行
pub async fn request_approval(
    waiter: &WaiterService,
    ui: &dyn UiChoiceChannel,
    chat_session_id: Option<&str>,
    action_text: &str,
    reason: &str,
    mode: GuardMode,
) -> Result<bool, String> {
    // 无会话上下文:无法定位前端连接,安全拒绝
    let session_id = match chat_session_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => {
            return Err("操作需要人工确认,但当前会话上下文缺失".to_string());
        }
    };

    // 登记等待槽位并推送审批请求
    let task_id = Uuid::new_v4().to_string();
    let rx = waiter.put(task_id.clone());
    let req = CommandApprovalRequest {
        task_id: task_id.clone(),
        command: action_text.to_string(),
        reason: reason.to_string(),
        mode: mode.as_str().to_string(),
    };
    if !ui.notify_command_approval(&session_id, req).await {
        waiter.cancel(&task_id);
        return Err("前端确认渠道不可用(未建立 WebSocket 连接)".to_string());
    }

    // 挂起等待用户审批(超时/连接关闭均视为拒绝)
    match tokio::time::timeout(Duration::from_secs(APPROVAL_TIMEOUT_SECS), rx).await {
        Ok(Ok(InteractionResult::CommandApproval(resp))) => Ok(resp.approved),
        // 连接关闭(等待槽位被撤销)/ 超时:视为拒绝
        Ok(Err(_)) => Ok(false),
        // 防御:收到非审批类交互结果(协议错乱),视为拒绝
        Ok(Ok(_)) => {
            waiter.cancel(&task_id);
            Ok(false)
        }
        Err(_) => {
            waiter.cancel(&task_id);
            Ok(false)
        }
    }
}
