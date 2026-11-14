//! SSH 领域实体（对齐 Java SshConnectionEntity / SshConnectionConfigEntity / TerminalSessionEntity）

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};

/// 认证方式（对齐 Java AuthTypeEnum）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthType {
    /// 密码认证
    Password,
    /// 私钥认证
    PrivateKey,
}

impl AuthType {
    /// 持久化编码（对齐 Java AuthTypeEnum#getCode）
    pub fn code(self) -> i32 {
        match self {
            AuthType::Password => 1,
            AuthType::PrivateKey => 2,
        }
    }

    /// 从持久化编码还原（未知值按密码处理，对齐 Java fromCode）
    pub fn from_code(code: i32) -> AuthType {
        match code {
            2 => AuthType::PrivateKey,
            _ => AuthType::Password,
        }
    }
}

/// 连接状态（对齐 Java ConnectionStatusEnum）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// 未连接
    Disconnected,
    /// 已连接
    Connected,
    /// 连接中
    Connecting,
    /// 连接失败
    Failed,
}

impl ConnectionStatus {
    /// 持久化编码（对齐 Java ConnectionStatusEnum#getCode）
    pub fn code(self) -> i32 {
        match self {
            ConnectionStatus::Disconnected => 0,
            ConnectionStatus::Connected => 1,
            ConnectionStatus::Connecting => 2,
            ConnectionStatus::Failed => 3,
        }
    }

    /// 从持久化编码还原（未知值按未连接处理，对齐 Java fromCode）
    pub fn from_code(code: i32) -> ConnectionStatus {
        match code {
            1 => ConnectionStatus::Connected,
            2 => ConnectionStatus::Connecting,
            3 => ConnectionStatus::Failed,
            _ => ConnectionStatus::Disconnected,
        }
    }
}

/// 当前毫秒时间戳（终端会话活跃时间用，无需第三方时间库）
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// SSH 连接实体（对齐 Java SshConnectionEntity）
///
/// 密码在实体层持有明文；private_key 为服务端私钥文件路径（私钥内容不落库）；
/// 加解密由基础设施仓储负责（对齐 Java repository.toPO/toEntity）。
#[derive(Debug, Clone)]
pub struct SshConnection {
    pub id: Option<i64>,
    pub connection_id: String,
    pub connection_name: String,
    pub host: String,
    pub port: i32,
    pub username: String,
    pub auth_type: AuthType,
    pub password: Option<String>,
    /// 私钥文件在服务端的保存路径（由 /ssh/upload_key 上传后回传，不存私钥内容本身）
    pub private_key: Option<String>,
    /// 凭据是否已加密存储（对齐 PO.encrypted，出入库时由仓储维护）
    pub encrypted: bool,
    pub status: ConnectionStatus,
    pub user_id: String,
    /// ISO 字符串时间（由 SQLite CURRENT_TIMESTAMP 生成）
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub deleted: bool,
}

impl SshConnection {
    /// 校验必填字段（对齐 Java SshConnectionEntity#validate）
    pub fn validate(&self) -> Result<()> {
        if self.connection_name.trim().is_empty() {
            bail!("连接名称不能为空");
        }
        if self.host.trim().is_empty() {
            bail!("主机地址不能为空");
        }
        if self.port <= 0 || self.port > 65535 {
            bail!("端口号不合法");
        }
        if self.username.trim().is_empty() {
            bail!("用户名不能为空");
        }
        Ok(())
    }
}

/// SSH 连接高级配置实体（对齐 Java SshConnectionConfigEntity）
#[derive(Debug, Clone)]
pub struct SshConnectionConfig {
    pub id: Option<i64>,
    pub connection_id: String,
    pub connect_timeout: i32,
    pub keepalive_interval: i32,
    pub startup_command: Option<String>,
    pub compression: bool,
    pub strict_host_key_check: bool,
    pub known_hosts: Option<String>,
    pub updated_at: Option<String>,
}

impl SshConnectionConfig {
    /// 补默认值（对齐 Java SshConnectionConfigEntity#withDefaults）
    pub fn with_defaults(&mut self) {
        if self.connect_timeout <= 0 {
            self.connect_timeout = 10;
        }
        if self.keepalive_interval <= 0 {
            self.keepalive_interval = 60;
        }
        // compression / strict_host_key_check 为 bool，无需默认值（false / true 由请求默认）
    }
}

/// 命令执行结果（UUID marker 完成判定模式）
#[derive(Debug, Clone)]
pub struct CommandExecResult {
    /// 清理后的命令输出（已去除命令回显 / prompt / ANSI / marker 行）
    pub output: String,
    /// 远程退出码（随 marker 解析得到；超时未收到 marker 时为 None）
    pub exit_code: Option<i32>,
    /// 是否超时（true 时命令可能仍在远程继续执行，后续命令存在交错风险）
    pub timed_out: bool,
}

/// 终端会话实体（对齐 Java TerminalSessionEntity，仅内存态，不落库）
#[derive(Debug, Clone)]
pub struct TerminalSession {
    /// 会话ID
    pub session_id: String,
    /// SSH连接ID
    pub connection_id: String,
    /// 终端列数
    pub cols: u32,
    /// 终端行数
    pub rows: u32,
    /// 通道ID（russh ChannelId 调试信息）
    pub channel_id: Option<String>,
    /// 会话状态: 0-未激活, 1-活跃, 2-已关闭
    pub status: i32,
    /// 创建时间（毫秒时间戳）
    pub created_at: i64,
    /// 最后活跃时间（毫秒时间戳）
    pub last_active_at: i64,
}

impl TerminalSession {
    /// 新建活跃会话（对齐 Java builder 默认 status=1）
    pub fn new(session_id: String, connection_id: String, cols: u32, rows: u32) -> Self {
        let now = now_millis();
        TerminalSession {
            session_id,
            connection_id,
            cols,
            rows,
            channel_id: None,
            status: 1,
            created_at: now,
            last_active_at: now,
        }
    }

    /// 会话是否有效（对齐 Java TerminalSessionEntity#isActive）
    pub fn is_active(&self) -> bool {
        self.status == 1 && !self.session_id.is_empty()
    }

    /// 更新最后活跃时间（对齐 Java TerminalSessionEntity#touch）
    pub fn touch(&mut self) {
        self.last_active_at = now_millis();
    }
}

/// 远程文件条目实体（SFTP 文件管理，对齐 FinalShell 资源管理器条目）
#[derive(Debug, Clone)]
pub struct FileEntry {
    /// 文件名（不含路径）
    pub name: String,
    /// 规范化绝对路径
    pub path: String,
    /// 是否目录
    pub is_dir: bool,
    /// 文件大小（字节；目录为 0）
    pub size: u64,
    /// 修改时间（Unix 秒；远程未提供时为 None）
    pub modified_at: Option<i64>,
    /// 权限位（原始 mode；远程未提供时为 None）
    pub permissions: Option<u32>,
}

/// 远程文件内容实体（SFTP 内容读取，供 AI 文件工具 readFile 使用）
#[derive(Debug, Clone)]
pub struct FileContent {
    /// 规范化绝对路径
    pub path: String,
    /// 读取到的文本内容（超过 max_bytes 时截断）
    pub content: String,
    /// 远程文件总大小（字节，未截断前的完整大小）
    pub size: u64,
    /// 内容是否因超过 max_bytes 被截断
    pub truncated: bool,
}

/// 内存/交换分区用量（字节 + 百分比）
#[derive(Debug, Clone, Default)]
pub struct MemUsage {
    /// 已用字节数
    pub used: u64,
    /// 总字节数
    pub total: u64,
    /// 用量百分比（0-100，total 为 0 时为 0）
    pub percent: f64,
}

/// 网络接口速率（经两次采样差值计算，单位：字节/秒）
#[derive(Debug, Clone)]
pub struct NetInfo {
    /// 接口名（取流量最大的非 lo 网口，如 eth0）
    pub iface: String,
    /// 下行速率（字节/秒）
    pub rx_bps: u64,
    /// 上行速率（字节/秒）
    pub tx_bps: u64,
}

/// 磁盘挂载点用量
#[derive(Debug, Clone)]
pub struct DiskInfo {
    /// 挂载路径
    pub path: String,
    /// 可用字节数
    pub avail: u64,
    /// 总字节数
    pub total: u64,
    /// 用量百分比（0-100）
    pub percent: f64,
}

/// Top 进程条目
#[derive(Debug, Clone)]
pub struct ProcInfo {
    /// 物理内存占用（MB）
    pub mem_mb: f64,
    /// CPU 占用百分比
    pub cpu_percent: f64,
    /// 命令名
    pub command: String,
}

/// 服务器性能状态快照（exec 通道一次采集，对应 ServerStatsPanel）
#[derive(Debug, Clone)]
pub struct ServerStats {
    /// 服务端 IP（hostname -I 首个地址）
    pub ip: String,
    /// 系统运行秒数（/proc/uptime 第一列）
    pub uptime_secs: u64,
    /// 1/5/15 分钟平均负载
    pub load: [f64; 3],
    /// CPU 用量（两次 /proc/stat 采样差值计算）
    pub cpu: MemUsage,
    /// 内存用量
    pub mem: MemUsage,
    /// 交换分区用量
    pub swap: MemUsage,
    /// 主网口速率
    pub net: NetInfo,
    /// 本机回环延迟（毫秒；ping 不可用时为 None）
    pub latency_ms: Option<f64>,
    /// 磁盘挂载点列表（最多 8 条）
    pub disks: Vec<DiskInfo>,
    /// Top 进程列表（最多 5 条）
    pub procs: Vec<ProcInfo>,
}
