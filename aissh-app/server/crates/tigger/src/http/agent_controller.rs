//! agent_controller — HTTP handler，直接调 domain 的 AgentRunner
//!
//! 6 个接口：
//!   GET  /api/v1/query_ai_agent_config_list   — 已注册 agent 列表
//!   POST /api/v1/create_session                — 创建会话（UUID）
//!   POST /api/v1/chat                          — 非流式对话
//!   POST /api/v1/chat_stream                   — SSE 流式对话
//!   GET  /api/v1/query_session_history         — 查询指定会话的历史记忆消息
//!   GET  /api/v1/query_session_list            — 查询某用户的所有会话（含标题）
//!
//! SSE event 路由规则（按 AgentEvent.kind）：
//!   "token"  ← StreamChunk（流式输出的每个 chunk）
//!   "done"   ← StepComplete（完成时取 event.output 作最终结果）
//!   "error"  ← Error
//!   "sink"   ← 其他所有（StepStart, ToolCall, ToolResult, WorkflowStart, WorkflowComplete, CompletionCall）

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse,
    },
    routing::{get, post},
    Json, Router,
};
use agent_runtime::{AIAgentReActService, ReActRequest};
use domain::agent::{
    AgentEvent, AgentEventKind, AgentKind, AgentRegistry, ArmoryFactory, WaiterService,
};
use domain::ssh::{GuardMode, GuardModeStore, SshConnectionService, SshFileService, SshTerminalService};
use futures::StreamExt;

use crate::http::dto::*;
use crate::http::ui_tool_socket::UiSocketHub;

/// 历史会话消息默认条数
///
/// 展示口径含 `role = trace` 的子代理事件行（每个子代理步骤/工具各一条），
/// 会占用条数配额，因此默认值比纯模型历史口径更大。
const DEFAULT_HISTORY_LIMIT: usize = 200;

// ============================================================================
// AppState — axum 注入的全局共享状态
// ============================================================================

/// HTTP 层共享状态（main.rs 装配完成后注入）
#[derive(Clone)]
pub struct AppState {
    pub registry: Arc<AgentRegistry>,
    /// 持有 ArmoryFactory 生命周期 = 应用生命周期
    /// 关键:ArmoryFactory 内部持有 McpClientRegistry → 持有所有 MCP RunningService
    pub _factory: Arc<ArmoryFactory>,
    pub ssh_connection_service: Arc<SshConnectionService>,
    pub ssh_terminal_service: Arc<SshTerminalService>,
    /// SSH 文件管理（SFTP 资源管理器）
    pub ssh_file_service: Arc<SshFileService>,
    /// ReAct 责任链服务（chat/chat_stream 经此中转，富化/剪裁/后处理留白）
    pub ai_agent_react_service: Arc<AIAgentReActService>,
    /// 方案选择等待服务（choose 工具挂起/唤醒）
    pub waiter_service: Arc<WaiterService>,
    /// 前端交互连接中心（WebSocket，实现 UiChoiceChannel）
    pub ui_socket_hub: Arc<UiSocketHub>,
    /// 会话级命令拦截模式暂存（前端 chat 请求上传 guardMode，按 sessionId 覆盖写）
    pub guard_mode_store: Arc<GuardModeStore>,
}

/// 应用前端上传的命令拦截模式(chat/chat_stream 共用)
///
/// 未提供/空串:不写入,读取时按缺省 `Rules`;非法值:告警并忽略(同样按 Rules)。
fn apply_guard_mode(state: &AppState, session_id: &str, guard_mode: Option<&str>) {
    if let Some(m) = guard_mode.map(str::trim).filter(|s| !s.is_empty()) {
        match m.parse::<GuardMode>() {
            Ok(mode) => state.guard_mode_store.set(session_id, mode),
            Err(e) => tracing::warn!("[chat] guardMode 非法值: {m},已忽略(按缺省 rules): {e}"),
        }
    }
    // 未提供/空串:不写入,读取时按缺省 rules
}

// ============================================================================
// 路由组装
// ============================================================================

/// 创建 agent 相关路由（带 /api/v1 前缀）
pub fn agent_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/query_ai_agent_config_list", get(query_agent_list))
        .route("/api/v1/create_session", post(create_session).get(create_session_get))
        .route("/api/v1/chat", post(chat))
        .route("/api/v1/chat_stream", post(chat_stream))
        .route("/api/v1/query_session_history", get(query_session_history))
        .route("/api/v1/query_session_list", get(query_session_list))
}

// ============================================================================
// 1. 查询已注册 agent 列表
// ============================================================================

async fn query_agent_list(
    State(state): State<AppState>,
) -> Json<ApiResponse<Vec<AiAgentConfigResponse>>> {
    let list: Vec<AiAgentConfigResponse> = state
        .registry
        .list_all()
        .into_iter()
        .map(|(_id, vo)| AiAgentConfigResponse {
            agent_id: vo.agent_id.clone(),
            agent_name: vo.agent_name.clone(),
            agent_desc: vo.agent_desc.clone(),
        })
        .collect();
    Json(ApiResponse::ok(list))
}

// ============================================================================
// 2. 创建会话（生成 UUID，暂不持久化）
// ============================================================================

async fn create_session(
    State(_state): State<AppState>,
    Json(_req): Json<CreateSessionRequest>,
) -> Json<ApiResponse<CreateSessionResponse>> {
    let session_id = uuid::Uuid::new_v4().to_string();
    Json(ApiResponse::ok(CreateSessionResponse { session_id }))
}

/// GET /api/v1/create_session?agentId=xxx&userId=xxx
/// 对齐 Java AgentServiceController#createSession(GET) 便捷接口
async fn create_session_get(
    State(state): State<AppState>,
    axum::extract::Query(req): axum::extract::Query<CreateSessionRequest>,
) -> Json<ApiResponse<CreateSessionResponse>> {
    create_session(State(state), Json(req)).await
}

// ============================================================================
// 3. 非流式对话 — 直接调 runner.run() 等完整结果
// ============================================================================

async fn chat(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> impl IntoResponse {
    let session_id = req
        .session_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    // 命令拦截模式暂存(须早于 chat,保证 agent 运行期间 store 已就绪)
    apply_guard_mode(&state, &session_id, req.guard_mode.as_deref());

    // 构造 ReAct 请求（经 agent_runtime 走 ReAct 链路封装，非流式直接调 runner.run）
    let react_req = ReActRequest::new(
        req.agent_id.clone(),
        req.user_id.clone(),
        session_id.clone(),
        req.message,
    );
    let react_req = match req.terminal_session_id.as_ref() {
        Some(tid) => react_req.with_terminal_session(tid.clone()),
        None => react_req,
    };

    // 调 runtime 层 service.chat() —— 不走责任链，直接透传 domain runner.run()
    match state.ai_agent_react_service.chat(react_req).await {
        Ok(content) => Json(ApiResponse::ok(ChatResponse { content, session_id })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse::<ChatResponse>::err("UN_ERROR", e.to_string())),
        )
            .into_response(),
    }
}

// ============================================================================
// 4. SSE 流式对话
//
//    AgentRunner.run_stream() 返回 AgentEventStream（Item = AgentEvent）
//    我们根据 AgentEvent.kind 把每个事件映射为对应的 SSE event name：
//      StreamChunk    → "token" (前端主窗口显示)
//      StepComplete   → "done" (带最终 output)
//      Error          → "error"
//      其他所有 kind  → "sink" (前端副窗口显示完整事件)
// ============================================================================

async fn chat_stream(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> impl IntoResponse {
    let session_id = req
        .session_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    // 命令拦截模式暂存(须早于 chat_stream,保证 agent 运行期间 store 已就绪)
    apply_guard_mode(&state, &session_id, req.guard_mode.as_deref());

    // 构造 ReAct 请求（经 agent_runtime 责任链：RootNode → AiCallNode → UserFeedbackNode）
    let react_req = ReActRequest::new(
        req.agent_id.clone(),
        req.user_id.clone(),
        session_id.clone(),
        req.message,
    );
    let react_req = match req.terminal_session_id.as_ref() {
        Some(tid) => react_req.with_terminal_session(tid.clone()),
        None => react_req,
    };

    // 调 runtime 层 service.chat_stream() 获取事件流
    //   AgentEvent → 按 kind 路由到 SSE event name
    // 注意：agent 未注册时 service 内部会返回一个只发 Error 事件的 stream，
    //   经 filter_map 后会作为 "error" SSE event 推给前端
    let sid_for_filter = session_id.clone();
    let event_stream = state.ai_agent_react_service.chat_stream(react_req);
    let sse_event_stream = event_stream
        .filter_map(move |ev: AgentEvent| {
            let sid = sid_for_filter.clone();
            async move {
                if ev.session_id != sid {
                    return None;
                }
                // 子代理事件一律 sink 全量透传:
                //  - 子代理 StepComplete 若走原路由会变 "done", 客户端以 final_output
                //    覆盖正文并误标完成;
                //  - 子代理 StreamChunk 走 "token" 会污染正文;
                //  - 子代理 Error 不应中断根流(派发工具的失败 JSON 已向模型报告)。
                // 根 agent 事件维持现有路由(不动)。
                let (event_name, data) = if ev.agent_kind == AgentKind::Sub {
                    let json = serde_json::to_string(&ev).unwrap_or_else(|e| format!(r#"{{"kind":"error","msg":"{}"}}"#, e));
                    ("sink", json)
                } else {
                // 根据 kind 决定 SSE event name
                match &ev.kind {
                    AgentEventKind::StreamChunk => {
                        let json = serde_json::json!({
                            "agent_name": ev.agent_name,
                            "content": ev.content.as_deref().unwrap_or(""),
                        });
                        ("token", serde_json::to_string(&json).unwrap_or_default())
                    }
                    AgentEventKind::StepComplete => {
                        let json = serde_json::json!({
                            "agent_name": ev.agent_name,
                            "final_output": ev.output.as_deref().unwrap_or(""),
                        });
                        ("done", serde_json::to_string(&json).unwrap_or_default())
                    }
                    AgentEventKind::Error => {
                        let json = serde_json::json!({
                            "agent_name": ev.agent_name,
                            "error": ev.error.as_deref().unwrap_or("unknown"),
                        });
                        ("error", serde_json::to_string(&json).unwrap_or_default())
                    }
                    // 其他所有 kind（StepStart, ToolCall, ToolResult, WorkflowStart, WorkflowComplete, CompletionCall）
                    // 统一走 "sink" event
                    _ => {
                        let json = serde_json::to_string(&ev).unwrap_or_else(|e| format!(r#"{{"kind":"error","msg":"{}"}}"#, e));
                        ("sink", json)
                    }
                }
                };
                Some(Ok::<_, std::convert::Infallible>(
                    Event::default().event(event_name).data(data),
                ))
            }
        });

    Sse::new(sse_event_stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

// ============================================================================
// 5. 查询历史会话消息
//
//    GET /api/v1/query_session_history?sessionId=xxx&limit=50
//    按 sessionId 返回该会话的长期记忆消息（时间正序），limit 缺省用默认值。
// ============================================================================

async fn query_session_history(
    State(state): State<AppState>,
    Query(q): Query<SessionHistoryQuery>,
) -> impl IntoResponse {
    let session_id = q.session_id.unwrap_or_default();
    if session_id.trim().is_empty() {
        return Json(ApiResponse::<Vec<SessionHistoryMessageResponse>>::err(
            "0002",
            "sessionId 不能为空",
        ))
        .into_response();
    }

    let limit = match q.limit {
        Some(n) if n > 0 => n,
        _ => DEFAULT_HISTORY_LIMIT,
    };

    // 展示口径：包含 role=trace 的子代理事件行（历史回放子代理派发卡/工具调用）；
    // 模型上下文仍走 load_recent_messages（不含 trace 行）
    match state
        .ai_agent_react_service
        .query_session_display_messages(&session_id, limit)
        .await
    {
        Ok(list) => {
            let dto: Vec<SessionHistoryMessageResponse> = list
                .into_iter()
                .map(|m| SessionHistoryMessageResponse {
                    role: m.role,
                    content: m.content,
                    tool_name: m.tool_name,
                    tool_args: m.tool_args,
                    tool_result: m.tool_result,
                    created_at: m.created_at,
                })
                .collect();
            Json(ApiResponse::ok(dto)).into_response()
        }
        Err(e) => Json(ApiResponse::<Vec<SessionHistoryMessageResponse>>::err(
            "0001",
            e.to_string(),
        ))
        .into_response(),
    }
}

// ============================================================================
// 6. 查询会话清单
//
//    GET /api/v1/query_session_list?userId=xxx
//    返回该用户名下所有会话（含标题，按最近活跃时间倒序）。
// ============================================================================

async fn query_session_list(
    State(state): State<AppState>,
    Query(q): Query<SessionListQuery>,
) -> impl IntoResponse {
    let user_id = q.user_id.unwrap_or_default();
    if user_id.trim().is_empty() {
        return Json(ApiResponse::<Vec<SessionMetaResponse>>::err(
            "0002",
            "userId 不能为空",
        ))
        .into_response();
    }

    match state.ai_agent_react_service.list_sessions_by_user(&user_id).await {
        Ok(list) => {
            let dto: Vec<SessionMetaResponse> = list
                .into_iter()
                .map(|m| SessionMetaResponse {
                    session_id: m.session_id,
                    user_id: m.user_id,
                    agent_id: m.agent_id,
                    title: m.title,
                    created_at: m.created_at,
                    updated_at: m.updated_at,
                })
                .collect();
            Json(ApiResponse::ok(dto)).into_response()
        }
        Err(e) => Json(ApiResponse::<Vec<SessionMetaResponse>>::err("0001", e.to_string()))
            .into_response(),
    }
}
