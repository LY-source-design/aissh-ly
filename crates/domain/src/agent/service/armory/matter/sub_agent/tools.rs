//! sub_agent/tools — 3 个动态调度工具构建器
//!
//! 对应设计文档 .trae/documents/sub-agent-dispatch-design.md 第 3.4 节。
//!
//! | 构建器 | 工具名 | 参数 schema | 行为 |
//! |---|---|---|---|
//! | build_sub_agent_dispatch_tool | 子 agent 名(如 `researcher`) | `{task: string}` | runner.run_stream + 黑盒收集输出(不产 sink 事件) |
//! | build_batch_sub_agent_dispatch_tool | `batchDispatchSubAgents` | `{tasks: [{id, agent, task, dependsOn?}]}` | PlanValidate → Orchestrator |
//! | build_dynamic_plan_dispatch_tool | `dynamicPlanDispatch` | `{goal: string}` | PlanAgent.run_stream → PlanParser → PlanValidate → Orchestrator |
//!
//! 错误约定(对齐 ssh_tool/choose_tool):业务失败返回 ToolOutput::text 携带
//! success=false 的结构化 JSON,仅参数结构错误抛 ToolExecutionError::invalid_args。
//! user_id/session_id 从 ToolContext 取(ToolUserId/ToolSessionId),缺失时返回结构化失败。

use std::sync::Arc;

use futures::SinkExt;
use futures::channel::mpsc::Sender;
use rig::tool::{DynamicTool, ToolContext, ToolExecutionError, ToolOutput};
use serde_json::json;
use uuid::Uuid;

use super::orchestrator::{DispatchEvents, DynamicAgentOrchestrator, PlanTask};
use super::plan::{PlanParser, PlanPlan, PlanValidate};
use super::SubAgentDispatchService;
use crate::agent::service::armory::event::{AgentEvent, AgentEventKind, AgentKind, EventAgent};
use crate::agent::service::armory::runner::{
    AgentRunner, SubAgentMark, collect_stream_output, forward_stream_output,
};
use crate::agent::service::interaction::{
    ToolEventTx, ToolParentAgentName, ToolSessionId, ToolTerminalSessionId, ToolUserId,
};

/// 批量派发工具名
pub const BATCH_DISPATCH_TOOL_NAME: &str = "batchDispatchSubAgents";
/// 动态计划派发工具名
pub const DYNAMIC_PLAN_TOOL_NAME: &str = "dynamicPlanDispatch";

/// 子代理事件透出配置(设计文档 5.4 / P2-2 起由 `SubAgentConfig.forward-events` 驱动)
///
/// - `enabled`: false 时派发完全退化为黑盒(不转发任何子代理事件, 旧行为);
/// - `stream_chunks`: 子代理流式文本是否透出(默认 false 降噪)。
#[derive(Debug, Clone, Copy)]
pub struct ForwardEventsConfig {
    pub enabled: bool,
    pub stream_chunks: bool,
}

impl Default for ForwardEventsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            stream_chunks: false,
        }
    }
}

/// 派发执行环境 — 进入 async 前从 ToolContext 提取的 owned 值
struct DispatchEnv {
    user_id: String,
    session_id: String,
    terminal_session_id: Option<String>,
    /// 根 agent 事件流发送端(P1-1 由 EventAgent 注入; None = 不透出)
    event_tx: Option<Sender<AgentEvent>>,
    /// 当前(父) agent 名(P1-1 注入)
    parent_agent_name: Option<String>,
}

/// 发一条派发生命周期事件(`SubAgentStart` / `SubAgentComplete`, `agent_kind = Root`)
///
/// `agent_name` = 派发工具名(单派发 = 子代理名),前端据此挂到对应根 ToolCall 卡;
/// `dispatch_id`/`parent_agent_name` 供客户端归组子代理事件;sequence = 0 占位,
/// 由 SinkService.attach 统一分配;发送失败(根流已断)静默忽略,不阻断派发。
async fn emit_dispatch_event(
    env: &DispatchEnv,
    kind: AgentEventKind,
    agent_name: &str,
    dispatch_id: &str,
    input: Option<String>,
    output: Option<String>,
    error: Option<String>,
) {
    let Some(tx) = env.event_tx.as_ref() else {
        return;
    };
    let mut tx = tx.clone();
    let mut ev = AgentEvent::new(kind, agent_name, &env.user_id, &env.session_id, 0);
    ev.agent_kind = AgentKind::Root;
    ev.dispatch_id = Some(dispatch_id.to_string());
    ev.parent_agent_name = env.parent_agent_name.clone();
    ev.input = input;
    ev.output = output;
    ev.error = error;
    let _ = tx.send(ev).await;
}

/// 构造单派发工具:工具名 = 子 agent 名,参数 `{task: string}`
///
/// 每次模型调用 clone 一份 Arc(廉价引用计数),实际执行委托给子 agent 的
/// EventAgent runner —— `forward.enabled` 且注入了事件流时走
/// forward_stream_output 透出(子代理过程可见),否则黑盒收集。
pub fn build_sub_agent_dispatch_tool(
    agent_name: impl Into<String>,
    description: impl Into<String>,
    runner: Arc<dyn AgentRunner>,
    forward: ForwardEventsConfig,
) -> DynamicTool {
    let agent_name: String = agent_name.into();
    let description = description.into();

    let parameters = json!({
        "type": "object",
        "properties": {
            "task": {
                "type": "string",
                "description": format!("要指派给 {agent_name} 执行的具体任务描述")
            }
        },
        "required": ["task"]
    });

    DynamicTool::new(
        agent_name.clone(),
        description,
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let agent_name = agent_name.clone();
            let runner = Arc::clone(&runner);
            // 会话/用户标识在进入 async 前取出为 owned String,避免 future 借用 ctx
            let user_id = ctx.get::<ToolUserId>().map(|u| u.0.clone());
            let session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            let terminal_session_id = ctx.get::<ToolTerminalSessionId>().map(|t| t.0.clone());
            // 根事件流发送端 + 父 agent 名(P1-1 注入; 未注入时退化为黑盒)
            let event_tx = ctx.get::<ToolEventTx>().map(|t| t.0.clone());
            let parent_agent_name = ctx.get::<ToolParentAgentName>().map(|p| p.0.clone());
            Box::pin(async move {
                dispatch_single(
                    &agent_name,
                    &runner,
                    forward,
                    user_id,
                    session_id,
                    terminal_session_id,
                    event_tx,
                    parent_agent_name,
                    &args,
                )
                .await
            })
        },
    )
}

/// 单派发核心逻辑
///
/// `forward.enabled` 且注入了事件流发送端时(设计文档 5.4.1):
/// ① 发 `SubAgentStart`(agent_name = 子代理名, input = 任务清单);
/// ② `forward_stream_output` 转发消费子代理事件流(替代黑盒丢弃);
/// ③ 发 `SubAgentComplete`(Ok/Err 均发, error 分支带原因)。
/// 否则退化为 `collect_stream_output` 黑盒收集,行为与改造前一致。
/// 返回 JSON `{success, agent, output}` 结构不变。
#[allow(clippy::too_many_arguments)]
async fn dispatch_single(
    agent_name: &str,
    runner: &Arc<dyn AgentRunner>,
    forward: ForwardEventsConfig,
    user_id: Option<String>,
    session_id: Option<String>,
    terminal_session_id: Option<String>,
    event_tx: Option<Sender<AgentEvent>>,
    parent_agent_name: Option<String>,
    args: &serde_json::Value,
) -> Result<ToolOutput, ToolExecutionError> {
    let task = args
        .get("task")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ToolExecutionError::invalid_args("缺少参数 task".to_string()))?;

    // 会话/用户上下文缺失:无法正确归属子 agent 事件,返回结构化失败
    let (user_id, session_id) = match (
        user_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        session_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
    ) {
        (Some(u), Some(s)) => (u, s),
        _ => {
            return Ok(ToolOutput::text(
                json!({
                    "success": false,
                    "agent": agent_name,
                    "reason": "context_unavailable",
                    "message": "当前会话上下文缺失,无法派发子任务。"
                })
                .to_string(),
            ));
        }
    };

    let env = DispatchEnv {
        user_id,
        session_id,
        terminal_session_id,
        event_tx,
        parent_agent_name,
    };

    // 透出关闭 / 未注入事件流 → 黑盒收集(旧行为)
    if !forward.enabled || env.event_tx.is_none() {
        return Ok(finish_single(
            agent_name,
            collect_stream_output(
                runner.run_stream(
                    &env.user_id,
                    &env.session_id,
                    env.terminal_session_id.as_deref(),
                    task.to_string(),
                ),
            )
            .await,
        ));
    }

    // ① 派发开始(agent_name = 子代理名, input = 任务清单)
    let dispatch_id = Uuid::new_v4().to_string();
    let parent_agent_name = env
        .parent_agent_name
        .clone()
        .unwrap_or_else(|| agent_name.to_string());
    emit_dispatch_event(
        &env,
        AgentEventKind::SubAgentStart,
        agent_name,
        &dispatch_id,
        Some(json!([{ "id": null, "agent": agent_name, "task": task }]).to_string()),
        None,
        None,
    )
    .await;

    // ② 转发消费(替代 collect_stream_output)
    let result = forward_stream_output(
        runner.run_stream(
            &env.user_id,
            &env.session_id,
            env.terminal_session_id.as_deref(),
            task.to_string(),
        ),
        env.event_tx.clone(),
        &SubAgentMark {
            dispatch_id: dispatch_id.clone(),
            parent_agent_name,
            task_id: None,
        },
        forward.stream_chunks,
    )
    .await;

    // ③ 派发结束(Ok/Err 均发, error 分支带原因)
    match &result {
        Ok(output) => {
            emit_dispatch_event(
                &env,
                AgentEventKind::SubAgentComplete,
                agent_name,
                &dispatch_id,
                None,
                Some(output.clone()),
                None,
            )
            .await
        }
        Err(e) => {
            emit_dispatch_event(
                &env,
                AgentEventKind::SubAgentComplete,
                agent_name,
                &dispatch_id,
                None,
                None,
                Some(e.to_string()),
            )
            .await
        }
    }

    Ok(finish_single(agent_name, result))
}

/// 单派发结果收尾:组装返回 JSON `{success, agent, output}`(结构不变)
fn finish_single(agent_name: &str, result: anyhow::Result<String>) -> ToolOutput {
    match result {
        Ok(output) => ToolOutput::text(
            json!({
                "success": true,
                "agent": agent_name,
                "output": output
            })
            .to_string(),
        ),
        Err(e) => {
            tracing::warn!("[sub-agent] 子 agent {} 执行失败: {}", agent_name, e);
            ToolOutput::text(
                json!({
                    "success": false,
                    "agent": agent_name,
                    "output": format!("子 agent {agent_name} 执行失败: {e}")
                })
                .to_string(),
            )
        }
    }
}

/// 构造批量派发工具:`batchDispatchSubAgents`,参数 `{tasks: [{id, agent, task, dependsOn?}]}`
///
/// 闭包捕获 `Arc<SubAgentDispatchService>` + agent_id + allowed(该父 agent 的
/// 子代理名单,用于拦截越界 agent 引用)+ forward(事件透出配置)。
pub fn build_batch_sub_agent_dispatch_tool(
    service: Arc<SubAgentDispatchService>,
    agent_id: impl Into<String>,
    allowed: Vec<String>,
    forward: ForwardEventsConfig,
) -> DynamicTool {
    let agent_id: String = agent_id.into();

    let parameters = json!({
        "type": "object",
        "properties": {
            "tasks": {
                "type": "array",
                "description": "任务列表,每项 {id, agent, task, dependsOn?};无依赖的任务并行执行,有依赖的等上游完成后执行",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "任务唯一标识" },
                        "agent": { "type": "string", "description": "执行任务的子 agent 名" },
                        "task": { "type": "string", "description": "任务描述(派发给子 agent 的 prompt)" },
                        "dependsOn": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "依赖的上游任务 id 列表,可省略"
                        }
                    },
                    "required": ["id", "agent", "task"]
                }
            }
        },
        "required": ["tasks"]
    });

    DynamicTool::new(
        BATCH_DISPATCH_TOOL_NAME,
        "批量派发子任务:一次性给出按依赖关系组织好的任务列表,系统按依赖分层并行执行,最后汇总各任务结果。适用于可拆分为多个子任务的目标。".to_string(),
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let service = Arc::clone(&service);
            let agent_id = agent_id.clone();
            let allowed = allowed.clone();
            let user_id = ctx.get::<ToolUserId>().map(|u| u.0.clone());
            let session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            let terminal_session_id = ctx.get::<ToolTerminalSessionId>().map(|t| t.0.clone());
            let event_tx = ctx.get::<ToolEventTx>().map(|t| t.0.clone());
            let parent_agent_name = ctx.get::<ToolParentAgentName>().map(|p| p.0.clone());
            Box::pin(async move {
                dispatch_batch(
                    &service,
                    &agent_id,
                    &allowed,
                    forward,
                    user_id,
                    session_id,
                    terminal_session_id,
                    event_tx,
                    parent_agent_name,
                    &args,
                )
                .await
            })
        },
    )
}

/// 批量派发核心逻辑
///
/// `forward.enabled` 且注入了事件流发送端时(设计文档 5.4.3):
/// 入口发 `SubAgentStart`(agent_name = `batchDispatchSubAgents`,
/// input = 全量任务清单)后,经 `execute_with_events` 让层内每个 task 的
/// run_stream 转发进根事件流(task_id = Some(task.id) 归组);结束发
/// `SubAgentComplete`。否则退化为黑盒 `execute`,行为与改造前一致。
/// 返回 JSON `{success, output}` 结构不变。
#[allow(clippy::too_many_arguments)]
async fn dispatch_batch(
    service: &Arc<SubAgentDispatchService>,
    agent_id: &str,
    allowed: &[String],
    forward: ForwardEventsConfig,
    user_id: Option<String>,
    session_id: Option<String>,
    terminal_session_id: Option<String>,
    event_tx: Option<Sender<AgentEvent>>,
    parent_agent_name: Option<String>,
    args: &serde_json::Value,
) -> Result<ToolOutput, ToolExecutionError> {
    // 参数结构错误(非业务失败)才抛 invalid_args
    let tasks: Vec<PlanTask> = match args.get("tasks") {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| ToolExecutionError::invalid_args(format!("tasks 参数结构错误: {e}")))?,
        None => {
            return Err(ToolExecutionError::invalid_args(
                "缺少参数 tasks".to_string(),
            ));
        }
    };

    let (user_id, session_id) = match (
        user_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        session_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
    ) {
        (Some(u), Some(s)) => (u, s),
        _ => {
            return Ok(ToolOutput::text(
                json!({
                    "success": false,
                    "reason": "context_unavailable",
                    "message": "当前会话上下文缺失,无法批量派发子任务。"
                })
                .to_string(),
            ));
        }
    };

    // 越界 agent 拦截:任务 agent 必须在该父 agent 的子代理名单内
    let plan = PlanPlan { tasks };
    if let Err(e) = PlanValidate::validate(&plan) {
        return Ok(failure_output(e.to_string()));
    }
    for t in &plan.tasks {
        if !allowed.iter().any(|a| a == &t.agent) {
            return Ok(failure_output(format!(
                "任务 {} 的 agent '{}' 不在可用子代理名单内",
                t.id, t.agent
            )));
        }
    }

    let env = DispatchEnv {
        user_id,
        session_id,
        terminal_session_id,
        event_tx,
        parent_agent_name,
    };

    // 透出关闭 / 未注入事件流 → 黑盒执行(旧行为)
    if !forward.enabled || env.event_tx.is_none() {
        let orchestrator = DynamicAgentOrchestrator::new(Arc::clone(service), agent_id);
        return match orchestrator
            .execute(
                &env.user_id,
                &env.session_id,
                env.terminal_session_id.as_deref(),
                plan.tasks,
            )
            .await
        {
            Ok(report) => Ok(ToolOutput::text(
                json!({
                    "success": true,
                    "output": report
                })
                .to_string(),
            )),
            Err(e) => {
                tracing::warn!("[sub-agent] 批量派发执行失败: {}", e);
                Ok(failure_output(e.to_string()))
            }
        };
    }

    // 入口:发 SubAgentStart(agent_name = batchDispatchSubAgents, input = 全量任务清单)
    let dispatch_id = Uuid::new_v4().to_string();
    let parent_agent_name = env
        .parent_agent_name
        .clone()
        .unwrap_or_else(|| agent_id.to_string());
    let task_list = json!(
        plan.tasks
            .iter()
            .map(|t| json!({ "id": t.id, "agent": t.agent, "task": t.task }))
            .collect::<Vec<_>>()
    )
    .to_string();
    emit_dispatch_event(
        &env,
        AgentEventKind::SubAgentStart,
        BATCH_DISPATCH_TOOL_NAME,
        &dispatch_id,
        Some(task_list),
        None,
        None,
    )
    .await;

    let orchestrator = DynamicAgentOrchestrator::new(Arc::clone(service), agent_id);
    let result = orchestrator
        .execute_with_events(
            &env.user_id,
            &env.session_id,
            env.terminal_session_id.as_deref(),
            plan.tasks,
            Some(DispatchEvents {
                event_tx: env.event_tx.clone(),
                parent_agent_name,
                dispatch_id: dispatch_id.clone(),
                forward_stream_chunks: forward.stream_chunks,
            }),
        )
        .await;

    // 结束:Ok/Err 均发(Ok → output = 聚合报告, Err → error)
    match &result {
        Ok(report) => {
            emit_dispatch_event(
                &env,
                AgentEventKind::SubAgentComplete,
                BATCH_DISPATCH_TOOL_NAME,
                &dispatch_id,
                None,
                Some(report.clone()),
                None,
            )
            .await
        }
        Err(e) => {
            emit_dispatch_event(
                &env,
                AgentEventKind::SubAgentComplete,
                BATCH_DISPATCH_TOOL_NAME,
                &dispatch_id,
                None,
                None,
                Some(e.to_string()),
            )
            .await
        }
    }

    match result {
        Ok(report) => Ok(ToolOutput::text(
            json!({
                "success": true,
                "output": report
            })
            .to_string(),
        )),
        Err(e) => {
            tracing::warn!("[sub-agent] 批量派发执行失败: {}", e);
            Ok(failure_output(e.to_string()))
        }
    }
}

/// 构造动态计划派发工具:`dynamicPlanDispatch`,参数 `{goal: string}`
///
/// 执行路径:PlanAgent.run(goal) → PlanParser::parse → PlanValidate::validate
/// → Orchestrator 执行 → 聚合 JSON。
/// 额外捕获 PlanAgent 的 `Arc<EventAgent>`(装配期经 PlannerAgentBuilder 构建并装饰)。
pub fn build_dynamic_plan_dispatch_tool(
    service: Arc<SubAgentDispatchService>,
    agent_id: impl Into<String>,
    allowed: Vec<String>,
    plan_agent: Arc<EventAgent>,
    forward: ForwardEventsConfig,
) -> DynamicTool {
    let agent_id: String = agent_id.into();

    let parameters = json!({
        "type": "object",
        "properties": {
            "goal": {
                "type": "string",
                "description": "要达成的目标描述,系统会先规划子任务再分派给合适的子 agent 执行"
            }
        },
        "required": ["goal"]
    });

    DynamicTool::new(
        DYNAMIC_PLAN_TOOL_NAME,
        "动态计划派发:给出一个目标,系统先由规划器拆解为子任务计划,校验通过后按依赖分层并行执行,最后汇总结果。适用于目标明确但拆解方式需要由系统决定的场景。".to_string(),
        parameters,
        move |ctx: &mut ToolContext, args: serde_json::Value| {
            let service = Arc::clone(&service);
            let agent_id = agent_id.clone();
            let allowed = allowed.clone();
            let plan_agent = Arc::clone(&plan_agent);
            let user_id = ctx.get::<ToolUserId>().map(|u| u.0.clone());
            let session_id = ctx.get::<ToolSessionId>().map(|s| s.0.clone());
            let terminal_session_id = ctx.get::<ToolTerminalSessionId>().map(|t| t.0.clone());
            let event_tx = ctx.get::<ToolEventTx>().map(|t| t.0.clone());
            let parent_agent_name = ctx.get::<ToolParentAgentName>().map(|p| p.0.clone());
            Box::pin(async move {
                dispatch_dynamic_plan(
                    &service,
                    &agent_id,
                    &allowed,
                    &plan_agent,
                    forward,
                    user_id,
                    session_id,
                    terminal_session_id,
                    event_tx,
                    parent_agent_name,
                    &args,
                )
                .await
            })
        },
    )
}

/// 动态计划派发核心逻辑
///
/// `forward.enabled` 且注入了事件流发送端时(设计文档 5.4.2):
/// ① 规划前发 `SubAgentStart`(input = `[{id: null, agent: "planner", task: goal}]`);
/// ② 规划 agent 的 run_stream 走 forward_stream_output(task_id = Some("plan"),
///    用户可见"拆解计划"过程);
/// ③ parse/validate 不变;
/// ④ 计划任务经 `execute_with_events` 执行(task_id = Some(task.id) 归组);
/// ⑤ 结束发 `SubAgentComplete`。
/// 否则退化为黑盒收集,行为与改造前一致。
/// 返回 JSON `{success, plan, output}` 结构不变。
#[allow(clippy::too_many_arguments)]
async fn dispatch_dynamic_plan(
    service: &Arc<SubAgentDispatchService>,
    agent_id: &str,
    allowed: &[String],
    plan_agent: &Arc<EventAgent>,
    forward: ForwardEventsConfig,
    user_id: Option<String>,
    session_id: Option<String>,
    terminal_session_id: Option<String>,
    event_tx: Option<Sender<AgentEvent>>,
    parent_agent_name: Option<String>,
    args: &serde_json::Value,
) -> Result<ToolOutput, ToolExecutionError> {
    let goal = args
        .get("goal")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ToolExecutionError::invalid_args("缺少参数 goal".to_string()))?;

    let (user_id, session_id) = match (
        user_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        session_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
    ) {
        (Some(u), Some(s)) => (u, s),
        _ => {
            return Ok(ToolOutput::text(
                json!({
                    "success": false,
                    "reason": "context_unavailable",
                    "message": "当前会话上下文缺失,无法执行动态计划派发。"
                })
                .to_string(),
            ));
        }
    };

    let env = DispatchEnv {
        user_id,
        session_id,
        terminal_session_id,
        event_tx,
        parent_agent_name,
    };

    // 透出关闭 / 未注入事件流 → 全黑盒(旧行为)
    if !forward.enabled || env.event_tx.is_none() {
        return run_dynamic_plan(service, agent_id, allowed, plan_agent, &env, goal, None).await;
    }

    // ① 规划前发 SubAgentStart(agent_name = dynamicPlanDispatch,
    //    input = [{id: null, agent: "planner", task: goal}])
    let dispatch_id = Uuid::new_v4().to_string();
    let parent_agent_name = env
        .parent_agent_name
        .clone()
        .unwrap_or_else(|| agent_id.to_string());
    emit_dispatch_event(
        &env,
        AgentEventKind::SubAgentStart,
        DYNAMIC_PLAN_TOOL_NAME,
        &dispatch_id,
        Some(json!([{ "id": null, "agent": "planner", "task": goal }]).to_string()),
        None,
        None,
    )
    .await;

    run_dynamic_plan(
        service,
        agent_id,
        allowed,
        plan_agent,
        &env,
        goal,
        Some(DispatchEvents {
            event_tx: env.event_tx.clone(),
            parent_agent_name,
            dispatch_id,
            forward_stream_chunks: forward.stream_chunks,
        }),
    )
    .await
}

/// 动态计划执行主体:规划 → parse/validate → Orchestrator 执行
///
/// `events` 为 Some 且 `event_tx` 非空时透出(设计文档 5.4.2):规划 agent 的
/// run_stream 走 forward_stream_output(`task_id = Some("plan")`, 用户可见
/// "拆解计划"过程), 计划任务走 execute_with_events(`task_id = Some(task.id)`
/// 归组), 结束发 `SubAgentComplete`(Ok → output = 聚合报告, Err → error)。
/// `events` 为 None 时全黑盒, 行为与改造前一致。
/// 返回 JSON `{success, plan, output}` 结构不变。
async fn run_dynamic_plan(
    service: &Arc<SubAgentDispatchService>,
    agent_id: &str,
    allowed: &[String],
    plan_agent: &Arc<EventAgent>,
    env: &DispatchEnv,
    goal: &str,
    events: Option<DispatchEvents>,
) -> Result<ToolOutput, ToolExecutionError> {
    let forwarding = events.as_ref().filter(|e| e.event_tx.is_some());

    // 1. 规划 agent 生成计划文本(透出时 task_id = Some("plan"))
    let plan_text = match forwarding {
        Some(ev) => {
            match forward_stream_output(
                plan_agent.run_stream(
                    &env.user_id,
                    &env.session_id,
                    env.terminal_session_id.as_deref(),
                    goal.to_string(),
                ),
                ev.event_tx.clone(),
                &SubAgentMark {
                    dispatch_id: ev.dispatch_id.clone(),
                    parent_agent_name: ev.parent_agent_name.clone(),
                    task_id: Some("plan".to_string()),
                },
                ev.forward_stream_chunks,
            )
            .await
            {
                Ok(text) => text,
                Err(e) => {
                    tracing::warn!("[sub-agent] 规划 agent 执行失败: {}", e);
                    let message = format!("规划 agent 执行失败: {e}");
                    emit_dispatch_event(
                        env,
                        AgentEventKind::SubAgentComplete,
                        DYNAMIC_PLAN_TOOL_NAME,
                        &ev.dispatch_id,
                        None,
                        None,
                        Some(message.clone()),
                    )
                    .await;
                    return Ok(failure_output(message));
                }
            }
        }
        None => {
            match collect_stream_output(plan_agent.run_stream(
                &env.user_id,
                &env.session_id,
                env.terminal_session_id.as_deref(),
                goal.to_string(),
            ))
            .await
            {
                Ok(text) => text,
                Err(e) => {
                    tracing::warn!("[sub-agent] 规划 agent 执行失败: {}", e);
                    return Ok(failure_output(format!("规划 agent 执行失败: {e}")));
                }
            }
        }
    };

    // 2. 解析 + 校验(不变)
    let plan = match PlanParser::parse(&plan_text) {
        Ok(p) => p,
        Err(e) => return Ok(failure_output(e.to_string())),
    };
    if let Err(e) = PlanValidate::validate(&plan) {
        return Ok(failure_output(e.to_string()));
    }
    for t in &plan.tasks {
        if !allowed.iter().any(|a| a == &t.agent) {
            return Ok(failure_output(format!(
                "计划中任务 {} 的 agent '{}' 不在可用子代理名单内",
                t.id, t.agent
            )));
        }
    }

    // 3. 走与 Batch 相同的 Orchestrator 执行路径
    let orchestrator = DynamicAgentOrchestrator::new(Arc::clone(service), agent_id);
    let result = match forwarding {
        Some(ev) => {
            orchestrator
                .execute_with_events(
                    &env.user_id,
                    &env.session_id,
                    env.terminal_session_id.as_deref(),
                    plan.tasks,
                    Some(ev.clone()),
                )
                .await
        }
        None => {
            orchestrator
                .execute(
                    &env.user_id,
                    &env.session_id,
                    env.terminal_session_id.as_deref(),
                    plan.tasks,
                )
                .await
        }
    };

    // 4. 结束:Ok/Err 均发(Ok → output = 聚合报告, Err → error)
    if let Some(ev) = forwarding {
        match &result {
            Ok(report) => {
                emit_dispatch_event(
                    env,
                    AgentEventKind::SubAgentComplete,
                    DYNAMIC_PLAN_TOOL_NAME,
                    &ev.dispatch_id,
                    None,
                    Some(report.clone()),
                    None,
                )
                .await
            }
            Err(e) => {
                emit_dispatch_event(
                    env,
                    AgentEventKind::SubAgentComplete,
                    DYNAMIC_PLAN_TOOL_NAME,
                    &ev.dispatch_id,
                    None,
                    None,
                    Some(e.to_string()),
                )
                .await
            }
        }
    }

    match result {
        Ok(report) => Ok(ToolOutput::text(
            json!({
                "success": true,
                "plan": plan_text,
                "output": report
            })
            .to_string(),
        )),
        Err(e) => {
            tracing::warn!("[sub-agent] 动态计划执行失败: {}", e);
            Ok(failure_output(e.to_string()))
        }
    }
}

/// 统一结构化失败输出(对齐 ssh_tool/choose_tool 约定)
fn failure_output(message: impl Into<String>) -> ToolOutput {
    ToolOutput::text(
        json!({
            "success": false,
            "output": message.into()
        })
        .to_string(),
    )
}
