//! ssh_controller — SSH 连接管理 + 终端操作 HTTP 控制器
//!
//! 对齐 Java SshConnectionController + SshTerminalController，共 22 个端点：
//!   /api/v1/ssh — create/update/delete/get/list/connect/disconnect
//!   /api/v1/ssh/terminal — open/exec/exec_channel/write/read/resize/close
//!   /api/v1/ssh/file — list/change_dir/upload/upload_dir/download/delete/rename/mkdir
//!
//! 错误码对齐 Java ResponseCode：
//!   SUCCESS="0000" / UN_ERROR="0001" / ILLEGAL_PARAMETER="0002"
//! 参数类错误（不能为空/不合法/不存在/未建立/已关闭）→ "0002"，其他 → "0001"

use std::time::Duration;

use axum::{
    extract::{Query, State},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};

use domain::ssh::{AuthType, ConnectionStatus, FileEntry, SshConnection, SshConnectionConfig};

use crate::http::agent_controller::AppState;
use crate::http::dto::*;

// ============================================================================
// Query 参数提取
// ============================================================================

#[derive(Deserialize)]
pub struct ConnectionIdQuery {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
}

#[derive(Deserialize)]
pub struct SessionIdQuery {
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

#[derive(Deserialize)]
pub struct UserIdQuery {
    #[serde(rename = "userId", default)]
    pub user_id: Option<String>,
}

// ============================================================================
// 路由组装
// ============================================================================

/// 创建 SSH 相关路由（带 /api/v1 前缀）
pub fn ssh_routes() -> Router<AppState> {
    Router::new()
        // SSH 连接管理
        .route("/api/v1/ssh/create_connection", post(create_connection))
        .route("/api/v1/ssh/update_connection", post(update_connection))
        .route("/api/v1/ssh/delete_connection", post(delete_connection))
        .route("/api/v1/ssh/get_connection", get(get_connection))
        .route("/api/v1/ssh/connection_list", get(connection_list))
        .route("/api/v1/ssh/connect", post(connect))
        .route("/api/v1/ssh/disconnect", post(disconnect))
        // SSH 终端操作
        .route("/api/v1/ssh/terminal/open", post(open_terminal))
        .route("/api/v1/ssh/terminal/exec", post(exec_command))
        // exec 模式：复用连接开独立 exec channel，不影响终端会话输入输出流
        .route("/api/v1/ssh/terminal/exec_channel", post(exec_command_channel))
        .route("/api/v1/ssh/terminal/write", post(write_terminal))
        .route("/api/v1/ssh/terminal/read", get(read_terminal))
        .route("/api/v1/ssh/terminal/resize", post(resize_terminal))
        .route("/api/v1/ssh/terminal/close", post(close_terminal))
        // SSH 文件管理（SFTP 资源管理器）
        .route("/api/v1/ssh/file/list", post(list_files))
        .route("/api/v1/ssh/file/change_dir", post(change_dir))
        .route("/api/v1/ssh/file/upload", post(upload_file))
        .route("/api/v1/ssh/file/upload_dir", post(upload_dir))
        .route("/api/v1/ssh/file/download", post(download_file))
        .route("/api/v1/ssh/file/delete", post(delete_file))
        .route("/api/v1/ssh/file/rename", post(rename_file))
        .route("/api/v1/ssh/file/mkdir", post(mkdir))
}

// ============================================================================
// 辅助函数
// ============================================================================

/// 判断错误消息是否为参数类（对齐 Java IllegalArgumentException/IllegalStateException）
fn is_param_error(msg: &str) -> bool {
    msg.contains("不能为空")
        || msg.contains("不合法")
        || msg.contains("不存在")
        || msg.contains("未建立")
        || msg.contains("已关闭")
}

/// 请求 DTO → 领域实体
fn to_entity(req: &SshConnectionRequest) -> SshConnection {
    SshConnection {
        id: None,
        connection_id: req.connection_id.clone().unwrap_or_default(),
        connection_name: req.connection_name.clone().unwrap_or_default(),
        host: req.host.clone().unwrap_or_default(),
        port: req.port.unwrap_or(0),
        username: req.username.clone().unwrap_or_default(),
        auth_type: AuthType::from_code(req.auth_type.unwrap_or(1)),
        password: req.password.clone(),
        private_key: req.private_key.clone(),
        encrypted: false,
        status: ConnectionStatus::Disconnected,
        user_id: req.user_id.clone().unwrap_or_default(),
        created_at: None,
        updated_at: None,
        deleted: false,
    }
}

/// 请求 DTO → 高级配置实体
fn to_config(req: &SshConnectionRequest) -> SshConnectionConfig {
    SshConnectionConfig {
        id: None,
        connection_id: String::new(),
        connect_timeout: req.connect_timeout.unwrap_or(0),
        keepalive_interval: req.keepalive_interval.unwrap_or(0),
        startup_command: req.startup_command.clone(),
        compression: req.compression.unwrap_or(false),
        strict_host_key_check: req.strict_host_key_check.unwrap_or(false),
        known_hosts: None,
        updated_at: None,
    }
}

/// 领域实体 → 响应 DTO
fn to_response(entity: &SshConnection) -> SshConnectionResponse {
    SshConnectionResponse {
        connection_id: entity.connection_id.clone(),
        connection_name: entity.connection_name.clone(),
        host: entity.host.clone(),
        port: entity.port,
        username: entity.username.clone(),
        auth_type: entity.auth_type.code(),
        status: entity.status.code(),
        encrypted: if entity.encrypted { 1 } else { 0 },
        user_id: entity.user_id.clone(),
        created_at: entity.created_at.clone(),
        updated_at: entity.updated_at.clone(),
    }
}

// ============================================================================
// SSH 连接管理 handler
// ============================================================================

/// 1. 创建连接
async fn create_connection(
    State(state): State<AppState>,
    Json(req): Json<SshConnectionRequest>,
) -> impl IntoResponse {
    let mut entity = to_entity(&req);
    let config = to_config(&req);

    // 若 connectionId 为空则预先生成（与 service 内逻辑一致，这里需要知道 id 以回查）
    if entity.connection_id.trim().is_empty() {
        entity.connection_id = uuid::Uuid::new_v4().simple().to_string();
    }
    let connection_id = entity.connection_id.clone();

    match state
        .ssh_connection_service
        .create_connection(entity, Some(config))
        .await
    {
        Ok(()) => {
            // 回查完整数据（含 DB 时间戳）
            match state
                .ssh_connection_service
                .get_connection(&connection_id)
                .await
            {
                Ok(Some(saved)) => {
                    Json(ApiResponse::ok(to_response(&saved))).into_response()
                }
                _ => Json(ApiResponse::<SshConnectionResponse>::err("0001", "未知失败")).into_response(),
            }
        }
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<SshConnectionResponse>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<SshConnectionResponse>::err("0001", "未知失败")).into_response()
            }
        }
    }
}

/// 2. 更新连接
async fn update_connection(
    State(state): State<AppState>,
    Json(req): Json<SshConnectionRequest>,
) -> impl IntoResponse {
    let entity = to_entity(&req);
    let config = to_config(&req);
    let connection_id = entity.connection_id.clone();

    match state
        .ssh_connection_service
        .update_connection(entity, Some(config))
        .await
    {
        Ok(()) => {
            // 查询更新后的完整数据返回（对齐 Java）
            match state
                .ssh_connection_service
                .get_connection(&connection_id)
                .await
            {
                Ok(Some(updated)) => {
                    Json(ApiResponse::ok(to_response(&updated))).into_response()
                }
                _ => Json(ApiResponse::<SshConnectionResponse>::err("0002", "连接不存在")).into_response(),
            }
        }
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<SshConnectionResponse>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<SshConnectionResponse>::err("0001", "未知失败")).into_response()
            }
        }
    }
}

/// 3. 删除连接
async fn delete_connection(
    State(state): State<AppState>,
    Query(q): Query<ConnectionIdQuery>,
) -> impl IntoResponse {
    match state
        .ssh_connection_service
        .delete_connection(&q.connection_id)
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<()>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<()>::err("0001", "未知失败")).into_response()
            }
        }
    }
}

/// 4. 查询单个连接
async fn get_connection(
    State(state): State<AppState>,
    Query(q): Query<ConnectionIdQuery>,
) -> impl IntoResponse {
    match state
        .ssh_connection_service
        .get_connection(&q.connection_id)
        .await
    {
        Ok(Some(entity)) => Json(ApiResponse::ok(to_response(&entity))).into_response(),
        Ok(None) => {
            Json(ApiResponse::<SshConnectionResponse>::err("0002", "连接不存在")).into_response()
        }
        Err(_) => Json(ApiResponse::<SshConnectionResponse>::err("0001", "未知失败")).into_response(),
    }
}

/// 5. 查询连接列表
async fn connection_list(
    State(state): State<AppState>,
    Query(q): Query<UserIdQuery>,
) -> impl IntoResponse {
    let user_id = q.user_id.as_deref().unwrap_or("default");
    match state
        .ssh_connection_service
        .get_connection_list(user_id)
        .await
    {
        Ok(entities) => {
            // 同步实际连接状态（对齐 Java：isConnected 与 status 不一致则纠正）
            let dto_list = futures::future::join_all(
                entities.into_iter().map(|mut entity| {
                    let svc = state.ssh_connection_service.clone();
                    async move {
                        let actually = svc.is_connected(&entity.connection_id).await;
                        if actually && entity.status != ConnectionStatus::Connected {
                            entity.status = ConnectionStatus::Connected;
                        } else if !actually && entity.status == ConnectionStatus::Connected {
                            entity.status = ConnectionStatus::Disconnected;
                        }
                        to_response(&entity)
                    }
                }),
            )
            .await;
            Json(ApiResponse::ok(dto_list)).into_response()
        }
        Err(_) => Json(ApiResponse::<Vec<SshConnectionResponse>>::err("0001", "未知失败")).into_response(),
    }
}

/// 6. 建立 SSH 连接
async fn connect(
    State(state): State<AppState>,
    Query(q): Query<ConnectionIdQuery>,
) -> impl IntoResponse {
    match state.ssh_connection_service.connect(&q.connection_id).await {
        Ok(true) => Json(ApiResponse::<()>::ok_void("连接成功")).into_response(),
        Ok(false) => Json(ApiResponse::<()>::err(
            "0001",
            "连接失败，请检查主机地址、端口和认证信息",
        ))
        .into_response(),
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<()>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<()>::err("0001", format!("连接失败: {}", msg))).into_response()
            }
        }
    }
}

/// 7. 断开 SSH 连接
async fn disconnect(
    State(state): State<AppState>,
    Query(q): Query<ConnectionIdQuery>,
) -> impl IntoResponse {
    match state.ssh_connection_service.disconnect(&q.connection_id).await {
        Ok(()) => Json(ApiResponse::<()>::ok_void("已断开连接")).into_response(),
        Err(e) => {
            Json(ApiResponse::<()>::err("0001", format!("断开连接失败: {}", e))).into_response()
        }
    }
}

// ============================================================================
// SSH 终端操作 handler
// ============================================================================

/// 8. 打开终端会话
async fn open_terminal(
    State(state): State<AppState>,
    Json(req): Json<TerminalOpenRequest>,
) -> impl IntoResponse {
    let cols = req.cols.unwrap_or(120);
    let rows = req.rows.unwrap_or(24);

    match state
        .ssh_terminal_service
        .open_terminal(&req.connection_id, cols, rows)
        .await
    {
        Ok(session) => {
            let session_id = session.session_id.clone();
            let connection_id = session.connection_id.clone();

            // 等待初始输出（对齐 Java waitForInitialOutput：drain 缓冲区）
            let mut initial_output = state
                .ssh_terminal_service
                .read_terminal(&session_id)
                .await
                .unwrap_or_default();
            if !initial_output.is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
                if let Ok(more) = state.ssh_terminal_service.read_terminal(&session_id).await {
                    initial_output.push_str(&more);
                }
            }

            Json(ApiResponse::ok(TerminalOpenResponse {
                session_id,
                connection_id,
                initial_output,
            }))
            .into_response()
        }
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<TerminalOpenResponse>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<TerminalOpenResponse>::err(
                    "0001",
                    format!("打开终端失败: {}", msg),
                ))
                .into_response()
            }
        }
    }
}

/// 9. 执行命令
async fn exec_command(
    State(state): State<AppState>,
    Json(req): Json<TerminalExecRequest>,
) -> impl IntoResponse {
    match state
        .ssh_terminal_service
        .execute_command(&req.session_id, &req.command)
        .await
    {
        Ok(output) => Json(ApiResponse::ok(TerminalExecResponse { output })).into_response(),
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<TerminalExecResponse>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<TerminalExecResponse>::err(
                    "0001",
                    format!("执行命令失败: {}", msg),
                ))
                .into_response()
            }
        }
    }
}

/// 10. 执行命令（exec 模式）
///
/// 复用 connectionId 对应的已建立 SSH 连接，新开独立 exec channel（无 PTY）执行，
/// 不经过任何终端会话的输出缓冲区，与终端模式的输入输出流互不影响。
async fn exec_command_channel(
    State(state): State<AppState>,
    Json(req): Json<TerminalExecChannelRequest>,
) -> impl IntoResponse {
    match state
        .ssh_terminal_service
        .execute_command_exec(&req.connection_id, &req.command)
        .await
    {
        Ok(output) => Json(ApiResponse::ok(TerminalExecResponse { output })).into_response(),
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<TerminalExecResponse>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<TerminalExecResponse>::err(
                    "0001",
                    format!("执行命令失败: {}", msg),
                ))
                .into_response()
            }
        }
    }
}

/// 10b. 写入终端
async fn write_terminal(
    State(state): State<AppState>,
    Json(req): Json<TerminalWriteRequest>,
) -> impl IntoResponse {
    match state
        .ssh_terminal_service
        .write_terminal(&req.session_id, &req.input)
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<()>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<()>::err("0001", format!("写入终端失败: {}", msg))).into_response()
            }
        }
    }
}

/// 11. 读取终端
async fn read_terminal(
    State(state): State<AppState>,
    Query(q): Query<SessionIdQuery>,
) -> impl IntoResponse {
    match state.ssh_terminal_service.read_terminal(&q.session_id).await {
        Ok(output) => Json(ApiResponse::ok(TerminalReadResponse { output })).into_response(),
        Err(e) => {
            let msg = e.to_string();
            if is_param_error(&msg) {
                Json(ApiResponse::<TerminalReadResponse>::err("0002", msg)).into_response()
            } else {
                Json(ApiResponse::<TerminalReadResponse>::err(
                    "0001",
                    format!("读取终端失败: {}", msg),
                ))
                .into_response()
            }
        }
    }
}

/// 12. 调整终端大小
async fn resize_terminal(
    State(state): State<AppState>,
    Json(req): Json<TerminalResizeRequest>,
) -> impl IntoResponse {
    match state
        .ssh_terminal_service
        .resize_terminal(&req.session_id, req.cols, req.rows)
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => {
            Json(ApiResponse::<()>::err("0001", format!("调整终端大小失败: {}", e))).into_response()
        }
    }
}

/// 13. 关闭终端会话
async fn close_terminal(
    State(state): State<AppState>,
    Query(q): Query<SessionIdQuery>,
) -> impl IntoResponse {
    state.ssh_terminal_service.close_terminal(&q.session_id).await;
    Json(ApiResponse::<()>::ok_void("success")).into_response()
}

// ============================================================================
// SSH 文件管理（SFTP 资源管理器）
// ============================================================================

/// domain 文件条目 → 响应 DTO
fn to_file_entry_response(entry: FileEntry) -> FileEntryResponse {
    FileEntryResponse {
        name: entry.name,
        path: entry.path,
        is_dir: entry.is_dir,
        size: entry.size,
        modified_at: entry.modified_at,
        permissions: entry.permissions,
    }
}

/// 文件操作错误 → 统一响应（参数类错误透传原文并使用 0002，其余包装为 0001）
fn file_error<T: Serialize>(err: impl std::fmt::Display, action: &str) -> axum::response::Response {
    let message = err.to_string();
    if is_param_error(&message) {
        Json(ApiResponse::<T>::err("0002", message)).into_response()
    } else {
        Json(ApiResponse::<T>::err(
            "0001",
            format!("{action}: {message}"),
        ))
        .into_response()
    }
}

/// 14. 列目录（path 为空时使用该连接缓存的 cwd）
async fn list_files(
    State(state): State<AppState>,
    Json(req): Json<FileListRequest>,
) -> impl IntoResponse {
    match state
        .ssh_file_service
        .list_dir(&req.connection_id, req.path.as_deref())
        .await
    {
        Ok((path, entries)) => Json(ApiResponse::ok(FileListResponse {
            path,
            entries: entries.into_iter().map(to_file_entry_response).collect(),
        }))
        .into_response(),
        Err(e) => file_error::<FileListResponse>(e, "列目录失败"),
    }
}

/// 15. 切换目录（校验存在性并更新 cwd 缓存）
async fn change_dir(
    State(state): State<AppState>,
    Json(req): Json<FileChangeDirRequest>,
) -> impl IntoResponse {
    match state
        .ssh_file_service
        .change_directory(&req.connection_id, req.path.as_deref())
        .await
    {
        Ok(path) => Json(ApiResponse::ok(FileChangeDirResponse { path })).into_response(),
        Err(e) => file_error::<FileChangeDirResponse>(e, "切换目录失败"),
    }
}

/// 16. 上传文件
async fn upload_file(
    State(state): State<AppState>,
    Json(req): Json<FileUploadRequest>,
) -> impl IntoResponse {
    match state
        .ssh_file_service
        .upload_file(
            &req.connection_id,
            &req.local_path,
            req.remote_path.as_deref(),
        )
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => file_error::<()>(e, "上传文件失败"),
    }
}

/// 17. 上传目录（递归）
async fn upload_dir(
    State(state): State<AppState>,
    Json(req): Json<FileUploadRequest>,
) -> impl IntoResponse {
    match state
        .ssh_file_service
        .upload_dir(
            &req.connection_id,
            &req.local_path,
            req.remote_path.as_deref(),
        )
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => file_error::<()>(e, "上传目录失败"),
    }
}

/// 18. 下载文件
async fn download_file(
    State(state): State<AppState>,
    Json(req): Json<FileDownloadRequest>,
) -> impl IntoResponse {
    match state
        .ssh_file_service
        .download_file(&req.connection_id, &req.remote_path, &req.local_path)
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => file_error::<()>(e, "下载文件失败"),
    }
}

/// 19. 删除文件或目录（recursive 默认 false）
async fn delete_file(
    State(state): State<AppState>,
    Json(req): Json<FileDeleteRequest>,
) -> impl IntoResponse {
    match state
        .ssh_file_service
        .remove(&req.connection_id, &req.path, req.recursive.unwrap_or(false))
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => file_error::<()>(e, "删除失败"),
    }
}

/// 20. 重命名/移动
async fn rename_file(
    State(state): State<AppState>,
    Json(req): Json<FileRenameRequest>,
) -> impl IntoResponse {
    match state
        .ssh_file_service
        .rename(&req.connection_id, &req.old_path, &req.new_path)
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => file_error::<()>(e, "重命名失败"),
    }
}

/// 21. 新建目录
async fn mkdir(
    State(state): State<AppState>,
    Json(req): Json<FileMkdirRequest>,
) -> impl IntoResponse {
    match state
        .ssh_file_service
        .create_dir(&req.connection_id, &req.path)
        .await
    {
        Ok(()) => Json(ApiResponse::<()>::ok_void("success")).into_response(),
        Err(e) => file_error::<()>(e, "新建目录失败"),
    }
}
