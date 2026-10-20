//! port::exec_port — SSH exec 通道端口（单命令执行，不依赖终端会话）
//!
//! DDD：domain 定义契约，infrastructure 用 russh 实现（RusshExecPort）。
//!
//! 与 TerminalSessionPort 的区别：
//! - exec 模式复用已建立的 SSH 连接，新开独立 exec channel（无 PTY），
//!   一条命令一个 channel，读完即关；
//! - 不注册会话状态、不读写终端输出缓冲区，与终端（PTY shell）模式的
//!   输入输出流完全隔离。

use async_trait::async_trait;

/// SSH exec 端口：在已建立的连接上以 exec 通道执行单条命令
#[async_trait]
pub trait SshExecPort: Send + Sync {
    /// 执行命令并收集输出（exec channel，无 PTY，stdout + stderr 合并）
    ///
    /// - 复用 `connection_id` 对应的已建立 SSH 连接，不新建连接；
    /// - 执行完毕后关闭 channel，不影响任何终端会话；
    /// - 以 EOF/Close 或 `timeout_ms` 到期为结束条件，超时返回已收集的部分输出。
    async fn exec_command(
        &self,
        connection_id: &str,
        command: &str,
        timeout_ms: u64,
    ) -> anyhow::Result<String>;
}
