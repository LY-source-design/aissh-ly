//! server/ssh_tool — SSH executeCommand 动态工具
//!
//! 对照 Java pers.ly.domain.agent.service.armory.matter.mcp.server.SshExecuteMcpService:
//!   @Tool(description = "执行shell命令")
//!   Map<String,Object> executeCommand(terminalSessionId, command)
//!
//! 返回结构与 Java 端一致:command / output / success / suggestion(失败时)。
//! 底层调用 domain::ssh::service::SshTerminalService::execute_command,
//! 该服务封装了 PTY 通道写入、输出稳定判定、回显/prompt/ANSI 清理。

use std::sync::Arc;

use rig::tool::{DynamicTool, ToolContext, ToolExecutionError, ToolOutput};
use serde_json::json;

use crate::ssh::service::SshTerminalService;

/// 工具名(对齐 Java 暴露给模型的方法名,降低提示词迁移成本)
pub const SSH_EXECUTE_TOOL_NAME: &str = "executeCommand";

/// 参数名:SSH 终端会话 ID(对齐 Java terminalSessionId)
const ARG_SESSION_ID: &str = "terminalSessionId";
/// 参数名:要执行的 shell 命令(对齐 Java command)
const ARG_COMMAND: &str = "command";

/// 构造 SSH executeCommand 动态工具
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
