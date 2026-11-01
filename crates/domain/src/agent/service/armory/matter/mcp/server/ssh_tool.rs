//! server/ssh_tool — SSH executeCommand 动态工具
//!
//! 对照 Java pers.ly.domain.agent.service.armory.matter.mcp.server.SshExecuteMcpService:
//!   @Tool(description = "执行shell命令")
//!   Map<String,Object> executeCommand(terminalSessionId, command)
//!
//! 返回结构与 Java 端一致:command / output / success / suggestion(失败时)。
//! 底层调用 domain::ssh::service::SshTerminalService::execute_command,
//! 该服务封装了 PTY 通道写入、输出稳定判定、回显/prompt/ANSI 清理。
//!
//! 本文件提供两版构建器:
//! - [`build_ssh_execute_tool`]     :稳定轮询完成判定(旧版,保留但不向 MCP 注册)
//! - [`build_ssh_execute_tool_v2`]  :UUID marker 完成判定(当前注册版),
//!   命令结束信号权威可靠,退出码随 marker 返回,超时由模型通过 timeoutSeconds 自选

use std::sync::Arc;
use std::time::Duration;

use rig::tool::{DynamicTool, ToolContext, ToolExecutionError, ToolOutput};
use serde_json::json;

use crate::agent::service::interaction::{
    CommandApprovalRequest, InteractionResult, ToolSessionId, UiChoiceChannel,
};
use crate::agent::service::waiter_service::WaiterService;
use crate::ssh::service::{CommandGuard, GuardMode, GuardModeStore, GuardVerdict, SshTerminalService};
use uuid::Uuid;

/// 工具名(对齐 Java 暴露给模型的方法名,降低提示词迁移成本)
pub const SSH_EXECUTE_TOOL_NAME: &str = "executeCommand";

/// 参数名:SSH 终端会话 ID(对齐 Java terminalSessionId)
const ARG_SESSION_ID: &str = "terminalSessionId";
/// 参数名:要执行的 shell 命令(对齐 Java command)
const ARG_COMMAND: &str = "command";
/// 参数名:命令超时时间(秒,marker 版新增,由模型按命令预计耗时自选)
const ARG_TIMEOUT_SECONDS: &str = "timeoutSeconds";

/// marker 版默认超时(毫秒):查看类命令 30s 足够
const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// 命令审批等待的最长时长(秒):与 choose 对齐,超时视为拒绝,避免工具永久挂起
const APPROVAL_TIMEOUT_SECS: u64 = 300;

/// 构造 SSH executeCommand 动态工具（稳定轮询完成判定，旧版）
///
/// 注意:本构建器已不向 MCP 注册(由 [`build_ssh_execute_tool_v2`] 取代),
/// 保留供对照/回退;前端 HTTP 终端链路走 SshTerminalService,不受影响。
///
/// 持有 `Arc<SshTerminalService>`,每次模型调用时 clone 一份 Arc(廉价引用计数),
/// 实际命令执行委托给 `SshTerminalService::execute_command`。
/// DynamicTool 实现 Clone,可被同一 yml 内多个 agent 共享。
pub fn build_ssh_execute_tool(ssh: Arc<SshTerminalService>) -> DynamicTool {
    let description = "执行shell命令。在指定的 SSH 终端会话上执行命令并返回输出。"
        .to_string();

    let parameters = json!({
        "type": "object",
        "properties": {
            ARG_SESSION_ID: {
                "type": "string",
                "description": "当前的 terminalSessionId,由用户在对话中提供"
            },
            ARG_COMMAND: {
                "type": "string",
                "description": "要在远程SSH机器上执行的shell命令字符串,例如 ls -l、df -h"
            }
        },
        "required": [ARG_SESSION_ID, ARG_COMMAND]
    });

    DynamicTool::new(
        SSH_EXECUTE_TOOL_NAME,
        description,
        parameters,
        move |_ctx: &mut ToolContext, args: serde_json::Value| {
            let ssh = Arc::clone(&ssh);
            Box::pin(async move { execute(&ssh, &args).await })
        },
    )
}

/// 命令执行核心逻辑(与回调分离,便于后续单测)
///
/// 错误处理对齐 Java:校验失败/会话不存在/执行异常均返回 `ToolOutput::text`
/// 携带 success=false 的 JSON,不抛 ToolExecutionError(让模型看到结构化失败信息);
/// 仅参数缺失这种调用方错误抛 invalid_args。
async fn execute(
    ssh: &SshTerminalService,
    args: &serde_json::Value,
) -> Result<ToolOutput, ToolExecutionError> {
    let session_id = args
        .get(ARG_SESSION_ID)
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ToolExecutionError::invalid_args(format!("缺少参数 {ARG_SESSION_ID}"))
        })?;

    let command = args
        .get(ARG_COMMAND)
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ToolExecutionError::invalid_args(format!("缺少参数 {ARG_COMMAND}"))
        })?;

    // 会话不存在:返回结构化失败(对齐 Java sessionExists 校验)
    if !ssh.session_exists(session_id).await {
        return Ok(ToolOutput::text(
            json!({
                "command": command,
                "success": false,
                "output": "SSH 终端会话不存在或已关闭: ".to_string() + session_id
            })
            .to_string(),
        ));
    }

    // 执行命令
    match ssh.execute_command(session_id, command).await {
        Ok(output) => {
            let success = is_execution_successful(&output);
            let mut result = json!({
                "command": command,
                "output": output,
                "success": success
            });
            if !success {
                result["suggestion"] = analyze_error(&output).into();
            }
            Ok(ToolOutput::text(result.to_string()))
        }
        Err(e) => {
            tracing::error!(
                "SSH 命令执行异常: session={}, command={}, err={}",
                session_id,
                command,
                e
            );
            Ok(ToolOutput::text(
                json!({
                    "command": command,
                    "success": false,
                    "output": "命令执行异常: ".to_string() + &e.to_string()
                })
                .to_string(),
            ))
        }
    }
}

/// 判断命令执行是否成功(对齐 Java isExecutionSuccessful)
///
/// 通过输出中是否包含常见错误标识符判断。空输出视为成功。
fn is_execution_successful(output: &str) -> bool {
    if output.is_empty() {
        return true;
    }
    let lower = output.to_lowercase();
    const ERROR_INDICATORS: &[&str] = &[
        "command not found",
        "no such file or directory",
        "permission denied",
        "operation not permitted",
        "cannot find",
        "error:",
        "failed",
        "fatal:",
        "unable to",
        "connection refused",
        "network is unreachable",
    ];
    !ERROR_INDICATORS.iter().any(|ind| lower.contains(ind))
}

/// 分析错误并提供解决建议(对齐 Java analyzeError)
fn analyze_error(output: &str) -> &'static str {
    let lower = output.to_lowercase();
    if lower.contains("command not found") {
        "命令不存在。可能原因:命令拼写错误、软件未安装、或命令不在 PATH 中。建议检查命令名称或安装对应软件包。"
    } else if lower.contains("permission denied") {
        "权限不足。建议使用 sudo 提升权限,或检查文件/目录权限。"
    } else if lower.contains("no such file or directory") {
        "文件或目录不存在。建议检查路径是否正确,或使用绝对路径。"
    } else if lower.contains("connection refused") || lower.contains("network is unreachable") {
        "网络连接问题。建议检查网络连接、确认目标服务是否运行、检查防火墙设置。"
    } else {
        "执行失败,请检查命令和输出信息。"
    }
}

/// 构造 SSH executeCommand 动态工具（UUID marker 完成判定版）
///
/// 与 [`build_ssh_execute_tool`]（稳定轮询版）的区别：
/// - 完成判定改用唯一 marker：命令后追加 `echo "<marker>:$?"`，marker 出现即命令
///   确定结束，消除输出静默期误判；远程退出码随 marker 返回，success 以退出码为准；
/// - 新增可选参数 `timeoutSeconds`：由模型按命令预计耗时自行决定（域层钳制 1~600s），
///   下载/解压/编译/安装等高耗时命令适当加大即可，无需拆分工具；
/// - 工具名沿用 `executeCommand`（旧版构建器不再注册，对模型无感知）；
/// - 执行前经命令守卫（[`CommandGuard`]）按 [`GuardModeStore`] 中当前会话的
///   拦截模式判定，命中拦截策略时挂起等待前端人工审批（`waiter` + `ui` 承载）。
pub fn build_ssh_execute_tool_v2(
    ssh: Arc<SshTerminalService>,
    guard: Arc<CommandGuard>,
    mode_store: Arc<GuardModeStore>,
    waiter: Arc<WaiterService>,
    ui: Arc<dyn UiChoiceChannel>,
) -> DynamicTool {
    let description = "执行shell命令。在指定的 SSH 终端会话上执行命令并返回输出。命令结束以唯一标记权威判定(可靠),并返回远程退出码。超时时间请按命令预计耗时自行设置:ls/cat/grep 等查看类用默认 30 秒即可;wget/tar/编译/安装等耗时命令适当加大(最大 600 秒)。超时后命令可能仍在远程继续执行。不支持 vim/top 等交互式命令。部分命令需要用户在前端确认后才能执行。"
        .to_string();

    let parameters = json!({
        "type": "object",
        "properties": {
            ARG_SESSION_ID: {
                "type": "string",
                "description": "当前的 terminalSessionId,由用户在对话中提供"
            },
            ARG_COMMAND: {
                "type": "string",
                "description": "要在远程SSH机器上执行的shell命令字符串,例如 ls -l、df -h"
            },
            ARG_TIMEOUT_SECONDS: {
                "type": "integer",
                "description": "命令超时时间(秒),默认 30,最大 600。按命令预计耗时设置:查看类用默认值;下载/解压/编译/安装等耗时命令适当加大。超时后命令可能仍在远程继续执行。"
            }
        },
        "required": [ARG_SESSION_ID, ARG_COMMAND]
    });

    DynamicTool::new(
        SSH_EXECUTE_TOOL_NAME,
        description,
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let ssh = Arc::clone(&ssh);
            let guard = Arc::clone(&guard);
            let mode_store = Arc::clone(&mode_store);
            let waiter = Arc::clone(&waiter);
            let ui = Arc::clone(&ui);
            // 会话标识在进入 async 前取出为 owned String,避免 future 借用 ctx
            let chat_session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            Box::pin(async move {
                execute_with_marker(&ssh, &guard, &mode_store, &waiter, ui.as_ref(), chat_session_id, &args).await
            })
        },
    )
}

/// marker 版命令执行核心逻辑
///
/// 错误处理对齐旧版:校验失败/会话不存在/执行异常均返回 `ToolOutput::text`
/// 携带 success=false 的 JSON,不抛 ToolExecutionError(让模型看到结构化失败信息);
/// 仅参数缺失这种调用方错误抛 invalid_args。
///
/// 命令守卫:会话存在校验之后、执行之前,按当前 chat 会话的拦截模式
/// (缺失/非法按 `Rules`)对命令做危险判定;命中拦截策略时挂起等待前端
/// 人工审批,批准才继续执行,拒绝/超时/渠道不可用均返回结构化失败。
#[allow(clippy::too_many_arguments)]
async fn execute_with_marker(
    ssh: &SshTerminalService,
    guard: &CommandGuard,
    mode_store: &GuardModeStore,
    waiter: &WaiterService,
    ui: &dyn UiChoiceChannel,
    chat_session_id: Option<String>,
    args: &serde_json::Value,
) -> Result<ToolOutput, ToolExecutionError> {
    let session_id = args
        .get(ARG_SESSION_ID)
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ToolExecutionError::invalid_args(format!("缺少参数 {ARG_SESSION_ID}"))
        })?;

    let command = args
        .get(ARG_COMMAND)
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ToolExecutionError::invalid_args(format!("缺少参数 {ARG_COMMAND}"))
        })?;

    // 超时参数:模型按命令耗时自选(秒),缺失/非法时回落默认值
    let timeout_ms = args
        .get(ARG_TIMEOUT_SECONDS)
        .and_then(|v| v.as_u64())
        .filter(|s| *s > 0)
        .map(|s| s * 1000)
        .unwrap_or(DEFAULT_TIMEOUT_MS);

    // 会话不存在:返回结构化失败(对齐 Java sessionExists 校验)
    if !ssh.session_exists(session_id).await {
        return Ok(ToolOutput::text(
            json!({
                "command": command,
                "success": false,
                "output": "SSH 终端会话不存在或已关闭: ".to_string() + session_id
            })
            .to_string(),
        ));
    }

    // 命令守卫:模式来源为本 chat 会话最近一次 chat 请求上传的 guardMode;
    // 缺失/未写入按缺省 Rules
    let mode = chat_session_id
        .as_deref()
        .and_then(|sid| mode_store.get(sid))
        .unwrap_or(GuardMode::Rules);
    if let GuardVerdict::Confirm { reason } = guard.check(mode, command) {
        match confirm_command(waiter, ui, chat_session_id.as_deref(), command, &reason, mode).await {
            // 用户批准,继续执行
            Ok(true) => {}
            // 用户拒绝/超时/连接关闭/渠道不可用:不执行,向模型返回结构化失败
            Ok(false) => return Ok(reject_output(command, "用户拒绝执行该命令")),
            Err(msg) => return Ok(reject_output(command, &msg)),
        }
    }

    // 执行命令(marker 完成判定)
    match ssh
        .execute_command_with_marker(session_id, command, timeout_ms)
        .await
    {
        Ok(result) => {
            // success 以远程退出码为准;退出码缺失(超时未收到 marker)时回落到输出特征判断
            let success = !result.timed_out
                && result
                    .exit_code
                    .map(|code| code == 0)
                    .unwrap_or_else(|| is_execution_successful(&result.output));
            let mut result_json = json!({
                "command": command,
                "output": result.output,
                "success": success,
                "exitCode": result.exit_code,
                "timedOut": result.timed_out
            });
            if !success {
                result_json["suggestion"] = if result.timed_out {
                    "命令执行超时,可能仍在远程继续执行。可加大 timeoutSeconds 后重试,或先用查看类命令确认远程状态。"
                        .to_string()
                        .into()
                } else {
                    analyze_error(&result.output).to_string().into()
                };
            }
            Ok(ToolOutput::text(result_json.to_string()))
        }
        Err(e) => {
            tracing::error!(
                "SSH 命令执行异常: session={}, command={}, err={}",
                session_id,
                command,
                e
            );
            Ok(ToolOutput::text(
                json!({
                    "command": command,
                    "success": false,
                    "output": "命令执行异常: ".to_string() + &e.to_string()
                })
                .to_string(),
            ))
        }
    }
}

/// 命令审批核心逻辑(对齐 choose_tool 结构)
///
/// - chat sessionId 为空 → `Err(...)`:无法定位前端连接,安全拒绝
/// - `waiter.put(task_id)` → `ui.notify_command_approval` 返回 false →
///   `waiter.cancel` → `Err(...)`:前端确认渠道不可用(未建立 WebSocket)
/// - `timeout(300s, rx)`:
///   - `CommandApproval(resp)` 且 `approved` → `Ok(true)` 继续执行
///   - `approved=false` / 连接关闭(rx 被丢弃) / 超时 / Choose 变体(防御)
///     → `Ok(false)` 拒绝执行
async fn confirm_command(
    waiter: &WaiterService,
    ui: &dyn UiChoiceChannel,
    chat_session_id: Option<&str>,
    command: &str,
    reason: &str,
    mode: GuardMode,
) -> Result<bool, String> {
    // 无会话上下文:无法定位前端连接,安全拒绝
    let session_id = match chat_session_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => {
            return Err("命令需要人工确认,但当前会话上下文缺失".to_string());
        }
    };

    // 登记等待槽位并推送审批请求
    let task_id = Uuid::new_v4().to_string();
    let rx = waiter.put(task_id.clone());
    let req = CommandApprovalRequest {
        task_id: task_id.clone(),
        command: command.to_string(),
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

/// 命令被拒绝/审批失败时返回的结构化失败(与现有失败结构一致)
fn reject_output(command: &str, msg: &str) -> ToolOutput {
    ToolOutput::text(
        json!({
            "command": command,
            "success": false,
            "output": msg
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_when_output_empty() {
        assert!(is_execution_successful(""));
    }

    #[test]
    fn success_when_normal_output() {
        assert!(is_execution_successful("total 8\ndrwxr-xr-x 2 root root 4096"));
    }

    #[test]
    fn fails_on_command_not_found() {
        assert!(!is_execution_successful("bash: foo: command not found"));
    }

    #[test]
    fn fails_on_permission_denied() {
        assert!(!is_execution_successful("Permission denied"));
    }

    #[test]
    fn suggestion_for_command_not_found() {
        assert!(analyze_error("command not found").contains("软件未安装"));
    }

    #[test]
    fn suggestion_default_fallback() {
        assert_eq!(analyze_error("some weird error"), "执行失败,请检查命令和输出信息。");
    }
}
