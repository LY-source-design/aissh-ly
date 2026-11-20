//! interaction/model — 人机交互值对象(方案选择 + 命令审批)

use serde::{Deserialize, Serialize};

use crate::agent::service::armory::event::AgentEvent;

/// 方案选择请求(server → 前端)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChooseRequest {
    /// 本次选择的任务标识(工具调用唯一编号),前端回传时原样带回
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// 本次选择要解决的问题/背景(一句话说明,前端展示在方案列表上方,
    /// 让用户在看到选项前先了解「为什么需要做这个选择」)
    pub question: String,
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

/// 命令审批请求(server → 前端)
///
/// AI 工具通道下发危险命令命中拦截策略时,由 sshExecute 工具经
/// [`UiChoiceChannel::notify_command_approval`] 推送,前端渲染审批面板。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandApprovalRequest {
    /// 本次审批的任务标识(工具调用唯一编号),前端回传时原样带回
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// 待执行的命令文本(等宽展示)
    pub command: String,
    /// 拦截原因(如「命中危险规则：删除根目录」「全量审查模式：所有命令均需人工确认」)
    pub reason: String,
    /// 当前拦截模式("confirm_all" | "rules",前端徽标展示用)
    pub mode: String,
}

/// 命令审批响应(前端 → server)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandApprovalResponse {
    /// 对应 [`CommandApprovalRequest`] 的 taskId
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// 用户是否批准执行
    pub approved: bool,
}

/// 人机交互等待结果:WaiterService 挂起槽位的载荷类型
///
/// 方案选择与命令审批共用同一 taskId → oneshot 映射(单 map + 枚举判别,
/// 保持类型安全);choose 工具收到 CommandApproval 变体 / 命令审批收到
/// Choose 变体均属异常(前端回传错乱),按防御性分支处理。
#[derive(Debug, Clone)]
pub enum InteractionResult {
    Choose(ChooseResponse),
    CommandApproval(CommandApprovalResponse),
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
