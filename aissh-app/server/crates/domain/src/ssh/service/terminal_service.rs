//! service::terminal_service — SSH 终端领域服务（对齐 Java SshTerminalService）
//!
//! 职责：
//! - sessionCache：session_id -> TerminalSession 内存缓存（对齐 Java ConcurrentHashMap）
//! - 打开/执行/读写/调整大小/关闭 终端会话的业务规则编排
//! - exec 模式：复用已建立连接开独立 exec channel 执行单命令，不影响终端输入输出流
//! - 底层 channel 管理委托基础设施层（TerminalSessionPort / SshExecPort），
//!   并依赖 SshSessionPort 校验连接状态

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{bail, Result};
use parking_lot::Mutex;
use uuid::Uuid;

use crate::ssh::entity::{CommandExecResult, TerminalSession};
use crate::ssh::port::{SshExecPort, SshSessionPort, TerminalSessionPort};

/// SSH 终端领域服务
pub struct SshTerminalService {
    session_port: Arc<dyn SshSessionPort>,
    terminal_port: Arc<dyn TerminalSessionPort>,
    /// exec 通道端口（复用同一批已建立连接，与终端 channel 互相独立）
    exec_port: Arc<dyn SshExecPort>,
    /// 会话缓存（对齐 Java sessionCache）
    session_cache: Mutex<HashMap<String, TerminalSession>>,
}

/// 单条命令超时下限（毫秒）
const COMMAND_TIMEOUT_MIN_MS: u64 = 1_000;
/// 单条命令超时上限（毫秒，10 分钟）：模型自选超时，但域层需设硬上限防干占会话
const COMMAND_TIMEOUT_MAX_MS: u64 = 600_000;

impl SshTerminalService {
    pub fn new(
        session_port: Arc<dyn SshSessionPort>,
        terminal_port: Arc<dyn TerminalSessionPort>,
        exec_port: Arc<dyn SshExecPort>,
    ) -> Self {
        SshTerminalService {
            session_port,
            terminal_port,
            exec_port,
            session_cache: Mutex::new(HashMap::new()),
        }
    }

    /// 打开终端会话（对齐 Java SshTerminalService#openTerminal）
    pub async fn open_terminal(
        &self,
        connection_id: &str,
        cols: u32,
        rows: u32,
    ) -> Result<TerminalSession> {
        tracing::info!(
            "打开终端会话 connectionId={} cols={} rows={}",
            connection_id,
            cols,
            rows
        );

        // 1. 检查 SSH 连接是否已建立
        if !self.session_port.is_connected(connection_id).await {
            bail!("SSH连接未建立，请先连接");
        }

        // 2. 清理同一 connectionId 的旧会话（基础设施层负责关闭 channel，这里清理域层缓存）
        {
            let mut cache = self.session_cache.lock();
            cache.retain(|_, session| session.connection_id != connection_id);
        }

        // 3. 通过基础设施层打开终端会话
        let session_id = self
            .terminal_port
            .open_terminal(connection_id, cols, rows)
            .await?;

        // 4. 创建并缓存会话实体
        let entity = TerminalSession::new(
            session_id.clone(),
            connection_id.to_string(),
            cols,
            rows,
        );
        self.session_cache
            .lock()
            .insert(session_id.clone(), entity.clone());

        tracing::info!("终端会话创建成功 sessionId={}", session_id);
        Ok(entity)
    }

    /// 执行命令并等待输出（对齐 Java SshTerminalService#executeCommand，超时 30s）
    pub async fn execute_command(&self, session_id: &str, command: &str) -> Result<String> {
        // 1. 校验会话
        self.ensure_active(session_id).await?;

        // 2. 写入命令 + 换行，等待 Shell prompt 重新出现（超时 30 秒）
        let output = self
            .terminal_port
            .execute_command_and_wait(session_id, command, 30_000)
            .await?;

        // 3. 更新活跃时间
        if let Some(session) = self.session_cache.lock().get_mut(session_id) {
            session.touch();
        }

        tracing::debug!(
            "命令执行完成 sessionId={} outputLength={}",
            session_id,
            output.len()
        );
        Ok(output)
    }

    /// 执行命令（exec 模式）
    ///
    /// 与 [`execute_command`](Self::execute_command)（交互 shell 模式）的区别：
    /// - 复用已建立的 SSH 连接，新开独立 exec channel（无 PTY），不经过终端会话；
    /// - 不读写 session_cache 与终端输出缓冲区，完全不影响终端模式的输入输出流；
    /// - stdout/stderr 合并返回，channel 读完即关。
    pub async fn execute_command_exec(&self, connection_id: &str, command: &str) -> Result<String> {
        // 1. 校验 SSH 连接已建立（复用原连接，不新建）
        if !self.session_port.is_connected(connection_id).await {
            bail!("SSH连接未建立，请先连接");
        }

        // 2. 走独立 exec channel 执行，超时 30s（与 execute_command 一致）
        let output = self
            .exec_port
            .exec_command(connection_id, command, 30_000)
            .await?;

        tracing::debug!(
            "exec 命令执行完成 connectionId={} outputLength={}",
            connection_id,
            output.len()
        );
        Ok(output)
    }

    /// 执行命令（UUID marker 完成判定）
    ///
    /// 与 [`execute_command`](Self::execute_command)（稳定轮询判定）的区别：
    /// - 生成唯一 marker 随命令一并下发，marker 出现即命令**确定**结束，
    ///   不存在输出静默期被误判为完成的问题；
    /// - 超时由调用方按命令预计耗时传入，域层钳制在 [1s, 10min]；
    /// - 返回结构化结果：输出 + 远程退出码 + 是否超时。
    pub async fn execute_command_with_marker(
        &self,
        session_id: &str,
        command: &str,
        timeout_ms: u64,
    ) -> Result<CommandExecResult> {
        // 1. 校验会话
        self.ensure_active(session_id).await?;

        // 2. 钳制超时（业务规则：模型按命令耗时自选，但必须有上下限）
        let timeout_ms = timeout_ms.clamp(COMMAND_TIMEOUT_MIN_MS, COMMAND_TIMEOUT_MAX_MS);

        // 3. 生成唯一 marker 并委托底层执行
        let marker = format!("__AISSH_DONE_{}__", Uuid::new_v4().simple());
        let result = self
            .terminal_port
            .execute_command_with_marker(session_id, command, &marker, timeout_ms)
            .await?;

        // 4. 更新活跃时间
        if let Some(session) = self.session_cache.lock().get_mut(session_id) {
            session.touch();
        }

        tracing::debug!(
            "marker 命令执行完成 sessionId={} timedOut={} exitCode={:?}",
            session_id,
            result.timed_out,
            result.exit_code
        );
        Ok(result)
    }

    /// 读取终端输出（对齐 Java SshTerminalService#readTerminal）
    pub async fn read_terminal(&self, session_id: &str) -> Result<String> {
        self.ensure_active(session_id).await?;
        let output = self.terminal_port.read(session_id).await?;
        if let Some(session) = self.session_cache.lock().get_mut(session_id) {
            session.touch();
        }
        Ok(output)
    }

    /// 写入终端（对齐 Java SshTerminalService#writeTerminal）
    pub async fn write_terminal(&self, session_id: &str, input: &str) -> Result<()> {
        self.ensure_active(session_id).await?;
        self.terminal_port.write(session_id, input).await?;
        if let Some(session) = self.session_cache.lock().get_mut(session_id) {
            session.touch();
        }
        Ok(())
    }

    /// 调整终端大小（对齐 Java SshTerminalService#resizeTerminal）
    pub async fn resize_terminal(&self, session_id: &str, cols: u32, rows: u32) -> Result<()> {
        self.ensure_active(session_id).await?;
        self.terminal_port.resize(session_id, cols, rows).await?;
        if let Some(session) = self.session_cache.lock().get_mut(session_id) {
            session.cols = cols;
            session.rows = rows;
            session.touch();
        }
        Ok(())
    }

    /// 查询会话（返回副本）
    pub async fn get_terminal_session(&self, session_id: &str) -> Option<TerminalSession> {
        self.session_cache.lock().get(session_id).cloned()
    }

    /// 关闭终端会话（对齐 Java SshTerminalService#closeTerminal）
    pub async fn close_terminal(&self, session_id: &str) {
        tracing::info!("关闭终端会话 sessionId={}", session_id);

        let removed = self.session_cache.lock().remove(session_id);
        if removed.is_some() {
            if let Err(e) = self.terminal_port.close_session(session_id).await {
                tracing::warn!("关闭底层终端会话失败 sessionId={} err={}", session_id, e);
            }
            tracing::info!("终端会话已关闭 sessionId={}", session_id);
        }
    }

    /// 会话是否存在
    pub async fn session_exists(&self, session_id: &str) -> bool {
        self.session_cache.lock().contains_key(session_id)
    }

    /// 会话数量（启动日志/探活用）
    pub fn session_count(&self) -> usize {
        self.session_cache.lock().len()
    }

    // ========== 内部方法 ==========

    /// 校验会话存在且活跃
    ///
    /// 两层校验：域层缓存存在且 status 活跃 + 底层 channel 未被服务端关闭。
    /// 单查缓存不够——缓存只在 close_terminal 时移除，channel 被 sshd 单方面
    /// 关闭时缓存仍会命中，导致 read 持续返回断连标记。
    async fn ensure_active(&self, session_id: &str) -> Result<()> {
        let cache_ok = self
            .session_cache
            .lock()
            .get(session_id)
            .map(|s| s.is_active())
            .unwrap_or(false);
        if !cache_ok {
            bail!("终端会话不存在或已关闭");
        }
        // 透传底层 channel 存活检查：channel 已被服务端关闭时拒绝后续操作
        if !self.terminal_port.session_exists(session_id).await {
            bail!("终端会话已断开");
        }
        Ok(())
    }
}

/// 生成会话 ID（基础设施层 open_terminal 返回主键，domain 提供兜底生成）
pub fn generate_session_id() -> String {
    Uuid::new_v4().simple().to_string()
}
