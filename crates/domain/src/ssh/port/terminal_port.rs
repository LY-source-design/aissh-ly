//! port::terminal_port — 终端会话端口（对齐 Java ITerminalSessionPort）
//!
//! DDD：domain 定义契约，infrastructure 用 russh + PTY channel 实现（RusshTerminalPort）。

use async_trait::async_trait;

use crate::ssh::entity::CommandExecResult;

/// 终端会话端口：管理 SSH 终端会话（打开/写入/读取/执行/调整大小/关闭）
///
/// 每个会话对应一条 SSH channel（pty-req shell），实现方以 session_id 为键缓存会话状态。
#[async_trait]
pub trait TerminalSessionPort: Send + Sync {
    /// 打开终端会话，返回会话 ID
    async fn open_terminal(
        &self,
        connection_id: &str,
        cols: u32,
        rows: u32,
    ) -> anyhow::Result<String>;

    /// 写入命令/按键到终端（不追加换行符）
    async fn write(&self, session_id: &str, input: &str) -> anyhow::Result<()>;

    /// 读取当前累积的终端输出
    async fn read(&self, session_id: &str) -> anyhow::Result<String>;

    /// 执行命令并等待输出完成（写入命令 + 换行，等待 shell prompt 或超时）
    async fn execute_command_and_wait(
        &self,
        session_id: &str,
        command: &str,
        timeout_ms: u64,
    ) -> anyhow::Result<String>;

    /// 执行命令并等待 UUID marker 出现（marker 完成判定）
    ///
    /// 写入 `命令 + echo "<marker>:$?"`，marker 的执行结果行出现即命令确定结束，
    /// 不依赖输出稳定/prompt 猜测；退出码随 marker 一并解析返回。
    /// 超时未收到 marker 时返回已积累的部分输出且 `timed_out=true`。
    async fn execute_command_with_marker(
        &self,
        session_id: &str,
        command: &str,
        marker: &str,
        timeout_ms: u64,
    ) -> anyhow::Result<CommandExecResult>;

    /// 调整终端大小
    async fn resize(&self, session_id: &str, cols: u32, rows: u32) -> anyhow::Result<()>;

    /// 关闭终端会话
    async fn close_session(&self, session_id: &str) -> anyhow::Result<()>;

    /// 会话是否存在
    async fn session_exists(&self, session_id: &str) -> bool;
}
