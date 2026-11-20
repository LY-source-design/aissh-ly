//! dto — HTTP 请求/响应 DTO（serde, 字段名对齐 Java 端 camelCase）
//!
//! 对照 aissh-api 的：
//! - ChatRequestDTO
//! - CreateSessionRequestDTO / CreateSessionResponseDTO
//! - ChatResponseDTO / AiAgentConfigResponseDTO
//! - Response<T> 统一包装

use serde::{Deserialize, Serialize};

use domain::ssh::{DiskInfo, MemUsage, NetInfo, ProcInfo, ServerStats};

// ============================================================================
// 请求 DTO
// ============================================================================

/// 非流式/流式对话请求体
#[derive(Debug, Deserialize)]
pub struct ChatRequest {
    /// 目标 agent id
    #[serde(rename = "agentId")]
    pub agent_id: String,
    /// 用户标识
    #[serde(rename = "userId")]
    pub user_id: String,
    /// 会话 id（为空则自动生成）
    #[serde(rename = "sessionId")]
    pub session_id: Option<String>,
    /// 用户消息
    pub message: String,
    /// SSH 终端会话 id（对齐 Java ChatRequestDTO.terminalSessionId）
    /// 从 HTTP 请求传入,经 AgentRunner → EventAgent 透传到 agent 执行层
    #[serde(rename = "terminalSessionId")]
    pub terminal_session_id: Option<String>,
    /// 命令拦截模式（前端选择，随请求上传；缺失/非法按 rules）
    /// 服务端按 sessionId 暂存于 GuardModeStore,sshExecute 工具执行时读取
    #[serde(rename = "guardMode", default)]
    pub guard_mode: Option<String>,
}

/// 创建会话请求体
#[derive(Debug, Deserialize)]
pub struct CreateSessionRequest {
    #[serde(rename = "agentId")]
    pub agent_id: String,
    #[serde(rename = "userId")]
    pub user_id: String,
}

// ============================================================================
// 响应 DTO
// ============================================================================

/// 统一响应包装（对应 Java Response<T> { code, info, data }）
#[derive(Debug, Serialize)]
pub struct ApiResponse<T: Serialize> {
    pub code: String,
    pub info: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
}

impl<T: Serialize> ApiResponse<T> {
    pub fn ok(data: T) -> Self {
        Self {
            code: "0000".into(),
            info: "success".into(),
            data: Some(data),
        }
    }

    pub fn err(code: impl Into<String>, info: impl Into<String>) -> ApiResponse<T> {
        Self {
            code: code.into(),
            info: info.into(),
            data: None,
        }
    }
}

/// Agent 配置列表项
#[derive(Debug, Serialize)]
pub struct AiAgentConfigResponse {
    #[serde(rename = "agentId")]
    pub agent_id: String,
    #[serde(rename = "agentName")]
    pub agent_name: String,
    #[serde(rename = "agentDesc")]
    pub agent_desc: String,
}

/// 创建会话响应
#[derive(Debug, Serialize)]
pub struct CreateSessionResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

/// 非流式对话响应
#[derive(Debug, Serialize)]
pub struct ChatResponse {
    pub content: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

// ============================================================================
// 历史会话查询 DTO（查询指定 sessionId 的长期记忆消息）
// ============================================================================

/// 历史会话查询参数
#[derive(Debug, Deserialize)]
pub struct SessionHistoryQuery {
    #[serde(rename = "sessionId", default)]
    pub session_id: Option<String>,
    /// 返回条数上限（缺省/0 用默认值，按时间正序返回）
    #[serde(default)]
    pub limit: Option<usize>,
}

/// 历史会话单条消息
#[derive(Debug, Serialize)]
pub struct SessionHistoryMessageResponse {
    /// 角色：user / assistant / tool / system / trace
    ///
    /// `trace` 行为子代理透出事件的展示用记录（content 为单条 AgentEvent JSON），
    /// 客户端据此回放派发卡/子分组/嵌套工具卡；不进入模型上下文。
    pub role: String,
    /// 文本内容（工具调用/结果时可为空）
    pub content: String,
    #[serde(rename = "toolName", skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(rename = "toolArgs", skip_serializing_if = "Option::is_none")]
    pub tool_args: Option<String>,
    #[serde(rename = "toolResult", skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<String>,
    /// 落库时间（本地时区字符串）；前端历史渲染用作时间戳，与流式接收渲染的消息头一致
    #[serde(rename = "createdAt", skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// 会话清单查询参数（按用户列出其所有会话）
#[derive(Debug, Deserialize)]
pub struct SessionListQuery {
    #[serde(rename = "userId", default)]
    pub user_id: Option<String>,
}

/// 会话清单条目
#[derive(Debug, Serialize)]
pub struct SessionMetaResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    #[serde(rename = "userId")]
    pub user_id: String,
    #[serde(rename = "agentId")]
    pub agent_id: String,
    /// 会话标题（首轮用户问题前缀截断）
    pub title: String,
    #[serde(rename = "createdAt", skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(rename = "updatedAt", skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

// ============================================================================
// SSH 连接管理 DTO（对齐 Java SshConnectionRequestDTO / SshConnectionResponseDTO）
// ============================================================================

/// SSH 连接请求 DTO（创建/更新共用，字段均可空——校验由实体 validate 负责）
#[derive(Debug, Deserialize)]
pub struct SshConnectionRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: Option<String>,
    #[serde(rename = "connectionName")]
    pub connection_name: Option<String>,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub username: Option<String>,
    #[serde(rename = "authType")]
    pub auth_type: Option<i32>,
    pub password: Option<String>,
    /// 私钥文件在服务端的保存路径（由 /ssh/upload_key 上传后返回；后端只存路径，不存私钥内容本身）
    #[serde(rename = "privateKey")]
    pub private_key: Option<String>,
    #[serde(rename = "userId")]
    pub user_id: Option<String>,
    #[serde(rename = "connectTimeout")]
    pub connect_timeout: Option<i32>,
    #[serde(rename = "keepaliveInterval")]
    pub keepalive_interval: Option<i32>,
    #[serde(rename = "startupCommand")]
    pub startup_command: Option<String>,
    pub compression: Option<bool>,
    #[serde(rename = "strictHostKeyCheck")]
    pub strict_host_key_check: Option<bool>,
}

/// SSH 连接响应 DTO
#[derive(Debug, Serialize)]
pub struct SshConnectionResponse {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    #[serde(rename = "connectionName")]
    pub connection_name: String,
    pub host: String,
    pub port: i32,
    pub username: String,
    #[serde(rename = "authType")]
    pub auth_type: i32,
    pub status: i32,
    pub encrypted: i32,
    /// 私钥文件保存路径（仅路径、不含私钥内容；密码认证时为 None）
    #[serde(rename = "privateKey", skip_serializing_if = "Option::is_none")]
    pub private_key: Option<String>,
    #[serde(rename = "userId")]
    pub user_id: String,
    #[serde(rename = "createdAt", skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(rename = "updatedAt", skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// 私钥文件上传响应
#[derive(Debug, Serialize)]
pub struct KeyUploadResponse {
    /// 私钥文件在服务端的保存路径（连接配置仅保存该路径）
    pub path: String,
}

// ============================================================================
// SSH 终端操作 DTO（对齐 Java Terminal*DTO）
// ============================================================================

/// 打开终端请求
#[derive(Debug, Deserialize)]
pub struct TerminalOpenRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    pub cols: Option<u32>,
    pub rows: Option<u32>,
}

/// 打开终端响应
#[derive(Debug, Serialize)]
pub struct TerminalOpenResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    #[serde(rename = "initialOutput")]
    pub initial_output: String,
}

/// 执行命令请求
#[derive(Debug, Deserialize)]
pub struct TerminalExecRequest {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub command: String,
}

/// 执行命令响应
#[derive(Debug, Serialize)]
pub struct TerminalExecResponse {
    pub output: String,
}

/// exec 模式执行命令请求（复用已建立连接，独立 exec channel，不影响终端会话）
#[derive(Debug, Deserialize)]
pub struct TerminalExecChannelRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    pub command: String,
}

/// 写入终端请求
#[derive(Debug, Deserialize)]
pub struct TerminalWriteRequest {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub input: String,
}

/// 读取终端响应
#[derive(Debug, Serialize)]
pub struct TerminalReadResponse {
    pub output: String,
}

/// 调整终端大小请求
#[derive(Debug, Deserialize)]
pub struct TerminalResizeRequest {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub cols: u32,
    pub rows: u32,
}

// ============================================================================
// SSH 文件管理 DTO（SFTP 资源管理器，对齐 FinalShell 文件列表）
// ============================================================================

/// 列目录请求（path 为空时使用 cwd 缓存）
#[derive(Debug, Deserialize)]
pub struct FileListRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    pub path: Option<String>,
}

/// 切换目录请求
#[derive(Debug, Deserialize)]
pub struct FileChangeDirRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    pub path: Option<String>,
}

/// 上传文件/目录请求（remote_path 为空时落到 cwd + 本地名称）
#[derive(Debug, Deserialize)]
pub struct FileUploadRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    #[serde(rename = "localPath")]
    pub local_path: String,
    #[serde(rename = "remotePath")]
    pub remote_path: Option<String>,
}

/// 下载文件请求
#[derive(Debug, Deserialize)]
pub struct FileDownloadRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    #[serde(rename = "remotePath")]
    pub remote_path: String,
    #[serde(rename = "localPath")]
    pub local_path: String,
}

/// 删除请求
#[derive(Debug, Deserialize)]
pub struct FileDeleteRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    pub path: String,
    pub recursive: Option<bool>,
}

/// 重命名请求
#[derive(Debug, Deserialize)]
pub struct FileRenameRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    #[serde(rename = "oldPath")]
    pub old_path: String,
    #[serde(rename = "newPath")]
    pub new_path: String,
}

/// 新建目录请求
#[derive(Debug, Deserialize)]
pub struct FileMkdirRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
    pub path: String,
}

/// 文件条目响应
#[derive(Debug, Serialize)]
pub struct FileEntryResponse {
    pub name: String,
    pub path: String,
    #[serde(rename = "isDir")]
    pub is_dir: bool,
    pub size: u64,
    #[serde(rename = "modifiedAt")]
    pub modified_at: Option<i64>,
    pub permissions: Option<u32>,
}

/// 列目录响应
#[derive(Debug, Serialize)]
pub struct FileListResponse {
    pub path: String,
    pub entries: Vec<FileEntryResponse>,
}

/// 切换目录响应
#[derive(Debug, Serialize)]
pub struct FileChangeDirResponse {
    pub path: String,
}

// ============================================================================
// 服务器性能状态 DTO（ServerStatsPanel，字段名与前端 TS 对齐 camelCase）
// ============================================================================

/// 服务器性能状态查询请求
#[derive(Debug, Deserialize)]
pub struct SystemStatsRequest {
    #[serde(rename = "connectionId")]
    pub connection_id: String,
}

/// 内存/交换/CPU 用量响应（字节；CPU 的 used/total 为采样间隔 jiffies 差值）
#[derive(Debug, Serialize)]
pub struct MemUsageResponse {
    pub used: u64,
    pub total: u64,
    pub percent: f64,
}

/// 网络接口速率响应（rx_bps/tx_bps 为字节/秒）
#[derive(Debug, Serialize)]
pub struct NetInfoResponse {
    pub iface: String,
    #[serde(rename = "rxBps")]
    pub rx_bps: u64,
    #[serde(rename = "txBps")]
    pub tx_bps: u64,
}

/// 磁盘挂载点用量响应
#[derive(Debug, Serialize)]
pub struct DiskInfoResponse {
    pub path: String,
    pub avail: u64,
    pub total: u64,
    pub percent: f64,
}

/// Top 进程响应
#[derive(Debug, Serialize)]
pub struct ProcInfoResponse {
    #[serde(rename = "memMb")]
    pub mem_mb: f64,
    #[serde(rename = "cpuPercent")]
    pub cpu_percent: f64,
    pub command: String,
}

/// 服务器性能状态响应
#[derive(Debug, Serialize)]
pub struct SystemStatsResponse {
    pub ip: String,
    #[serde(rename = "uptimeSecs")]
    pub uptime_secs: u64,
    /// 1/5/15 分钟平均负载
    pub load: [f64; 3],
    pub cpu: MemUsageResponse,
    pub mem: MemUsageResponse,
    pub swap: MemUsageResponse,
    pub net: NetInfoResponse,
    #[serde(rename = "latencyMs", skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
    pub disks: Vec<DiskInfoResponse>,
    pub procs: Vec<ProcInfoResponse>,
}

impl From<ServerStats> for SystemStatsResponse {
    fn from(s: ServerStats) -> Self {
        SystemStatsResponse {
            ip: s.ip,
            uptime_secs: s.uptime_secs,
            load: s.load,
            cpu: s.cpu.into(),
            mem: s.mem.into(),
            swap: s.swap.into(),
            net: s.net.into(),
            latency_ms: s.latency_ms,
            disks: s.disks.into_iter().map(Into::into).collect(),
            procs: s.procs.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<MemUsage> for MemUsageResponse {
    fn from(m: MemUsage) -> Self {
        MemUsageResponse {
            used: m.used,
            total: m.total,
            percent: m.percent,
        }
    }
}

impl From<NetInfo> for NetInfoResponse {
    fn from(n: NetInfo) -> Self {
        NetInfoResponse {
            iface: n.iface,
            rx_bps: n.rx_bps,
            tx_bps: n.tx_bps,
        }
    }
}

impl From<DiskInfo> for DiskInfoResponse {
    fn from(d: DiskInfo) -> Self {
        DiskInfoResponse {
            path: d.path,
            avail: d.avail,
            total: d.total,
            percent: d.percent,
        }
    }
}

impl From<ProcInfo> for ProcInfoResponse {
    fn from(p: ProcInfo) -> Self {
        ProcInfoResponse {
            mem_mb: p.mem_mb,
            cpu_percent: p.cpu_percent,
            command: p.command,
        }
    }
}

// ============================================================================
// 无数据成功响应（对齐 Java Response<Void>）
// ============================================================================

impl ApiResponse<()> {
    /// 无 data 字段的成功响应（data=None，不会被序列化）
    pub fn ok_void(info: impl Into<String>) -> Self {
        Self {
            code: "0000".into(),
            info: info.into(),
            data: None,
        }
    }
}
