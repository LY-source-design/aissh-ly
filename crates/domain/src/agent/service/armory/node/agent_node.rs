// AgentNode — 装配 rig Agent + EventAgent 装饰器（对应 Java LlmAgent）
// 对应 Java: pers.ly.domain.agent.service.armory.node.AgentNode
//
// Java 遍历 agents 配置 → LlmAgent.builder() → 放入 agent_group;
// Rust 遍历 agents 配置 → rig AgentBuilder → Agent → EventAgent(装饰器,产出 AgentEvent 流) → 放入 agent_group。
//
// EventAgent 是装饰器模式:包装 rig 原生 Agent,拦截 .runner().stream() 的每个 MultiTurnStreamItem,
// 转成 AgentEvent 流交给上层消费。事件下沉(序列号分配 + sink)由 runtime 层 SinkService 统一处理。
//
// sink 来源:module 级统一 sink(由 factory.create_context 从 module.sinks 构建,经
// AiAgentRegisterVO.event_sink/event_sequence 透传到 runtime 层),
// 本 yml 内所有 agent + workflow 共享同一份。AgentNode 不再 per-agent 构建 sink。
//
// MCP 工具来源:module 级 tool-mcp-list 由 ArmoryService 提前 async 初始化好,注入
// ArmoryDynamicContext.mcp_tools,每个 McpToolBundle 包含 (Vec<Tool>, ServerSink),
// rig builder 支持链式多次 .rmcp_tools() 调用。
// agent 级覆盖:agents[].tool-mcp-list 非空时,该 agent = module 级共享 + agent 自有
// (ArmoryService.init_agent_mcp_tools → ctx.agent_mcp_tools,见 resolve_agent_tools)。
//
// Skills 技能来源:module 级 tool-skills-list(yml 读取),
// 经 DefaultToolSkillsCreateService 同步加载(本地文件 IO,无需 async 预装配),
// 经 build_skill_tools 转为 rig DynamicTool,dynamic_tools 挂载。
// agent 级覆盖(父子隔离):agents[].tool-skills-list 非空时,该 agent 仅挂自有目录
// (不叠加 module 级全局技能),按文件夹区分父子 —— 各 agent 指向各自的技能目录。
// Skills 依旧绑定客户端:装配期一次性挂入 rig Agent 的 ToolServer,随 agent 注册表走,运行期不可变。
//
// 子代理调度(Sub-Agent Dispatch):Phase 1 构建全部 agent 并注册进
// SubAgentDispatchService 的 AgentCatalog;Phase 2 为 module.sub-agents 配置的
// 父 agent 重建并挂载 3 类调度工具(单派发/批量/动态计划,见 matter/sub_agent)。
// 多轮循环支持嵌套(子代理本身也是父 agent 时,先重建子父再重建父)。

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use rig::client::AgentClientExt;
use rig::providers::openai;
use rig::tool::DynamicTool;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_config::{Agent, SubAgentConfig};
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::agent::service::armory::event::EventAgent;
use crate::agent::service::armory::factory::{ArmoryDynamicContext, McpToolBundle};
use crate::agent::service::armory::matter::skills::{
    DefaultToolSkillsCreateService, ToolSkillsCreateService, build_skill_tools,
};
use crate::agent::service::armory::matter::sub_agent::plan::PlannerAgentBuilder;
use crate::agent::service::armory::matter::sub_agent::{
    BATCH_DISPATCH_TOOL_NAME, DYNAMIC_PLAN_TOOL_NAME, ForwardEventsConfig,
    SubAgentDispatchService, build_batch_sub_agent_dispatch_tool,
    build_dynamic_plan_dispatch_tool, build_sub_agent_dispatch_tool,
};
use crate::agent::service::armory::runner::{AgentEntry, AgentRunner};
use crate::framework::chain_of_responsibility::{
    MultiThreadStrategyRouter, NodeRegistry, StrategyHandler, StrategyMapper, StrategyRouter,
};
use crate::impl_strategy_handler_for_multi_thread_router;

pub struct AgentNode {
    registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
}

impl AgentNode {
    pub fn new(
        registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
        default: Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    ) -> Self {
        Self { registry, default }
    }
}

impl StrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentNode {
    fn default_handler(&self) -> Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        self.default.clone()
    }
}

impl StrategyMapper<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentNode {
    fn get(
        &self,
        _parameter: &ArmoryCommandEntity,
        _context: &ArmoryDynamicContext,
    ) -> Option<Arc<dyn StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>> {
        self.registry.get("agentWorkFlowNode").map(|r| r as Arc<dyn StrategyHandler<_, _, _>>)
    }
}

impl MultiThreadStrategyRouter<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO> for AgentNode {
    fn do_apply(
        &self,
        cmd: ArmoryCommandEntity,
        mut ctx: ArmoryDynamicContext,
    ) -> AiAgentRegisterVO {
        tracing::info!("Ai Agent 装配操作 - AgentNode");

        // clone Arc 避免与后续 &mut ctx(Phase 2 重建 agent)的借用冲突
        let openai_client = ctx
            .openai_client
            .as_ref()
            .expect("openai_client 未初始化")
            .clone();
        let agents_config = &cmd.config.module.agents;
        let model_name = &cmd.config.module.chat_model.model;

        // 从 ctx 取出 MCP 工具 bundle（ArmoryService 层已 async 初始化好）
        // mcp_bundles 为 module 级默认;agent_mcp_tools 为 agent 级覆盖(按名查表,回退 module 级)
        let mcp_bundles: Vec<McpToolBundle> = std::mem::take(&mut ctx.mcp_tools);
        let agent_mcp_tools: HashMap<String, Vec<McpToolBundle>> =
            std::mem::take(&mut ctx.agent_mcp_tools);
        let total_mcp_tools: usize = mcp_bundles.iter().map(|(tools, _)| tools.len()).sum();
        tracing::info!(
            "AgentNode: MCP 工具 {} 个服务器,共 {} 个工具; agent 级覆盖 {} 个",
            mcp_bundles.len(),
            total_mcp_tools,
            agent_mcp_tools.len()
        );

        // Skills 装配：yml tool-skills-list → 同步加载(本地文件 IO) → rig DynamicTool
        // module 级为全局共享默认;agent 级 tool-skills-list 非空时按 agent 隔离覆盖
        // (仅自有目录,不叠加,见 resolve_agent_tools)
        let skills_service = DefaultToolSkillsCreateService::new(ctx.skill_loader_config.clone());
        let skills = Arc::new(skills_service.build_skills(
            &cmd.config.module.chat_model.tool_skills_list,
        ));
        let skill_tools = build_skill_tools(Arc::clone(&skills));

        // local 工具:local 类型 MCP(进程内 DynamicTool),由 init_local_tools 收集注入
        // module 级为共享默认;agent_local_tools 为 agent 级覆盖(按名查表,回退 module 级)
        let local_tools = std::mem::take(&mut ctx.local_tools);
        let agent_local_tools: HashMap<String, Vec<DynamicTool>> =
            std::mem::take(&mut ctx.agent_local_tools);

        tracing::info!(
            "AgentNode: Skills 技能 {} 个,工具 {} 个; local 工具 {} 个",
            skills.len(),
            skill_tools.len(),
            local_tools.len()
        );

        // 子代理调度服务(装配期注册 catalog + Phase 2 挂载工具读取)
        let sub_service: Option<Arc<SubAgentDispatchService>> =
            ctx.sub_agent_dispatch_service.clone();
        let agent_id = cmd.config.agent.agent_id.clone();

        // ====================================================================
        // Phase 1: 构建每个 rig Agent + EventAgent 装饰器,注册 catalog
        // ====================================================================
        for agent_cfg in agents_config {
            tracing::info!("开始装配 Agent: {}", agent_cfg.name);

            // 按 agent 解析工具集:MCP/local 为增量叠加(module+自有);
            // skills 为覆盖隔离(非空则仅自有,否则共享 module 级)
            let (agent_mcp, agent_local, agent_skills) = resolve_agent_tools(
                agent_cfg,
                &mcp_bundles,
                &agent_mcp_tools,
                &local_tools,
                &agent_local_tools,
                &skill_tools,
                &skills_service,
            );

            let rig_agent = build_rig_agent(
                &openai_client,
                model_name,
                agent_cfg,
                agent_mcp,
                &agent_skills,
                agent_local,
                Vec::new(), // Phase 1 无调度工具
            );

            // 用 EventAgent 装饰 rig Agent — 拦截流式输出转为 AgentEvent 流
            let event_agent = EventAgent::new(
                Arc::new(rig_agent),
                agent_cfg.name.clone(),
            );

            // Arc<dyn AgentRunner> 即 EventAgent(已装饰),运行期产出 AgentEvent 流
            let runner: Arc<dyn AgentRunner> = Arc::new(event_agent);

            // 注册进 catalog(agent_id 外层 + agent_name 内层双重映射)
            if let Some(service) = &sub_service {
                service
                    .catalog()
                    .register(&agent_id, &agent_cfg.name, runner.clone());
            }

            ctx.agent_group.insert(
                agent_cfg.name.clone(),
                AgentEntry::Single(runner),
            );

            tracing::info!(
                "Agent 装配成功(EventAgent 装饰, MCP 工具数={}, Skills 数={}, local 工具数={}): {}",
                agent_mcp.iter().map(|(tools, _)| tools.len()).sum::<usize>(),
                agent_skills.len(),
                agent_local.len(),
                agent_cfg.name
            );
        }

        // ====================================================================
        // Phase 2: 为 module.sub-agents 配置的父 agent 挂载调度工具
        //   - 预检:parent 名必须存在于 agent_group,否则 warn 跳过;
        //   - 多轮循环重建(支持嵌套:子代理本身也是父 agent 时,
        //     该子父必须先重建完成;无法推进即 warn 跳过,防止环);
        //   - 重建后以同名替换 agent_group 条目 + 更新 catalog 条目,
        //     RunnerNode 无需改动(runner.agent-name 自然拿到带工具版本)。
        // ====================================================================
        let sub_agents_cfg = &cmd.config.module.sub_agents;
        if !sub_agents_cfg.is_empty() {
            let service = sub_service.as_ref().expect(
                "配置了 sub-agents 但 ctx.sub_agent_dispatch_service 未注入",
            );

            // agent 名 → description 映射(单派发工具默认描述 + 规划 agent 清单)
            let desc_map: std::collections::HashMap<&str, &str> = agents_config
                .iter()
                .map(|a| (a.name.as_str(), a.description.as_str()))
                .collect();

            // 配置了 sub-agents 的父 agent 名集合(用于识别嵌套子父)
            let parent_names: HashSet<&str> =
                sub_agents_cfg.iter().map(|c| c.agent.as_str()).collect();

            let mut pending: Vec<&SubAgentConfig> = Vec::new();
            let mut seen_parents: HashSet<&str> = HashSet::new();
            for cfg in sub_agents_cfg {
                if !seen_parents.insert(cfg.agent.as_str()) {
                    tracing::warn!(
                        "父 agent '{}' 重复配置 sub-agents,仅首条生效,跳过: {:?}",
                        cfg.agent,
                        cfg.sub_agents
                    );
                    continue;
                }
                pending.push(cfg);
            }

            let mut processed: HashSet<String> = HashSet::new();
            while !pending.is_empty() {
                let mut next_round: Vec<&SubAgentConfig> = Vec::new();
                let mut progress = false;

                for cfg in pending.drain(..) {
                    // 预检:父 agent 必须已装配
                    if !ctx.agent_group.contains_key(&cfg.agent) {
                        tracing::warn!(
                            "sub-agents 配置的父 agent '{}' 不存在于 agents 列表,跳过",
                            cfg.agent
                        );
                        progress = true; // 已裁决,算进展避免死循环
                        continue;
                    }

                    // 嵌套等待:子代理中本身也是父 agent 的,必须已重建完成
                    let sub_parents_ready = cfg
                        .sub_agents
                        .iter()
                        .filter(|s| parent_names.contains(s.as_str()))
                        .all(|s| processed.contains(s));
                    if !sub_parents_ready {
                        next_round.push(cfg);
                        continue;
                    }

                    // 父 agent 配置(预检已确认存在于 agent_group,必然在 agents 配置中)
                    let parent_cfg = agents_config
                        .iter()
                        .find(|a| a.name == cfg.agent)
                        .expect("预检已确认父 agent 存在于 agent_group,必然在 agents 配置中");

                    // 父 agent 的工具集同样按 agent 级覆盖解析(与 Phase 1 语义一致)
                    let (parent_mcp, parent_local, parent_skills) = resolve_agent_tools(
                        parent_cfg,
                        &mcp_bundles,
                        &agent_mcp_tools,
                        &local_tools,
                        &agent_local_tools,
                        &skill_tools,
                        &skills_service,
                    );

                    mount_dispatch_tools(
                        cfg,
                        parent_cfg,
                        service,
                        &agent_id,
                        &openai_client,
                        model_name,
                        parent_mcp,
                        &parent_skills,
                        parent_local,
                        &desc_map,
                        &mut ctx,
                    );
                    processed.insert(cfg.agent.clone());
                    progress = true;
                }

                if !progress {
                    // 剩余配置互相等待且无法推进 → warn 跳过(环保护)
                    for cfg in next_round {
                        tracing::warn!(
                            "父 agent '{}' 的 sub-agents 配置无法推进(疑似环或缺失嵌套父),跳过",
                            cfg.agent
                        );
                    }
                    break;
                }
                pending = next_round;
            }
        }

        self.router(cmd, ctx)
    }
}

/// 按 agent 解析工具集(Phase 1 / Phase 2 共用)
///
/// - MCP:增量语义 — agent 级 tool-mcp-list 装配结果按 agent 名查 agent_mcp_tools,
///   命中 = module 级共享 + agent 自有;未命中 = module 级共享;
/// - local:同理查 agent_local_tools;
/// - skills:覆盖语义(父子隔离) — agent 级 tool-skills-list 非空时仅挂载本列表目录
///   (不叠加 module 级);为空时共享 module 级。
///   目录约定: agent/skills/{app-name}/common 为全局(module 级指向此处),
///   {app-name}/{agent-name} 为该 agent 隔离技能;agent 需保留全局技能时在自身列表里显式列出 common。
fn resolve_agent_tools<'a>(
    agent_cfg: &Agent,
    mcp_bundles: &'a [McpToolBundle],
    agent_mcp_tools: &'a HashMap<String, Vec<McpToolBundle>>,
    local_tools: &'a [DynamicTool],
    agent_local_tools: &'a HashMap<String, Vec<DynamicTool>>,
    skill_tools: &'a [DynamicTool],
    skills_service: &DefaultToolSkillsCreateService,
) -> (&'a [McpToolBundle], &'a [DynamicTool], Cow<'a, [DynamicTool]>) {
    let agent_mcp = agent_mcp_tools
        .get(&agent_cfg.name)
        .map(|v| v.as_slice())
        .unwrap_or(mcp_bundles);
    let agent_local = agent_local_tools
        .get(&agent_cfg.name)
        .map(|v| v.as_slice())
        .unwrap_or(local_tools);
    let agent_skills: Cow<'a, [DynamicTool]> = if agent_cfg.tool_skills_list.is_empty() {
        Cow::Borrowed(skill_tools)
    } else {
        // 覆盖语义(父子隔离):非空 → 仅挂本列表内目录,不叠加 module 级全局技能;
        // 目录约定: agent/skills/{app-name}/common 为全局,{app-name}/{agent-name} 为该 agent 隔离。
        // 需要全局技能仍可见时,agent 级列表里显式同时列出 common 与自身目录。
        tracing::info!(
            "agent '{}' 配置了独立 tool-skills-list,Skills 按 agent 隔离(仅自有,不叠加 module 级)",
            agent_cfg.name
        );
        Cow::Owned(build_skill_tools(Arc::new(
            skills_service.build_skills(&agent_cfg.tool_skills_list),
        )))
    };
    (agent_mcp, agent_local, agent_skills)
}

/// 按工具来源构建 rig Agent(三条路径,由 do_apply 原内联逻辑抽取)
///
/// extra_dynamic_tools 为空时行为与抽取前完全一致;非空时与 skills/local
/// 合并后统一走 dynamic_tools 通道(路径 A/B 均适用)。
fn build_rig_agent(
    openai_client: &openai::CompletionsClient,
    model_name: &str,
    agent_cfg: &Agent,
    mcp_bundles: &[McpToolBundle],
    skill_tools: &[DynamicTool],
    local_tools: &[DynamicTool],
    extra_dynamic_tools: Vec<DynamicTool>,
) -> rig::agent::Agent {
    let base_builder = openai_client
        .agent(model_name)
        .preamble(&agent_cfg.instruction)
        .default_max_turns(150);

    // 单次 MCP 工具调用超时:30 分钟(下载/大文件处理等耗时场景)
    let mcp_timeout = Duration::from_secs(1800);

    let total_mcp_tools: usize = mcp_bundles.iter().map(|(tools, _)| tools.len()).sum();

    // 合并 skills + local + 调度工具(均为 DynamicTool,走同一通道)
    let mut dynamic = skill_tools.to_vec();
    dynamic.extend(local_tools.iter().cloned());
    dynamic.extend(extra_dynamic_tools);

    if total_mcp_tools > 0 {
        // 路径 A: 有 MCP 工具 → 首个 .rmcp_tools_with_timeout() 完成 NoToolConfig→WithBuilderTools 转换
        let mut builder = base_builder
            .rmcp_tools_with_timeout(mcp_bundles[0].0.clone(), mcp_bundles[0].1.clone(), mcp_timeout);
        for (tools, peer) in mcp_bundles.iter().skip(1) {
            if !tools.is_empty() {
                builder = builder.rmcp_tools_with_timeout(tools.clone(), peer.clone(), mcp_timeout);
            }
        }
        if !dynamic.is_empty() {
            builder = builder.dynamic_tools(dynamic);
        }
        builder.build()
    } else if !dynamic.is_empty() {
        // 路径 B: 无 MCP,有 skills/local/调度工具 → NoToolConfig 直接 .dynamic_tools()
        base_builder.dynamic_tools(dynamic).build()
    } else {
        // 路径 C: 无任何工具 → 裸 build()
        base_builder.build()
    }
}

/// Phase 2 单体处理:为一个父 agent 构建调度工具并重建该 agent
///
/// 工具构成(见 matter/sub_agent/tools.rs):
/// - 单派发工具 × N(名 = 子 agent 名,description = cfg.description 或子 agent 的 description);
/// - 批量派发工具 batchDispatchSubAgents;
/// - 动态计划派发工具 dynamicPlanDispatch(PlanAgent 经 PlannerAgentBuilder 构建并装饰)。
#[allow(clippy::too_many_arguments)]
fn mount_dispatch_tools(
    cfg: &SubAgentConfig,
    parent_cfg: &Agent,
    service: &Arc<SubAgentDispatchService>,
    agent_id: &str,
    openai_client: &openai::CompletionsClient,
    model_name: &str,
    mcp_bundles: &[McpToolBundle],
    skill_tools: &[DynamicTool],
    local_tools: &[DynamicTool],
    desc_map: &std::collections::HashMap<&str, &str>,
    ctx: &mut ArmoryDynamicContext,
) {
    // 从 catalog 解析每个子代理 runner(缺失已在 resolve 内 warn 跳过)
    let resolved = service.resolve(agent_id, &cfg.sub_agents);
    if resolved.is_empty() {
        tracing::warn!(
            "父 agent '{}' 的全部子代理均未解析成功,不挂载调度工具",
            cfg.agent
        );
        return;
    }

    let mut extra_tools: Vec<DynamicTool> = Vec::new();

    // 事件透出配置(yml sub-agents 条目: forward-events / forward-stream-chunks)
    let forward = ForwardEventsConfig {
        enabled: cfg.forward_events,
        stream_chunks: cfg.forward_stream_chunks,
    };

    // 1. 单派发工具 × N(名 = 子 agent 名)
    for (name, runner) in &resolved {
        let desc = cfg
            .description
            .clone()
            .unwrap_or_else(|| {
                desc_map
                    .get(name.as_str())
                    .copied()
                    .unwrap_or("")
                    .to_string()
            });
        extra_tools.push(build_sub_agent_dispatch_tool(
            name.clone(),
            desc,
            runner.clone(),
            forward,
        ));
    }

    // 该父 agent 的子代理名单(批量/动态计划工具的越界拦截)
    let allowed: Vec<String> = resolved.iter().map(|(n, _)| n.clone()).collect();

    // 2. 批量派发工具
    extra_tools.push(build_batch_sub_agent_dispatch_tool(
        Arc::clone(service),
        agent_id,
        allowed.clone(),
        forward,
    ));

    // 3. 动态计划派发工具(PlanAgent: 无工具,instruction 内含可用 agent 清单 + JSON schema)
    let available: Vec<(String, String)> = resolved
        .iter()
        .map(|(n, _)| {
            (
                n.clone(),
                desc_map.get(n.as_str()).copied().unwrap_or("").to_string(),
            )
        })
        .collect();
    let preamble = PlannerAgentBuilder::build_preamble(&available);
    let plan_rig = PlannerAgentBuilder::new(
        Arc::new(openai_client.clone()),
        model_name,
        preamble,
    )
    .build();
    let plan_agent = Arc::new(EventAgent::new(
        Arc::new(plan_rig),
        format!("{}-planner", cfg.agent),
    ));
    extra_tools.push(build_dynamic_plan_dispatch_tool(
        Arc::clone(service),
        agent_id,
        allowed,
        plan_agent,
        forward,
    ));

    // 4. 重建父 agent(带调度工具)并替换 agent_group + catalog 条目
    let rig_agent = build_rig_agent(
        openai_client,
        model_name,
        parent_cfg,
        mcp_bundles,
        skill_tools,
        local_tools,
        extra_tools,
    );
    let event_agent = EventAgent::new(
        Arc::new(rig_agent),
        cfg.agent.clone(),
    );
    let runner: Arc<dyn AgentRunner> = Arc::new(event_agent);

    ctx.agent_group
        .insert(cfg.agent.clone(), AgentEntry::Single(runner.clone()));
    service.catalog().register(agent_id, &cfg.agent, runner);

    tracing::info!(
        "父 agent '{}' 已挂载调度工具: 单派发 {:?} + {} + {}",
        cfg.agent,
        resolved.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        BATCH_DISPATCH_TOOL_NAME,
        DYNAMIC_PLAN_TOOL_NAME,
    );
}

impl_strategy_handler_for_multi_thread_router!(AgentNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::agent::model::valobj::agent_config::ToolSkills;
    use crate::agent::service::armory::matter::skills::SkillLoaderConfig;

    fn agent_cfg(name: &str, tool_skills_list: Vec<ToolSkills>) -> Agent {
        Agent {
            name: name.to_string(),
            instruction: "test".to_string(),
            description: "test".to_string(),
            output_key: None,
            tool_mcp_list: Vec::new(),
            tool_skills_list,
        }
    }

    fn skills_config(r#type: &str, path: &str) -> ToolSkills {
        ToolSkills {
            r#type: r#type.to_string(),
            path: path.to_string(),
        }
    }

    /// 在临时目录下构造一个含 SKILL.md 的技能目录
    fn make_skill_dir(root: &Path, dir_name: &str, name: &str) {
        let skill_dir = root.join(dir_name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} 技能描述\n---\n\n# 正文\n"),
        )
        .unwrap();
    }

    fn tempdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("aissh_agent_node_tests")
            .join(name);
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// module 级全局技能 + agent 级空列表 → 共享 module 级(全局默认,兼容旧配置)
    #[test]
    fn agent_empty_skills_list_shares_module_level() {
        let module_root = tempdir("module_shared");
        make_skill_dir(&module_root, "global-skill", "global-skill");
        let service =
            DefaultToolSkillsCreateService::new(SkillLoaderConfig::new(module_root.clone()));
        let module_skills = build_skill_tools(Arc::new(service.build_skills(&[skills_config(
            "directory",
            module_root.to_str().unwrap(),
        )])));

        let cfg = agent_cfg("shared-agent", Vec::new());
        let empty_mcp: HashMap<String, Vec<McpToolBundle>> = HashMap::new();
        let empty_local: HashMap<String, Vec<DynamicTool>> = HashMap::new();
        let (_, _, agent_skills) = resolve_agent_tools(
            &cfg,
            &[],
            &empty_mcp,
            &[],
            &empty_local,
            &module_skills,
            &service,
        );

        assert!(
            matches!(&agent_skills, Cow::Borrowed(_)),
            "空列表应共享 module 级 skill_tools"
        );
        assert_eq!(agent_skills.len(), 1);
        assert!(agent_skills[0]
            .definition()
            .description
            .contains("global-skill"));

        std::fs::remove_dir_all(&module_root).ok();
    }

    /// 父子隔离:module 级有全局技能 + agent 级配自有目录 → 仅挂自有,不叠加 module 级
    #[test]
    fn agent_own_skills_list_isolates_from_module_level() {
        let module_root = tempdir("module_isolated");
        make_skill_dir(&module_root, "global-skill", "global-skill");
        let agent_root = tempdir("agent_isolated");
        make_skill_dir(&agent_root, "child-only-skill", "child-only-skill");

        let service =
            DefaultToolSkillsCreateService::new(SkillLoaderConfig::new(module_root.clone()));
        let module_skills = build_skill_tools(Arc::new(service.build_skills(&[skills_config(
            "directory",
            module_root.to_str().unwrap(),
        )])));

        let cfg = agent_cfg(
            "child-agent",
            vec![skills_config("directory", agent_root.to_str().unwrap())],
        );
        let empty_mcp: HashMap<String, Vec<McpToolBundle>> = HashMap::new();
        let empty_local: HashMap<String, Vec<DynamicTool>> = HashMap::new();
        let (_, _, agent_skills) = resolve_agent_tools(
            &cfg,
            &[],
            &empty_mcp,
            &[],
            &empty_local,
            &module_skills,
            &service,
        );

        assert_eq!(
            agent_skills.len(),
            1,
            "覆盖语义应只挂 1 个 Skill 工具(不叠加 module 级)"
        );
        let def = agent_skills[0].definition();
        assert!(
            def.description.contains("child-only-skill"),
            "应仅包含 agent 自有技能: {}",
            def.description
        );
        assert!(
            !def.description.contains("global-skill"),
            "隔离后不应再包含 module 级全局技能: {}",
            def.description
        );

        std::fs::remove_dir_all(&module_root).ok();
        std::fs::remove_dir_all(&agent_root).ok();
    }
}
