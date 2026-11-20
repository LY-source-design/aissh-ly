//! server/choose_tool — 方案选择动态工具
//!
//! 模型在给出多个可行方案时调用本工具:工具把「要解决的问题(question)+
//! 方案列表(options)」经 [`UiChoiceChannel`] 推送到前端,再按 taskId 挂起
//! 等待用户选择,收到结果后返回选中项,使 agent 按用户选择继续执行。
//!
//! 等待期间通过 [`WaiterService`] 的 oneshot 槽位挂起;前端经 WebSocket 回传
//! 选择结果后,由 trigger 层调用 `WaiterService::writer` 唤醒。
//!
//! 返回结构与 ssh_tool 一致:统一走 `ToolOutput::text` 携带 success 的 JSON,
//! 渠道不可用/超时/下标越界均不抛错,让模型看到结构化失败信息后自行降级。

use std::sync::Arc;
use std::time::Duration;

use rig::tool::{DynamicTool, ToolContext, ToolExecutionError, ToolOutput};
use serde_json::json;
use uuid::Uuid;

use crate::agent::service::interaction::{
    ChooseRequest, InteractionResult, ToolSessionId, UiChoiceChannel,
};
use crate::agent::service::waiter_service::WaiterService;

/// 工具名(注册键,对应 ssh-agent.yml 中 local.name)
pub const CHOOSE_TOOL_NAME: &str = "choose";

/// 参数名:待用户选择的方案列表
const ARG_OPTIONS: &str = "options";

/// 参数名:本次选择要解决的问题/背景(前端展示在方案列表上方)
const ARG_QUESTION: &str = "question";

/// 等待用户选择的最长时长(秒):超时返回结构化失败,避免工具永久挂起
const CHOOSE_TIMEOUT_SECS: u64 = 300;

/// 构造方案选择动态工具
///
/// 持有等待服务与前端通知端口,每次调用 clone 一份 Arc(廉价引用计数)。
pub fn build_choose_tool(
    waiter: Arc<WaiterService>,
    ui: Arc<dyn UiChoiceChannel>,
) -> DynamicTool {
    let description = "当你有多个可行方案需要用户从中选择时,调用本工具把方案列表推送到前端让用户选择,并等待用户的选择结果。\
        参数 question 用一句话说明「本次选择要解决的问题/背景」,options 为方案文本列表(至少 2 项,每项一句话说明);\
        question 与 options 会一并展示给用户,使其在看到选项前先了解需要解决什么问题。\
        工具返回用户选中的方案及其下标,随后请严格按用户所选方案继续执行。\
        若返回 success=false,表示前端交互渠道不可用或等待超时,此时请直接在回答中列出这些方案,让用户以文字回复选择。"
        .to_string();

    let parameters = json!({
        "type": "object",
        "properties": {
            ARG_QUESTION: {
                "type": "string",
                "description": "本次选择要解决的问题或背景,一句话说明(如「服务器上检测到多个 Web 服务端口冲突,需要确定保留哪一个」)"
            },
            ARG_OPTIONS: {
                "type": "array",
                "items": { "type": "string" },
                "description": "待用户选择的方案列表,每项为一句话方案描述(至少 2 项)"
            }
        },
        "required": [ARG_QUESTION, ARG_OPTIONS]
    });

    DynamicTool::new(
        CHOOSE_TOOL_NAME,
        description,
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let waiter = Arc::clone(&waiter);
            let ui = Arc::clone(&ui);
            // 会话标识在进入 async 前取出为 owned String,避免 future 借用 ctx
            let session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            Box::pin(async move { execute(&waiter, ui.as_ref(), session_id, &args).await })
        },
    )
}

/// 方案选择核心逻辑(与回调分离,便于后续单测)
async fn execute(
    waiter: &WaiterService,
    ui: &dyn UiChoiceChannel,
    session_id: Option<String>,
    args: &serde_json::Value,
) -> Result<ToolOutput, ToolExecutionError> {
    let question = parse_question(args);
    if question.is_empty() {
        return Err(ToolExecutionError::invalid_args(
            "参数 question 不能为空:需一句话说明本次选择要解决的问题".to_string(),
        ));
    }

    let options = parse_options(args);
    if options.len() < 2 {
        return Err(ToolExecutionError::invalid_args(
            "参数 options 至少需要 2 个非空方案".to_string(),
        ));
    }

    // 无会话上下文:无法定位前端连接,返回结构化失败让模型降级为文字列举
    let session_id = match session_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(s) => s,
        None => {
            return Ok(ToolOutput::text(
                json!({
                    "success": false,
                    "reason": "session_unavailable",
                    "message": "当前会话上下文缺失,无法向用户发起方案选择,请直接在回答中列出方案让用户回复选择。"
                })
                .to_string(),
            ));
        }
    };

    // 登记等待槽位并推送选择请求
    let task_id = Uuid::new_v4().to_string();
    let rx = waiter.put(task_id.clone());
    let req = ChooseRequest {
        task_id: task_id.clone(),
        question: question.clone(),
        options: options.clone(),
    };
    if !ui.notify_choose(&session_id, req).await {
        waiter.cancel(&task_id);
        return Ok(ToolOutput::text(
            json!({
                "success": false,
                "reason": "channel_unavailable",
                "taskId": task_id,
                "message": "前端交互渠道不可用(未建立 WebSocket 连接),无法发起方案选择,请直接在回答中列出方案让用户回复选择。"
            })
            .to_string(),
        ));
    }

    // 挂起等待用户选择(超时/连接关闭均返回结构化失败)
    match tokio::time::timeout(Duration::from_secs(CHOOSE_TIMEOUT_SECS), rx).await {
        Ok(Ok(InteractionResult::Choose(resp))) => {
            let idx = resp.selected_index;
            // 前端选择「其他」:回传下标为 options.len()(越界),并附带自定义内容;
            // 自定义内容非空时优先按自定义方案处理,不视为下标越界。
            if let Some(text) = resp
                .custom_input
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Ok(ToolOutput::text(
                    json!({
                        "success": true,
                        "taskId": task_id,
                        "selectedOption": text,
                        "custom": true,
                        "message": format!("用户选择了自定义方案:{}。请基于该方案继续执行。", text)
                    })
                    .to_string(),
                ));
            }
            match options.get(idx) {
                Some(opt) => Ok(ToolOutput::text(
                    json!({
                        "success": true,
                        "taskId": task_id,
                        "selectedIndex": idx,
                        "selectedOption": opt,
                        "message": format!("用户已选择方案 {}(下标 {})。请基于该方案继续执行。", opt, idx)
                    })
                    .to_string(),
                )),
                None => Ok(ToolOutput::text(
                    json!({
                        "success": false,
                        "reason": "invalid_index",
                        "taskId": task_id,
                        "selectedIndex": idx,
                        "message": "用户回传的方案下标越界,请重新发起方案选择。"
                    })
                    .to_string(),
                )),
            }
        }
        // 接收端被丢弃(等待槽位被撤销),视为连接关闭
        Ok(Err(_)) => Ok(ToolOutput::text(
            json!({
                "success": false,
                "reason": "channel_closed",
                "taskId": task_id,
                "message": "用户交互连接已关闭,未能收到选择结果,请直接在回答中列出方案让用户回复选择。"
            })
            .to_string(),
        )),
        // 防御性分支:前端回传了非选择类交互结果(协议错乱),视为无效
        Ok(Ok(_)) => {
            waiter.cancel(&task_id);
            Ok(ToolOutput::text(
                json!({
                    "success": false,
                    "reason": "unexpected_result",
                    "taskId": task_id,
                    "message": "收到非预期的交互结果,未能取得方案选择,请重新发起方案选择。"
                })
                .to_string(),
            ))
        }
        Err(_) => {
            waiter.cancel(&task_id);
            Ok(ToolOutput::text(
                json!({
                    "success": false,
                    "reason": "timeout",
                    "taskId": task_id,
                    "message": format!(
                        "等待用户选择超时({} 秒),请告知用户可在前端重新选择,或让其直接文字回复方案。",
                        CHOOSE_TIMEOUT_SECS
                    )
                })
                .to_string(),
            ))
        }
    }
}

/// 解析 question 参数:去除首尾空白(空串表示缺失,由调用方校验)
fn parse_question(args: &serde_json::Value) -> String {
    args.get(ARG_QUESTION)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// 解析 options 参数:过滤空白项,保持原顺序
fn parse_options(args: &serde_json::Value) -> Vec<String> {
    args.get(ARG_OPTIONS)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}
