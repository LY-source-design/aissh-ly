//! adapter::port::ssh::terminal_port — 基于 russh PTY channel 的终端会话端口
//! （对齐 Java pers.ly.infrastructure.adapter.port.TerminalSessionPort）
//!
//! 职责：管理 Shell 通道（pty-req + shell）的创建、写入、读取、命令执行、调整大小、关闭。
//!
//! 实现要点（与 Java 版行为对齐）：
//! - 每个 session 对应一条 SSH channel（`channel_open_session` + `request_pty` + `request_shell`）
//! - reader task 消费 channel 读半部，持续把 Data/ExtendedData 累积到输出缓冲区
//! - `read` 为消费语义（drain），与前端轮询模型对齐；`execute_command_and_wait` 从独立的
//!   起始 offset 快照输出，不受前端轮询消费影响（对齐 Java 的 aiCommandBuffers 机制）
//! - 命令完成判定（稳定轮询模式）：输出稳定（连续 N 次轮询无新数据）+ 尾部 prompt 标记（$ # %），
//!   或输出长时间稳定，或以 timeoutMs 兜底（对齐 Java stableCount 机制）
//! - 命令完成判定（marker 模式）：命令后追加 `echo "<uuid marker>:$?"`，marker 的
//!   执行结果行出现即命令**确定**结束，无静默期误判，并带回远程退出码
//!   （见 execute_command_with_marker）

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use parking_lot::Mutex;
use russh::client::Msg;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Pty};
use uuid::Uuid;

use domain::ssh::entity::CommandExecResult;
use domain::ssh::port::TerminalSessionPort;

use super::session_port::RusshSessionPort;

/// 首次输出等待上限（对齐 Java waitDeadline 3s）
const FIRST_DATA_TIMEOUT_MS: u64 = 3000;

/// 首数据到达后的额外等待，让 MOTD/prompt 完整积累（对齐 Java 200ms）
const FIRST_DATA_EXTRA_WAIT_MS: u64 = 200;

/// 轮询间隔（对齐 Java POLL_INTERVAL 100ms）
const POLL_INTERVAL_MS: u64 = 100;

/// 连续无新数据的轮询次数视为输出稳定（对齐 Java STABLE_THRESHOLD 3）
const STABLE_THRESHOLD: u32 = 3;

/// 无 prompt 时放宽的稳定次数阈值。
/// Java 侧为 9（900ms），但 yum install/dnf/apt 等命令在解析依赖阶段
/// 可能 1-2 秒不输出任何内容，9 次太短会误判为完成（只回显命令、没执行输出），
/// 此处放宽到 60（6 秒）以兼容慢启动命令，仍由 timeout_ms（默认 30s）兜底
const STABLE_THRESHOLD_NO_PROMPT: u32 = 60;

/// prompt 检测标记（对齐 Java PROMPT_MARKERS）
const PROMPT_MARKERS: [&str; 3] = ["$", "#", "%"];

/// 输出缓冲区上限，超过后只保留尾部，防止长会话内存膨胀
const OUTPUT_BUFFER_LIMIT: usize = 1024 * 1024;

/// 缓冲区触顶后保留的尾部字节数
const OUTPUT_TAIL_KEEP: usize = 512 * 1024;

/// 连接断开时返回给前端的提示（对齐 Java 红色断连标记）
const DISCONNECT_MARKER: &str = "\u{1b}[31m\r\n[连接已断开]\u{1b}[0m\r\n";

/// 终端输出缓冲区 + 前端消费位
///
/// 采用「累积缓冲 + offset 消费」模型：reader 只追加，前端 read 与命令执行
/// 各自从自己的 offset 消费快照，互不影响。
struct OutputBuffer {
    /// 累积的原始输出
    data: Vec<u8>,
    /// 前端 read 的消费位（drain 语义）
    read_offset: usize,
}

impl OutputBuffer {
    fn new() -> Self {
        OutputBuffer {
            data: Vec::new(),
            read_offset: 0,
        }
    }

    /// 追加新数据；超限时丢弃头部（同步修正 read_offset）
    fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        if self.data.len() > OUTPUT_BUFFER_LIMIT {
            let drop = self.data.len() - OUTPUT_TAIL_KEEP;
            self.data.drain(..drop);
            self.read_offset = self.read_offset.saturating_sub(drop);
        }
    }

    /// 取出未读数据并推进消费位（前端 read 语义）
    fn take_unread(&mut self) -> Vec<u8> {
        let start = self.read_offset.min(self.data.len());
        let out = self.data[start..].to_vec();
        self.read_offset = self.data.len();
        out
    }

    /// 取 [from..] 的快照（不推进任何消费位）
    fn snapshot_from(&self, from: usize) -> Vec<u8> {
        let start = from.min(self.data.len());
        self.data[start..].to_vec()
    }

    /// 当前缓冲区结尾位置（作为命令执行的起始 offset）
    fn len(&self) -> usize {
        self.data.len()
    }
}

/// 终端会话运行时状态
struct TerminalRuntime {
    /// 所属 SSH 连接
    connection_id: String,
    /// channel 写半部（russh 写方法均为 &self，包 Arc 便于共享）
    write_half: Arc<ChannelWriteHalf<Msg>>,
    /// 输出缓冲（与 reader task 共享）
    output: Arc<Mutex<OutputBuffer>>,
    /// channel 是否已关闭（reader task 在 Eof/Close/ExitStatus 时置位）
    closed: Arc<AtomicBool>,
    /// 是否已向前端发送过断连标记（保证 DISCONNECT_MARKER 只返回一次，
    /// 避免前端轮询 read 时持续弹"[连接已断开]"）
    disconnect_sent: Arc<AtomicBool>,
}

/// russh 终端会话端口
pub struct RusshTerminalPort {
    /// SSH 会话端口（共享同一批已连接会话，供开 channel 用）
    session_port: Arc<RusshSessionPort>,
    /// session_id -> 运行时
    sessions: Mutex<HashMap<String, Arc<TerminalRuntime>>>,
}

impl RusshTerminalPort {
    pub fn new(session_port: Arc<RusshSessionPort>) -> Self {
        RusshTerminalPort {
            session_port,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// 短临界区克隆运行时（不跨 await 持锁）
    fn runtime(&self, session_id: &str) -> Result<Arc<TerminalRuntime>> {
        self.sessions
            .lock()
            .get(session_id)
            .map(Arc::clone)
            .ok_or_else(|| anyhow::anyhow!("终端会话不存在或已关闭 sessionId={session_id}"))
    }

    /// 启动 reader task：消费 channel 读半部，累积输出
    fn spawn_reader(
        mut read_half: ChannelReadHalf,
        output: Arc<Mutex<OutputBuffer>>,
        closed: Arc<AtomicBool>,
    ) {
        tokio::spawn(async move {
            loop {
                match read_half.wait().await {
                    Some(ChannelMsg::Data { data }) => {
                        output.lock().push(&data);
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        output.lock().push(&data);
                    }
                    Some(msg @ ChannelMsg::Eof) => {
                        tracing::warn!("终端 reader 收到 Eof，退出 {:?}", msg);
                        break;
                    }
                    Some(msg @ ChannelMsg::Close) => {
                        tracing::warn!("终端 reader 收到 Close，退出 {:?}", msg);
                        break;
                    }
                    Some(msg @ ChannelMsg::ExitStatus { .. }) => {
                        tracing::warn!("终端 reader 收到 ExitStatus，退出 {:?}", msg);
                        break;
                    }
                    Some(msg) => {
                        // 其余消息（Success/Failure/WindowAdjusted/Eow 等控制消息）
                        // 是对 want_reply=true 请求的协议回复或流控通知，不是关闭信号，
                        // 必须忽略并继续，否则会误判 channel 关闭。
                        // （Java JSch 内部自动消费这些消息，russh 需应用层过滤）
                        tracing::debug!("终端 reader 忽略控制消息 {:?}", msg);
                        continue;
                    }
                    None => {
                        tracing::warn!("终端 reader wait 返回 None（channel 已关闭），退出");
                        break;
                    }
                }
            }
            // 无论何种退出路径，均标记通道关闭
            closed.store(true, Ordering::SeqCst);
        });
    }
}

#[async_trait]
impl TerminalSessionPort for RusshTerminalPort {
    /// 打开终端会话，返回会话 ID
    async fn open_terminal(&self, connection_id: &str, cols: u32, rows: u32) -> Result<String> {
        let handle = self
            .session_port
            .get_handle(connection_id)
            .ok_or_else(|| anyhow::anyhow!("SSH 会话不可用 connectionId={connection_id}"))?;

        let channel: Channel<Msg> = handle
            .channel_open_session()
            .await
            .with_context(|| format!("打开 SSH channel 失败 connectionId={connection_id}"))?;

        let session_id = Uuid::new_v4().simple().to_string();

        // PTY 请求：want_reply=true 对齐 JSch channel.connect() 等待服务端确认，
        // 若服务端拒绝 PTY 能立刻感知；补全常用 POSIX terminal modes 对齐 JSch 默认行为
        if let Err(e) = channel
            .request_pty(
                true,
                "xterm",
                cols,
                rows,
                0,
                0,
                &[
                    (Pty::VINTR, 3),
                    (Pty::VQUIT, 28),
                    (Pty::VERASE, 127),
                    (Pty::VKILL, 21),
                    (Pty::VEOF, 4),
                    (Pty::VEOL, 0),
                    (Pty::VSUSP, 26),
                    (Pty::ICRNL, 1),
                    (Pty::IXON, 1),
                    (Pty::ISIG, 1),
                    (Pty::ICANON, 1),
                    (Pty::ECHO, 1),
                    (Pty::ECHOE, 1),
                    (Pty::ECHOK, 1),
                    (Pty::IEXTEN, 1),
                    (Pty::OPOST, 1),
                    (Pty::ONLCR, 1),
                ],
            )
            .await
        {
            let _ = channel.close().await;
            bail!("请求 PTY 失败 connectionId={connection_id} sessionId={session_id}: {e}");
        }

        // shell 请求（want_reply=true，确保服务端确认）
        if let Err(e) = channel.request_shell(true).await {
            let _ = channel.close().await;
            bail!("请求 shell 失败 connectionId={connection_id} sessionId={session_id}: {e}");
        }

        let output = Arc::new(Mutex::new(OutputBuffer::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let disconnect_sent = Arc::new(AtomicBool::new(false));
        let (read_half, write_half) = channel.split();
        Self::spawn_reader(read_half, Arc::clone(&output), Arc::clone(&closed));

        let runtime = Arc::new(TerminalRuntime {
            connection_id: connection_id.to_string(),
            write_half: Arc::new(write_half),
            output,
            closed: Arc::clone(&closed),
            disconnect_sent,
        });
        self.sessions
            .lock()
            .insert(session_id.clone(), runtime);

        // 对齐 Java：最多等 3s 等首数据，再等 200ms 让 MOTD/prompt 完整积累。
        // 期间若 channel 被服务端关闭（shell 启动失败/PTY 被拒/sshd MaxSessions 等），
        // 立即 bail 并清理，避免返回一个"刚开就死"的 session 让前端持续弹断连提示
        let deadline = tokio::time::Instant::now() + Duration::from_millis(FIRST_DATA_TIMEOUT_MS);
        loop {
            let rt = self.sessions.lock().get(&session_id).map(Arc::clone);
            match rt {
                Some(rt) => {
                    if rt.closed.load(Ordering::SeqCst) {
                        self.sessions.lock().remove(&session_id);
                        bail!(
                            "终端通道被服务端关闭，请检查虚拟机 sshd 配置(PermitTTY/MaxSessions)与用户 shell connectionId={connection_id} sessionId={session_id}"
                        );
                    }
                    if rt.output.lock().len() > 0 || tokio::time::Instant::now() >= deadline {
                        break;
                    }
                }
                None => bail!("终端会话已消失 sessionId={session_id}"),
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        tokio::time::sleep(Duration::from_millis(FIRST_DATA_EXTRA_WAIT_MS)).await;

        // 返回前再次确认：200ms 等待期间 channel 可能已关闭
        let closed_now = self
            .sessions
            .lock()
            .get(&session_id)
            .map(|rt| rt.closed.load(Ordering::SeqCst))
            .unwrap_or(true);
        if closed_now {
            self.sessions.lock().remove(&session_id);
            bail!(
                "终端通道被服务端关闭 connectionId={connection_id} sessionId={session_id}"
            );
        }

        tracing::info!(
            "终端会话打开成功 sessionId={} connectionId={}",
            session_id,
            connection_id
        );
        Ok(session_id)
    }

    /// 写入命令/按键到终端（不追加换行符，对齐 Java write）
    async fn write(&self, session_id: &str, input: &str) -> Result<()> {
        let rt = self.runtime(session_id)?;
        rt.write_half
            .data(input.as_bytes())
            .await
            .with_context(|| format!("写入终端失败 sessionId={session_id}"))?;
        Ok(())
    }

    /// 读取当前累积的终端输出（消费语义：读取后清空未读区域）
    ///
    /// channel 关闭后只返回一次 `DISCONNECT_MARKER`，之后返回空串，
    /// 避免前端轮询时持续弹"[连接已断开]"。
    async fn read(&self, session_id: &str) -> Result<String> {
        let rt = self.runtime(session_id)?;
        let unread = rt.output.lock().take_unread();
        if unread.is_empty() && rt.closed.load(Ordering::SeqCst) {
            // swap 返回旧值：true 表示已经发过断连标记，本次返回空串
            if rt.disconnect_sent.swap(true, Ordering::SeqCst) {
                return Ok(String::new());
            }
            return Ok(DISCONNECT_MARKER.to_string());
        }
        Ok(String::from_utf8_lossy(&unread).to_string())
    }

    /// 执行命令并等待输出完成（写入命令 + 换行，等待输出稳定/prompt/超时）
    async fn execute_command_and_wait(
        &self,
        session_id: &str,
        command: &str,
        timeout_ms: u64,
    ) -> Result<String> {
        let rt = self.runtime(session_id)?;
        if rt.closed.load(Ordering::SeqCst) {
            bail!("终端会话已关闭 sessionId={session_id}");
        }

        // 1. 记录命令输出起始 offset（独立于前端 read 的消费位）
        let start = rt.output.lock().len();

        // 2. 写入命令 + 换行符
        let full_command = if command.ends_with('\n') {
            command.to_string()
        } else {
            format!("{command}\n")
        };
        rt.write_half
            .data(full_command.as_bytes())
            .await
            .with_context(|| format!("写入命令失败 sessionId={session_id}"))?;
        tracing::info!("命令已写入 sessionId={} command={}", session_id, command);

        // 3. 轮询等待输出稳定（对齐 Java stableCount 机制）
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut stable_count: u32 = 0;
        let mut prev_len = rt.output.lock().snapshot_from(start).len();

        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(
                POLL_INTERVAL_MS.min(remaining.as_millis() as u64),
            ))
            .await;

            let snapshot = rt.output.lock().snapshot_from(start);
            if snapshot.len() > prev_len {
                stable_count = 0;
                prev_len = snapshot.len();
            } else {
                stable_count += 1;
            }

            if stable_count >= STABLE_THRESHOLD {
                let text = String::from_utf8_lossy(&snapshot).to_string();
                if contains_prompt(&text) {
                    break;
                }
                // 没有 prompt 但已长时间稳定，也认为完成
                if stable_count >= STABLE_THRESHOLD_NO_PROMPT {
                    break;
                }
            }
        }

        // 4. 收集最终结果并清理（去回显/prompt/ANSI）
        let snapshot = rt.output.lock().snapshot_from(start);
        let raw = String::from_utf8_lossy(&snapshot).to_string();
        let result = clean_command_output(&raw, command);

        // 调试用：dump raw 的实际字节（含不可见字符的转义形式），
        // 用来判断 shell 是否真的执行了命令，还是只回显了命令文本
        let raw_debug = raw.replace('\r', "\\r").replace('\n', "\\n").replace('\t', "\\t");
        tracing::info!(
            "命令执行完成 sessionId={} rawLength={} resultLength={} rawDump={:?}",
            session_id,
            raw.len(),
            result.len(),
            raw_debug,
        );
        Ok(result)
    }

    /// 执行命令并等待 UUID marker 出现（marker 完成判定模式）
    ///
    /// 与 [`execute_command_and_wait`]（稳定轮询判定）的区别：
    /// - 向 PTY 写入 `命令\necho "<marker>:$?"`，轮询到 marker 的执行结果行
    ///   （`<marker>:<退出码>`）即命令**确定**结束，不存在输出静默期误判；
    /// - 退出码随 marker 一并解析，调用方无需靠输出文本猜测成败；
    /// - 超时未收到 marker 时返回已积累的部分输出，`timed_out=true`
    ///   （命令可能仍在远程执行，调用方需知晓交错风险）。
    async fn execute_command_with_marker(
        &self,
        session_id: &str,
        command: &str,
        marker: &str,
        timeout_ms: u64,
    ) -> Result<CommandExecResult> {
        let rt = self.runtime(session_id)?;
        if rt.closed.load(Ordering::SeqCst) {
            bail!("终端会话已关闭 sessionId={session_id}");
        }

        // 1. 记录命令输出起始 offset（独立于前端 read 的消费位）
        let start = rt.output.lock().len();

        // 2. 写入命令 + marker 回显。
        //    用换行分隔而非 `;` 拼接：heredoc 等多行命令下 `;` 会破坏命令结构，
        //    换行可保证 marker 的 echo 在命令之后执行（命令失败也会执行到）。
        //    `echo "<marker>:$?"` 中的 $? 捕获上一条命令（即目标命令）的退出码。
        let sep = if command.ends_with('\n') { "" } else { "\n" };
        let payload = format!("{command}{sep}echo \"{marker}:$?\"\n");
        rt.write_half
            .data(payload.as_bytes())
            .await
            .with_context(|| format!("写入命令失败 sessionId={session_id}"))?;
        tracing::info!(
            "marker 命令已写入 sessionId={} command={}",
            session_id,
            command
        );

        // 3. 轮询等待 marker 执行结果行出现
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut timed_out = true;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            // channel 被服务端关闭时提前失败，避免干等满超时
            if rt.closed.load(Ordering::SeqCst) {
                bail!("终端会话已断开 sessionId={session_id}");
            }
            tokio::time::sleep(Duration::from_millis(
                POLL_INTERVAL_MS.min(remaining.as_millis() as u64),
            ))
            .await;

            let snapshot = rt.output.lock().snapshot_from(start);
            if find_marker_output(&snapshot, marker).is_some() {
                timed_out = false;
                break;
            }
        }

        // 4. 收集结果：截断到 marker 行之前并解析退出码，再清理回显/prompt/ANSI
        let snapshot = rt.output.lock().snapshot_from(start);
        let raw = String::from_utf8_lossy(&snapshot).to_string();
        // marker 回显行（键入的 echo 命令本身）不属于命令输出，剔除
        let strip_marker_lines = |text: &str| -> String {
            text.lines()
                .filter(|line| !line.contains(marker))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let (exit_code, output) = match find_marker_output(&snapshot, marker) {
            // marker 行之前是命令输出；其后只可能是 prompt 噪声，一并截掉
            // （line_start 为字节偏移，切 snapshot 后再做 UTF-8 宽松转换）
            Some((line_start, code)) => {
                let truncated = String::from_utf8_lossy(&snapshot[..line_start]).to_string();
                (
                    Some(code),
                    clean_command_output(&strip_marker_lines(&truncated), command),
                )
            }
            // 超时：未收到 marker，返回部分输出（命令可能仍在执行）
            None => (
                None,
                clean_command_output(&strip_marker_lines(&raw), command),
            ),
        };

        tracing::info!(
            "marker 命令执行完成 sessionId={} timedOut={} exitCode={:?} outputLength={}",
            session_id,
            timed_out,
            exit_code,
            output.len()
        );
        Ok(CommandExecResult {
            output,
            exit_code,
            timed_out,
        })
    }

    /// 调整终端大小
    async fn resize(&self, session_id: &str, cols: u32, rows: u32) -> Result<()> {
        let rt = self.runtime(session_id)?;
        if rt.closed.load(Ordering::SeqCst) {
            bail!("终端会话已关闭 sessionId={session_id}");
        }
        rt.write_half
            .window_change(cols, rows, 0, 0)
            .await
            .with_context(|| format!("调整终端大小失败 sessionId={session_id}"))?;
        Ok(())
    }

    /// 关闭终端会话（发送 EOF + channel close，并移除运行时）
    async fn close_session(&self, session_id: &str) -> Result<()> {
        let removed = self.sessions.lock().remove(session_id);
        if let Some(rt) = removed {
            rt.closed.store(true, Ordering::SeqCst);
            let _ = rt.write_half.eof().await;
            let _ = rt.write_half.close().await;
            tracing::info!(
                "终端会话已关闭 sessionId={} connectionId={}",
                session_id,
                rt.connection_id
            );
        }
        Ok(())
    }

    /// 会话是否存在
    async fn session_exists(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .get(session_id)
            .map(|rt| !rt.closed.load(Ordering::SeqCst))
            .unwrap_or(false)
    }
}

/// 输出尾部是否包含 shell prompt 标记（对齐 Java containsPrompt：检查最后约 50 字符）
fn contains_prompt(output: &str) -> bool {
    if output.is_empty() {
        return false;
    }
    let tail_start = output
        .char_indices()
        .rev()
        .nth(50)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let tail = &output[tail_start..];
    PROMPT_MARKERS.iter().any(|m| tail.contains(m))
}

/// 在原始输出字节中定位 marker 的执行结果行
///
/// 返回 `(marker 行起始字节偏移, 退出码)`。PTY 回显会让输出中出现两种含 marker 的文本：
/// - 键入回显行：`echo "__MARKER__:$?"`（冒号后是字面 `$?`，非数字，跳过）
/// - 执行结果行：`__MARKER__:0`（冒号后是数字，命中）
fn find_marker_output(raw: &[u8], marker: &str) -> Option<(usize, i32)> {
    let needle = marker.as_bytes();
    if needle.is_empty() {
        return None;
    }
    let mut from = 0;
    while let Some(abs) = raw[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| from + i)
    {
        from = abs + needle.len();
        // 冒号后必须紧跟数字才是执行结果（回显行是 `:$?`）
        let rest = &raw[from..];
        if rest.first() != Some(&b':') {
            continue;
        }
        let digits: String = rest[1..]
            .iter()
            .take_while(|&&b| b.is_ascii_digit())
            .map(|&b| b as char)
            .collect();
        if digits.is_empty() {
            continue;
        }
        let code = digits.parse().unwrap_or(-1);
        // 行的起始偏移（供调用方截断输出）：向前找最近的换行
        let line_start = raw[..abs]
            .iter()
            .rposition(|&b| b == b'\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        return Some((line_start, code));
    }
    None
}

/// 清理命令输出（对齐 Java cleanCommandOutput）：
/// - 去除 ANSI 转义序列与回车符
/// - 跳过空行
/// - 跳过第一行的命令回显
/// - 跳过末尾 prompt 行
fn clean_command_output(output: &str, command: &str) -> String {
    if output.is_empty() {
        return String::new();
    }

    let cleaned = strip_ansi_and_cr(output);
    let lines: Vec<&str> = cleaned.split('\n').collect();
    let mut result_lines: Vec<&str> = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // 跳过第一行的命令回显
        if result_lines.is_empty() && is_command_echo(trimmed, command) {
            continue;
        }
        // 跳过末尾 prompt 行
        if i == lines.len() - 1 && is_prompt_line(trimmed) {
            continue;
        }
        result_lines.push(line);
    }

    result_lines.join("\n").trim().to_string()
}

/// 去除 ANSI 转义序列（ESC [ ... 结束字母）与回车符
fn strip_ansi_and_cr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next(); // 消费 '['
                // 消费参数字节直至 ASCII 结束字母
                while let Some(next) = chars.next() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            // ESC 单独出现（非 CSI）直接丢弃
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

/// 判断是否为命令回显行（对齐 Java isCommandEcho）
fn is_command_echo(line: &str, command: &str) -> bool {
    let cmd = command.trim();
    if line == cmd {
        return true;
    }
    // 带 prompt 前缀的情况，如 "ubuntu@host:~$ cat /etc/os-release"
    if line.ends_with(cmd) {
        return true;
    }
    // 命令较长时包含匹配
    if cmd.chars().count() > 10 && line.contains(cmd) {
        return true;
    }
    false
}

/// 判断是否为 prompt 行（对齐 Java isPromptLine：$ / # / % 结尾，或 user@host:dir$ 形态）
fn is_prompt_line(line: &str) -> bool {
    for marker in PROMPT_MARKERS {
        if line.ends_with(marker) {
            return true;
        }
    }
    // 匹配 user@host:dir$ / user@host:dir# 形态
    if let Some(at) = line.find('@') {
        if let Some(colon) = line[at..].find(':') {
            let dir = &line[at + colon + 1..];
            if dir.ends_with('$') || dir.ends_with('#') || dir.ends_with('%') {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKER: &str = "__AISSH_DONE_abc123__";

    #[test]
    fn marker_hits_execution_result_line() {
        // 典型 PTY 输出：回显行(命令) + 回显行(echo) + 执行结果行 + prompt
        let raw = b"root@host:~# ls -l\r\nroot@host:~# echo \"__AISSH_DONE_abc123__:$?\"\r\n__AISSH_DONE_abc123__:0\r\nroot@host:~# ";
        let (line_start, code) = find_marker_output(raw, MARKER).expect("应命中 marker");
        assert_eq!(code, 0);
        // 截断后不应再包含 marker 执行结果行
        let truncated = String::from_utf8_lossy(&raw[..line_start]).to_string();
        assert!(!truncated.contains("__AISSH_DONE_abc123__:0"));
        assert!(truncated.contains("ls -l"));
    }

    #[test]
    fn marker_skips_echo_line_only() {
        // 只有键入回显、命令还没执行完（超时场景）时不应命中
        let raw = b"root@host:~# echo \"__AISSH_DONE_abc123__:$?\"\r\n";
        assert!(find_marker_output(raw, MARKER).is_none());
    }

    #[test]
    fn marker_captures_nonzero_exit_code() {
        let raw = b"bash: foo: command not found\r\n__AISSH_DONE_abc123__:127\r\n$ ";
        let (_, code) = find_marker_output(raw, MARKER).expect("应命中 marker");
        assert_eq!(code, 127);
    }

    #[test]
    fn marker_not_present() {
        assert!(find_marker_output(b"total 8\r\ndrwxr-xr-x 2 root root 4096\r\n", MARKER).is_none());
    }
}
