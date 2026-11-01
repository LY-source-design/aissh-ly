//! server/file_tool — SSH 文件内容读写动态工具（writeFile / readFile / editFile / appendFile）
//!
//! 供 sshFileAgent（文件写入子智能体）使用，与 ssh_tool（executeCommand）同款范式：
//! 进程内 `DynamicTool`，业务失败返回 `ToolOutput::text` 携带 success=false JSON，
//! 仅参数缺失抛 `invalid_args`。
//!
//! 统一约定（对齐方案 3.2）：
//! - 公共参数 `terminalSessionId`（与 executeCommand 一致），工具内经
//!   [`SshTerminalService::get_terminal_session`] 解析 `connection_id`，
//!   会话不存在返回结构化失败 `"SSH 终端会话不存在或已关闭: <id>"`；
//! - 写类工具（write/edit/append）执行前过 [`FileGuard`]（模式来源与 executeCommand
//!   相同：本 chat 会话最近一次请求上传的 guardMode，缺失按 Rules），命中拦截策略时
//!   经共享助手 [`request_approval`] 挂起等待前端人工审批；
//! - readFile 只读不过守卫，`maxBytes` 缺失默认 32KB、上限钳制 256KB；
//! - 返回统一 JSON：`{ "success": bool, "path": 规范化路径, ...业务字段, "output": 摘要文本 }`。

use std::sync::Arc;

use rig::tool::{DynamicTool, ToolContext, ToolExecutionError, ToolOutput};
use serde_json::json;

use super::approval::request_approval;
use crate::agent::service::interaction::{ToolSessionId, UiChoiceChannel};
use crate::agent::service::waiter_service::WaiterService;
use crate::ssh::service::{
    FileGuard, GuardMode, GuardModeStore, GuardVerdict, SshFileService, SshTerminalService,
};

/// 工具名：覆盖写文件（对齐 Java 侧方法名风格，camelCase）
pub const WRITE_FILE_TOOL_NAME: &str = "writeFile";
/// 工具名：读取文件内容
pub const READ_FILE_TOOL_NAME: &str = "readFile";
/// 工具名：查找替换编辑文件
pub const EDIT_FILE_TOOL_NAME: &str = "editFile";
/// 工具名：末尾追加写文件
pub const APPEND_FILE_TOOL_NAME: &str = "appendFile";

/// 参数名：SSH 终端会话 ID（与 executeCommand 一致）
const ARG_SESSION_ID: &str = "terminalSessionId";
/// 参数名：远程目标文件路径
const ARG_PATH: &str = "path";
/// 参数名：写入/追加的文本内容
const ARG_CONTENT: &str = "content";
/// 参数名：读取内容上限（字节，选填）
const ARG_MAX_BYTES: &str = "maxBytes";
/// 参数名：查找替换的原始文本
const ARG_OLD_STRING: &str = "oldString";
/// 参数名：查找替换的目标文本
const ARG_NEW_STRING: &str = "newString";
/// 参数名：是否替换全部匹配（选填，默认 false）
const ARG_REPLACE_ALL: &str = "replaceAll";

/// readFile 默认读取上限（32KB）
const DEFAULT_MAX_BYTES: u64 = 32 * 1024;
/// readFile 读取上限（256KB）：防一次拉爆模型上下文
const MAX_MAX_BYTES: u64 = 256 * 1024;

// ========== 构建器 ==========

/// 构造 readFile 动态工具（只读，不过守卫）
pub fn build_read_file_tool(
    file_service: Arc<SshFileService>,
    terminal_service: Arc<SshTerminalService>,
) -> DynamicTool {
    let description = "读取远程服务器文本文件内容。大文件默认只读前 32KB（可加大到 256KB），截断时 truncated=true。"
        .to_string();

    let parameters = json!({
        "type": "object",
        "properties": {
            ARG_SESSION_ID: {
                "type": "string",
                "description": "当前的 terminalSessionId,由用户在对话中提供"
            },
            ARG_PATH: {
                "type": "string",
                "description": "要读取的远程文件路径,建议使用绝对路径,如 /etc/nginx/nginx.conf"
            },
            ARG_MAX_BYTES: {
                "type": "integer",
                "description": "读取内容上限(字节),默认 32768,最大 262144。文件更大时只读前 maxBytes 字节并标记 truncated=true。"
            }
        },
        "required": [ARG_SESSION_ID, ARG_PATH]
    });

    DynamicTool::new(
        READ_FILE_TOOL_NAME,
        description,
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let file_service = Arc::clone(&file_service);
            let terminal_service = Arc::clone(&terminal_service);
            // 会话标识在进入 async 前取出为 owned String,避免 future 借用 ctx
            let chat_session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            Box::pin(async move {
                let session_id = require_str_arg(&args, ARG_SESSION_ID)?;
                let path = require_str_arg(&args, ARG_PATH)?;
                let max_bytes = parse_max_bytes(&args);
                // chat_session_id 仅写类工具审批需要,readFile 不用(显式丢弃避免 dead_code 噪音)
                let _ = chat_session_id;
                let connection_id =
                    match resolve_connection_id(&terminal_service, &session_id, &path).await {
                        Ok(id) => id,
                        Err(output) => return Ok(output),
                    };
                Ok(execute_read(&file_service, &connection_id, &path, max_bytes).await)
            })
        },
    )
}

/// 构造 writeFile 动态工具（覆盖写，过 FileGuard）
pub fn build_write_file_tool(
    file_service: Arc<SshFileService>,
    terminal_service: Arc<SshTerminalService>,
    guard: Arc<FileGuard>,
    mode_store: Arc<GuardModeStore>,
    waiter: Arc<WaiterService>,
    ui: Arc<dyn UiChoiceChannel>,
) -> DynamicTool {
    let description = "写入文本内容到远程服务器文件（覆盖写）。用于创建新文件或整体替换已有文件内容；只改局部内容请用 editFile，追加请用 appendFile。写入前建议先 readFile 确认目标文件现状。"
        .to_string();

    let parameters = json!({
        "type": "object",
        "properties": {
            ARG_SESSION_ID: {
                "type": "string",
                "description": "当前的 terminalSessionId,由用户在对话中提供"
            },
            ARG_PATH: {
                "type": "string",
                "description": "目标文件路径,建议使用绝对路径,如 /etc/nginx/conf.d/demo.conf;父目录不存在会自动创建"
            },
            ARG_CONTENT: {
                "type": "string",
                "description": "要写入的文本内容(整体覆盖目标文件;单次建议不超过 32KB,超大内容分多次 appendFile 追加)"
            }
        },
        "required": [ARG_SESSION_ID, ARG_PATH, ARG_CONTENT]
    });

    DynamicTool::new(
        WRITE_FILE_TOOL_NAME,
        description,
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let file_service = Arc::clone(&file_service);
            let terminal_service = Arc::clone(&terminal_service);
            let guard = Arc::clone(&guard);
            let mode_store = Arc::clone(&mode_store);
            let waiter = Arc::clone(&waiter);
            let ui = Arc::clone(&ui);
            // 会话标识在进入 async 前取出为 owned String,避免 future 借用 ctx
            let chat_session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            Box::pin(async move {
                let session_id = require_str_arg(&args, ARG_SESSION_ID)?;
                let path = require_str_arg(&args, ARG_PATH)?;
                let content = require_text_arg(&args, ARG_CONTENT)?;
                match authorize_write(
                    WRITE_FILE_TOOL_NAME,
                    &terminal_service,
                    &guard,
                    &mode_store,
                    &waiter,
                    ui.as_ref(),
                    chat_session_id.as_deref(),
                    &session_id,
                    &path,
                )
                .await?
                {
                    Ok(connection_id) => {
                        Ok(execute_write(&file_service, &connection_id, &path, &content).await)
                    }
                    Err(output) => Ok(output),
                }
            })
        },
    )
}

/// 构造 editFile 动态工具（查找替换，过 FileGuard）
pub fn build_edit_file_tool(
    file_service: Arc<SshFileService>,
    terminal_service: Arc<SshTerminalService>,
    guard: Arc<FileGuard>,
    mode_store: Arc<GuardModeStore>,
    waiter: Arc<WaiterService>,
    ui: Arc<dyn UiChoiceChannel>,
) -> DynamicTool {
    let description = "在远程服务器文件中做查找替换。oldString 必须能在文件中唯一匹配（除非 replaceAll=true），应包含足够上下文（如整行）。适合修改配置文件局部项。"
        .to_string();

    let parameters = json!({
        "type": "object",
        "properties": {
            ARG_SESSION_ID: {
                "type": "string",
                "description": "当前的 terminalSessionId,由用户在对话中提供"
            },
            ARG_PATH: {
                "type": "string",
                "description": "目标文件路径,建议使用绝对路径"
            },
            ARG_OLD_STRING: {
                "type": "string",
                "description": "要被替换的原始文本,必须与文件内容精确一致(含缩进/空格);匹配多处时需补充上下文或设置 replaceAll=true"
            },
            ARG_NEW_STRING: {
                "type": "string",
                "description": "替换后的新文本"
            },
            ARG_REPLACE_ALL: {
                "type": "boolean",
                "description": "是否替换全部匹配,默认 false。false 时 oldString 必须唯一匹配,否则报错要求补充上下文。"
            }
        },
        "required": [ARG_SESSION_ID, ARG_PATH, ARG_OLD_STRING, ARG_NEW_STRING]
    });

    DynamicTool::new(
        EDIT_FILE_TOOL_NAME,
        description,
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let file_service = Arc::clone(&file_service);
            let terminal_service = Arc::clone(&terminal_service);
            let guard = Arc::clone(&guard);
            let mode_store = Arc::clone(&mode_store);
            let waiter = Arc::clone(&waiter);
            let ui = Arc::clone(&ui);
            // 会话标识在进入 async 前取出为 owned String,避免 future 借用 ctx
            let chat_session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            Box::pin(async move {
                let session_id = require_str_arg(&args, ARG_SESSION_ID)?;
                let path = require_str_arg(&args, ARG_PATH)?;
                let old_string = require_text_arg(&args, ARG_OLD_STRING)?;
                let new_string = require_text_arg(&args, ARG_NEW_STRING)?;
                let replace_all = args
                    .get(ARG_REPLACE_ALL)
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match authorize_write(
                    EDIT_FILE_TOOL_NAME,
                    &terminal_service,
                    &guard,
                    &mode_store,
                    &waiter,
                    ui.as_ref(),
                    chat_session_id.as_deref(),
                    &session_id,
                    &path,
                )
                .await?
                {
                    Ok(connection_id) => Ok(execute_edit(
                        &file_service,
                        &connection_id,
                        &path,
                        &old_string,
                        &new_string,
                        replace_all,
                    )
                    .await),
                    Err(output) => Ok(output),
                }
            })
        },
    )
}

/// 构造 appendFile 动态工具（末尾追加，过 FileGuard）
pub fn build_append_file_tool(
    file_service: Arc<SshFileService>,
    terminal_service: Arc<SshTerminalService>,
    guard: Arc<FileGuard>,
    mode_store: Arc<GuardModeStore>,
    waiter: Arc<WaiterService>,
    ui: Arc<dyn UiChoiceChannel>,
) -> DynamicTool {
    let description = "向远程服务器文件末尾追加文本内容（不存在则创建）。适合写日志、crontab、hosts 等追加型场景。"
        .to_string();

    let parameters = json!({
        "type": "object",
        "properties": {
            ARG_SESSION_ID: {
                "type": "string",
                "description": "当前的 terminalSessionId,由用户在对话中提供"
            },
            ARG_PATH: {
                "type": "string",
                "description": "目标文件路径,建议使用绝对路径;父目录不存在会自动创建"
            },
            ARG_CONTENT: {
                "type": "string",
                "description": "要追加到文件末尾的文本内容"
            }
        },
        "required": [ARG_SESSION_ID, ARG_PATH, ARG_CONTENT]
    });

    DynamicTool::new(
        APPEND_FILE_TOOL_NAME,
        description,
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let file_service = Arc::clone(&file_service);
            let terminal_service = Arc::clone(&terminal_service);
            let guard = Arc::clone(&guard);
            let mode_store = Arc::clone(&mode_store);
            let waiter = Arc::clone(&waiter);
            let ui = Arc::clone(&ui);
            // 会话标识在进入 async 前取出为 owned String,避免 future 借用 ctx
            let chat_session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            Box::pin(async move {
                let session_id = require_str_arg(&args, ARG_SESSION_ID)?;
                let path = require_str_arg(&args, ARG_PATH)?;
                let content = require_text_arg(&args, ARG_CONTENT)?;
                match authorize_write(
                    APPEND_FILE_TOOL_NAME,
                    &terminal_service,
                    &guard,
                    &mode_store,
                    &waiter,
                    ui.as_ref(),
                    chat_session_id.as_deref(),
                    &session_id,
                    &path,
                )
                .await?
                {
                    Ok(connection_id) => {
                        Ok(execute_append(&file_service, &connection_id, &path, &content).await)
                    }
                    Err(output) => Ok(output),
                }
            })
        },
    )
}

// ========== 核心逻辑 ==========

/// 写类工具授权链路：解析 connection_id → 守卫判定 → 人工审批
///
/// 返回：
/// - `Ok(Ok(connection_id))`：放行，继续执行
/// - `Ok(Err(output))`：已生成结构化失败输出（会话不存在 / 审批拒绝 / 渠道不可用）
/// - `Err(..)`：参数类调用方错误（由 `?` 在更外层抛出）
#[allow(clippy::too_many_arguments)]
async fn authorize_write(
    tool_name: &str,
    terminal_service: &SshTerminalService,
    guard: &FileGuard,
    mode_store: &GuardModeStore,
    waiter: &WaiterService,
    ui: &dyn UiChoiceChannel,
    chat_session_id: Option<&str>,
    session_id: &str,
    path: &str,
) -> Result<Result<String, ToolOutput>, ToolExecutionError> {
    // 1. 解析 connection_id：会话不存在 → 结构化失败（复刻 executeCommand 语义）
    let connection_id = match resolve_connection_id(terminal_service, session_id, path).await {
        Ok(id) => id,
        Err(output) => return Ok(Err(output)),
    };

    // 2. 守卫判定：模式来源与 executeCommand 一致（本 chat 会话最近一次请求上传的
    //    guardMode；缺失/非法按缺省 Rules）
    let mode = chat_session_id
        .and_then(|sid| mode_store.get(sid))
        .unwrap_or(GuardMode::Rules);
    if let GuardVerdict::Confirm { reason } = guard.check(mode, path.trim()) {
        // 3. 命中拦截策略：挂起等待前端人工审批（action_text 复用命令审批面板展示）
        let action = format!("{tool_name} {path}");
        match request_approval(waiter, ui, chat_session_id, &action, &reason, mode).await {
            // 用户批准，继续执行
            Ok(true) => {}
            // 用户拒绝/超时/连接关闭：不执行，向模型返回结构化失败
            Ok(false) => {
                return Ok(Err(ToolOutput::text(failure_json(
                    path,
                    "用户拒绝执行该操作",
                ))))
            }
            // 渠道不可用/会话上下文缺失：不执行
            Err(msg) => return Ok(Err(ToolOutput::text(failure_json(path, &msg)))),
        }
    }

    Ok(Ok(connection_id))
}

/// 经终端会话缓存解析 connection_id；会话不存在返回结构化失败输出
async fn resolve_connection_id(
    terminal_service: &SshTerminalService,
    session_id: &str,
    path: &str,
) -> Result<String, ToolOutput> {
    match terminal_service.get_terminal_session(session_id).await {
        Some(session) => Ok(session.connection_id),
        None => Err(ToolOutput::text(failure_json(
            path,
            &format!("SSH 终端会话不存在或已关闭: {session_id}"),
        ))),
    }
}

/// writeFile 执行：覆盖写，返回规范化路径与写入字节数
async fn execute_write(
    file_service: &SshFileService,
    connection_id: &str,
    path: &str,
    content: &str,
) -> ToolOutput {
    match file_service.write_file(connection_id, path, content).await {
        Ok(target) => ToolOutput::text(
            json!({
                "path": target,
                "success": true,
                "bytesWritten": content.len(),
                "output": format!("已写入 {target}（{} 字节）", content.len())
            })
            .to_string(),
        ),
        Err(e) => {
            tracing::error!(
                "writeFile 执行异常: connectionId={} path={} err={}",
                connection_id,
                path,
                e
            );
            ToolOutput::text(failure_json(path, &format!("文件写入异常: {e}")))
        }
    }
}

/// appendFile 执行：末尾追加，返回规范化路径与写入字节数
async fn execute_append(
    file_service: &SshFileService,
    connection_id: &str,
    path: &str,
    content: &str,
) -> ToolOutput {
    match file_service.append_file(connection_id, path, content).await {
        Ok(target) => ToolOutput::text(
            json!({
                "path": target,
                "success": true,
                "bytesWritten": content.len(),
                "output": format!("已追加至 {target}（{} 字节）", content.len())
            })
            .to_string(),
        ),
        Err(e) => {
            tracing::error!(
                "appendFile 执行异常: connectionId={} path={} err={}",
                connection_id,
                path,
                e
            );
            ToolOutput::text(failure_json(path, &format!("文件追加异常: {e}")))
        }
    }
}

/// editFile 执行：查找替换，返回替换次数
///
/// 匹配失败/多处匹配的用户文案由 [`SshFileService::edit_file`] 内的
/// [`EditError::to_user_message`](crate::ssh::service::EditError::to_user_message) 生成，
/// 直接透传为 output。
async fn execute_edit(
    file_service: &SshFileService,
    connection_id: &str,
    path: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> ToolOutput {
    match file_service
        .edit_file(connection_id, path, old_string, new_string, replace_all)
        .await
    {
        Ok(count) => ToolOutput::text(
            json!({
                "path": path,
                "success": true,
                "replacements": count,
                "output": format!("已在 {path} 完成 {count} 处替换")
            })
            .to_string(),
        ),
        Err(e) => {
            tracing::debug!(
                "editFile 未执行替换: connectionId={} path={} err={}",
                connection_id,
                path,
                e
            );
            ToolOutput::text(failure_json(path, &e.to_string()))
        }
    }
}

/// readFile 执行：限量读文本内容
async fn execute_read(
    file_service: &SshFileService,
    connection_id: &str,
    path: &str,
    max_bytes: u64,
) -> ToolOutput {
    match file_service.read_file(connection_id, path, max_bytes).await {
        Ok(file) => {
            let mut output = format!("已读取 {} 字节", file.content.len());
            if file.truncated {
                output.push_str(&format!(
                    "（文件总大小 {} 字节，已按 maxBytes={max_bytes} 截断）",
                    file.size
                ));
            }
            ToolOutput::text(
                json!({
                    "path": file.path,
                    "success": true,
                    "content": file.content,
                    "size": file.size,
                    "truncated": file.truncated,
                    "output": output
                })
                .to_string(),
            )
        }
        Err(e) => {
            tracing::error!(
                "readFile 执行异常: connectionId={} path={} err={}",
                connection_id,
                path,
                e
            );
            ToolOutput::text(failure_json(path, &format!("文件读取异常: {e}")))
        }
    }
}

// ========== 辅助函数 ==========

/// 取必填字符串参数（trim 后非空）；缺失抛 `invalid_args`（调用方错误）
fn require_str_arg(args: &serde_json::Value, name: &str) -> Result<String, ToolExecutionError> {
    args.get(name)
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .ok_or_else(|| ToolExecutionError::invalid_args(format!("缺少参数 {name}")))
}

/// 取必填文本参数（原样保留，不 trim）
///
/// 内容类参数（写入内容 / 查找串 / 替换串）的首尾空白可能是有意义的，
/// 禁止 trim；缺省视为调用方错误抛 `invalid_args`。
fn require_text_arg(args: &serde_json::Value, name: &str) -> Result<String, ToolExecutionError> {
    args.get(name)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| ToolExecutionError::invalid_args(format!("缺少参数 {name}")))
}

/// 解析读取上限：缺失/非法/≤0 → 默认 32KB；超过 256KB 钳制到 256KB
fn parse_max_bytes(args: &serde_json::Value) -> u64 {
    args.get(ARG_MAX_BYTES)
        .and_then(|v| v.as_u64())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_BYTES)
        .min(MAX_MAX_BYTES)
}

/// 统一结构化失败输出（与 executeCommand 失败结构对齐：success=false + output 文案）
fn failure_json(path: &str, msg: &str) -> String {
    json!({
        "path": path,
        "success": false,
        "output": msg
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(pairs: serde_json::Value) -> serde_json::Value {
        pairs
    }

    #[test]
    fn require_str_arg_trims_and_rejects_empty() {
        let a = args(json!({ "path": "  /tmp/x  " }));
        assert_eq!(require_str_arg(&a, "path").unwrap(), "/tmp/x");
        let a = args(json!({ "path": "   " }));
        assert!(require_str_arg(&a, "path").is_err());
        let a = args(json!({}));
        assert!(require_str_arg(&a, "path").is_err());
    }

    #[test]
    fn require_text_arg_keeps_whitespace() {
        // 写入内容的首尾换行有意义,禁止 trim
        let a = args(json!({ "content": "  line\n" }));
        assert_eq!(require_text_arg(&a, "content").unwrap(), "  line\n");
        let a = args(json!({ "content": "" }));
        assert_eq!(require_text_arg(&a, "content").unwrap(), "");
        let a = args(json!({}));
        assert!(require_text_arg(&a, "content").is_err());
    }

    #[test]
    fn parse_max_bytes_defaults_and_clamps() {
        assert_eq!(parse_max_bytes(&args(json!({}))), DEFAULT_MAX_BYTES);
        assert_eq!(parse_max_bytes(&args(json!({ "maxBytes": 1024 }))), 1024);
        // 超上限钳制
        assert_eq!(
            parse_max_bytes(&args(json!({ "maxBytes": 10 * 1024 * 1024 }))),
            MAX_MAX_BYTES
        );
        // 非法值回落默认
        assert_eq!(parse_max_bytes(&args(json!({ "maxBytes": 0 }))), DEFAULT_MAX_BYTES);
        assert_eq!(
            parse_max_bytes(&args(json!({ "maxBytes": -1 }))),
            DEFAULT_MAX_BYTES
        );
        assert_eq!(
            parse_max_bytes(&args(json!({ "maxBytes": "big" }))),
            DEFAULT_MAX_BYTES
        );
    }

    #[test]
    fn failure_output_has_structured_shape() {
        let out = failure_json("/etc/nginx/nginx.conf", "用户拒绝执行该操作");
        let v: serde_json::Value = serde_json::from_str(&out).expect("应为合法 JSON");
        assert_eq!(v["path"], "/etc/nginx/nginx.conf");
        assert_eq!(v["success"], false);
        assert_eq!(v["output"], "用户拒绝执行该操作");
    }

    #[test]
    fn tool_names_follow_camel_case_convention() {
        assert_eq!(WRITE_FILE_TOOL_NAME, "writeFile");
        assert_eq!(READ_FILE_TOOL_NAME, "readFile");
        assert_eq!(EDIT_FILE_TOOL_NAME, "editFile");
        assert_eq!(APPEND_FILE_TOOL_NAME, "appendFile");
    }
}
