//! interaction/model — 方案选择交互值对象

use serde::{Deserialize, Serialize};

use crate::agent::service::armory::event::AgentEvent;

/// 方案选择请求(server → 前端)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChooseRequest {
    /// 本次选择的任务标识(工具调用唯一编号),前端回传时原样带回
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// 待用户选择的方案列表(每项为一句方案描述)
    pub options: Vec<String>,
}

/// 方案选择响应(前端 → server)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChooseResponse {
    /// 对应 [`ChooseRequest`] 的 taskId
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// 用户选中的方案下标(0-based)
    ///
    /// 选择「其他」时前端回传 `options.len()`(即越界下标),并携带 `custom_input`。
    #[serde(rename = "selectedIndex")]
    pub selected_index: usize,
    /// 用户选择「其他」时填写的自定义内容
    #[serde(rename = "customInput", default, skip_serializing_if = "Option::is_none")]
    pub custom_input: Option<String>,
}

/// rig `ToolContext` 中携带的会话标识(键类型)
///
/// `choose` 工具经 ToolContext 读取当前对话 sessionId,用于定位前端 WebSocket
/// 连接;由 EventAgent 在发起 rig 调用前注入。
#[derive(Debug, Clone)]
pub struct ToolSessionId(pub String);

/// rig `ToolContext` 中携带的用户标识(键类型)
///
/// 子代理调度工具经 ToolContext 读取当前 user_id,与 session_id 一起
/// 调用子 agent runner,保证子 agent 事件带上正确的 user_id 归属;
/// 由 EventAgent 在发起 rig 调用前注入。
#[derive(Debug, Clone)]
pub struct ToolUserId(pub String);

/// rig `ToolContext` 中携带的 SSH 终端会话标识(键类型)
///
/// 子代理调度工具经 ToolContext 读取 terminalSessionId,透传给子 agent runner,
/// 子 agent(EventAgent)将其注入消息前缀,使 executeCommand 能拿到真实会话 ID。
/// 无 SSH 终端会话的请求(如纯对话)不注入,取不到时为 None。
#[derive(Debug, Clone)]
pub struct ToolTerminalSessionId(pub String);

/// rig `ToolContext` 中携带的根事件流发送端(键类型,克隆)
///
/// 子代理派发工具经 ToolContext 读取,把 enrich 后的子 agent 事件
/// 转发进根 agent 事件流 —— 复用单一有序通道,seq 分配/sink 下沉/
/// SSE 出口由既有链路(SinkService.attach → 控制器)自动完成。
/// 由 EventAgent 在 spawn_event_stream 创建 (tx, rx) 时注入。
#[derive(Debug, Clone)]
pub struct ToolEventTx(pub futures::channel::mpsc::Sender<AgentEvent>);

/// rig `ToolContext` 中携带的当前(父) agent 名称(键类型)
///
/// 派发工具将其写入子代理事件的 parent_agent_name 字段,供客户端
/// 按父子关系归组渲染;由 EventAgent 在 spawn_event_stream 注入自身 agent 名。
#[derive(Debug, Clone)]
pub struct ToolParentAgentName(pub String);
