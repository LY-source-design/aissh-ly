// AgentNode — 装配 rig Agent + EventAgent 装饰器（对应 Java LlmAgent）
// 对应 Java: pers.ly.domain.agent.service.armory.node.AgentNode
//
// Java 遍历 agents 配置 → LlmAgent.builder() → 放入 agent_group;
// Rust 遍历 agents 配置 → rig AgentBuilder → Agent → EventAgent(装饰器,发 Sink 事件) → 放入 agent_group。
//
// EventAgent 是装饰器模式:包装 rig 原生 Agent,拦截 .runner().stream() 的每个 MultiTurnStreamItem,
// 转成 AgentEvent 发给 sink。WorkflowRunner 零改动 — 事件在 EventAgent 层自动发出。
//
// sink 来源:module 级统一 sink(由 factory.create_context 从 module.sinks 构建),
// 本 yml 内所有 agent + workflow 共享同一份。AgentNode 不再 per-agent 构建 sink。
//
// MCP 工具来源:ArmoryService 层提前 async 初始化好,注入 ArmoryDynamicContext.mcp_tools,
// 每个 McpToolBundle 包含 (Vec<Tool>, ServerSink),rig builder 支持链式多次 .rmcp_tools() 调用。
//
// Skills 技能来源:cmd.config.module.chat_model.tool-skills-list(yml 读取),
// 经 DefaultToolSkillsCreateService 同步加载(本地文件 IO,无需 async 预装配),
// 经 build_skill_tools 转为 rig DynamicTool,dynamic_tools 挂载。
// Skills 依旧绑定客户端:装配期一次性挂入 rig Agent 的 ToolServer,随 agent 注册表走,运行期不可变。

use std::sync::Arc;
use std::time::Duration;

use rig::client::AgentClientExt;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::agent::service::armory::event::EventAgent;
use crate::agent::service::armory::factory::ArmoryDynamicContext;
use crate::agent::service::armory::matter::skills::{
    DefaultToolSkillsCreateService, ToolSkillsCreateService, build_skill_tools,
};
use crate::agent::service::armory::runner::AgentEntry;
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

        let openai_client = ctx.openai_client.as_ref().expect("openai_client 未初始化");
        let agents_config = &cmd.config.module.agents;
        let model_name = &cmd.config.module.chat_model.model;

        // 从 ctx 取出 MCP 工具 bundle（ArmoryService 层已 async 初始化好）
        let mcp_bundles: Vec<_> = std::mem::take(&mut ctx.mcp_tools);
        let total_mcp_tools: usize = mcp_bundles.iter().map(|(tools, _)| tools.len()).sum();
        tracing::info!(
            "AgentNode: MCP 工具 {} 个服务器,共 {} 个工具",
            mcp_bundles.len(),
            total_mcp_tools
        );

        // Skills 装配：yml tool-skills-list → 同步加载(本地文件 IO) → rig DynamicTool
        // 本 yml 内所有 agent 共享同一份(DynamicTool: Clone)
        let skills_service = DefaultToolSkillsCreateService::new(ctx.skill_loader_config.clone());
        let skills = Arc::new(skills_service.build_skills(
            &cmd.config.module.chat_model.tool_skills_list,
        ));
        let skill_tools = build_skill_tools(Arc::clone(&skills));

        // local 工具:local 类型 MCP(进程内 DynamicTool),由 init_local_tools 收集注入
        // 与 skills 合并后统一走 .dynamic_tools() 通道
        let local_tools = std::mem::take(&mut ctx.local_tools);

        tracing::info!(
            "AgentNode: Skills 技能 {} 个,工具 {} 个; local 工具 {} 个",
            skills.len(),
            skill_tools.len(),
            local_tools.len()
        );

        // 构建每个 rig Agent + EventAgent 装饰器
        for agent_cfg in agents_config {
            tracing::info!("开始装配 Agent: {}", agent_cfg.name);

            // 构建 rig AgentBuilder
            let base_builder = openai_client
                .agent(model_name)
                .preamble(&agent_cfg.instruction)
                .default_max_turns(150);

            // 单次 MCP 工具调用超时:30 分钟(下载/大文件处理等耗时场景)
            let mcp_timeout = Duration::from_secs(1800);

            // 按工具来源分三条路径(rig typestate 类型不同,需要首个工具调用完成状态转换)
            let rig_agent = if total_mcp_tools > 0 {
                // 路径 A: 有 MCP 工具 → 首个 .rmcp_tools_with_timeout() 完成 NoToolConfig→WithBuilderTools 转换
                let mut builder = base_builder
                    .rmcp_tools_with_timeout(mcp_bundles[0].0.clone(), mcp_bundles[0].1.clone(), mcp_timeout);
                for (tools, peer) in mcp_bundles.iter().skip(1) {
                    if !tools.is_empty() {
                        builder = builder.rmcp_tools_with_timeout(tools.clone(), peer.clone(), mcp_timeout);
                    }
                }
                // 合并 skills + local 工具(均为 DynamicTool,走同一通道)
                let mut dynamic = skill_tools.clone();
                dynamic.extend(local_tools.clone());
                if !dynamic.is_empty() {
                    builder = builder.dynamic_tools(dynamic);
                }
                builder.build()
            } else if !skill_tools.is_empty() || !local_tools.is_empty() {
                // 路径 B: 无 MCP,有 skills/local → NoToolConfig 直接 .dynamic_tools()
                let mut dynamic = skill_tools.clone();
                dynamic.extend(local_tools.clone());
                base_builder.dynamic_tools(dynamic).build()
            } else {
                // 路径 C: 无任何工具 → 裸 build()
                base_builder.build()
            };

            // 用 EventAgent 装饰 rig Agent — 自动拦截流式输出、发 Sink 事件
            let event_agent = EventAgent::new(
                Arc::new(rig_agent),
                agent_cfg.name.clone(),
                ctx.event_sink.clone(),
                ctx.event_sequence.clone(),
            );

            ctx.agent_group.insert(
                agent_cfg.name.clone(),
                AgentEntry::Single(Arc::new(event_agent)),
            );

            tracing::info!(
                "Agent 装配成功(EventAgent 装饰, MCP 工具数={}, Skills 数={}, local 工具数={}): {}",
                total_mcp_tools,
                skills.len(),
                local_tools.len(),
                agent_cfg.name
            );
        }

        self.router(cmd, ctx)
    }
}

impl_strategy_handler_for_multi_thread_router!(AgentNode, ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO);
