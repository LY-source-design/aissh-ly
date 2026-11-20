//! adapter::port::ssh::exec_port — 基于 russh exec channel 的单命令执行端口
//!
//! 职责：复用 RusshSessionPort 中已建立的 SSH 连接，新开独立 exec channel
//! （channel_open_session + exec，无 PTY），收集 stdout/stderr 直至
//! EOF/Close 或超时，随后关闭 channel。
//!
//! 与 terminal_port 的关键区别：无状态（不注册会话、不读写终端输出缓冲区），
//! 一条命令一个 channel，与终端（PTY shell）模式的输入输出流完全隔离。

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use russh::client::Msg;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf};

use domain::ssh::port::SshExecPort;

use super::session_port::RusshSessionPort;

/// russh exec 通道端口（无状态：一条命令一个 channel，读完即关）
pub struct RusshExecPort {
    /// SSH 会话端口（与终端端口共享同一批已连接会话）
    session_port: Arc<RusshSessionPort>,
}

impl RusshExecPort {
    pub fn new(session_port: Arc<RusshSessionPort>) -> Self {
        RusshExecPort { session_port }
    }
}

#[async_trait]
impl SshExecPort for RusshExecPort {
    async fn exec_command(
        &self,
        connection_id: &str,
        command: &str,
        timeout_ms: u64,
    ) -> Result<String> {
        // 1. 复用已建立的连接获取会话句柄（不新建连接）
        let handle = self
            .session_port
            .get_handle(connection_id)
            .ok_or_else(|| anyhow::anyhow!("SSH 会话不可用 connectionId={connection_id}"))?;
        if handle.is_closed() {
            bail!("SSH 连接已断开 connectionId={connection_id}");
        }

        // 2. 新开独立 session channel（与终端 channel 互不影响）
        let channel: Channel<Msg> = handle
            .channel_open_session()
            .await
            .with_context(|| format!("打开 SSH channel 失败 connectionId={connection_id}"))?;

        // 3. exec 请求（want_reply=true，服务端拒绝时立刻感知）；不请求 PTY
        if let Err(e) = channel.exec(true, command).await {
            let _ = channel.close().await;
            bail!("exec 请求失败 connectionId={connection_id}: {e}");
        }

        // 4. 收集输出直至 EOF/Close 或超时，并关闭 channel
        let (read_half, write_half) = channel.split();
        let output = collect_until_close(read_half, write_half, timeout_ms).await;

        tracing::info!(
            "exec 命令执行完成 connectionId={} command={} outputLength={}",
            connection_id,
            command,
            output.len()
        );
        Ok(String::from_utf8_lossy(&output).to_string())
    }
}

/// 读取 exec channel 输出直到 EOF/Close/None 或超时，返回原始字节后关闭 channel
///
/// 控制消息（Success/Failure/WindowAdjusted 等）忽略并继续；
/// ExitStatus 只记录不 break——退出状态之后通常仍有收尾数据，交由 EOF/Close 终结。
/// tokio mpsc Receiver 的 recv 是 cancel-safe 的，超时丢弃 wait future 不丢消息。
async fn collect_until_close(
    mut read_half: ChannelReadHalf,
    write_half: ChannelWriteHalf<Msg>,
    timeout_ms: u64,
) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            tracing::warn!("exec 输出等待超时，返回已收集的部分输出 length={}", buf.len());
            break;
        }
        match tokio::time::timeout(remaining, read_half.wait()).await {
            Ok(Some(ChannelMsg::Data { data })) => buf.extend_from_slice(&data),
            Ok(Some(ChannelMsg::ExtendedData { data, .. })) => buf.extend_from_slice(&data),
            Ok(Some(ChannelMsg::ExitStatus { exit_status })) => {
                tracing::debug!("exec channel ExitStatus={}", exit_status);
            }
            Ok(Some(msg @ ChannelMsg::Eof)) | Ok(Some(msg @ ChannelMsg::Close)) => {
                tracing::debug!("exec channel 结束 {:?}", msg);
                break;
            }
            Ok(Some(msg)) => {
                tracing::debug!("exec reader 忽略控制消息 {:?}", msg);
            }
            Ok(None) => break,
            Err(_) => break, // 超时（上面已记录日志，此处防御性退出）
        }
    }

    // 关闭 channel：先 EOF 再 close，与服务端正常结束会话
    let _ = write_half.eof().await;
    let _ = write_half.close().await;
    buf
}
