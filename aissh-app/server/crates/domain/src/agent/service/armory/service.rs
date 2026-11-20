// armory/service：ArmoryService 对外入口
// 对应 Java 端 ArmoryService.acceptArmoryAgents
//
// 关键设计：MCP 工具初始化是 async 的（需要网络连接 + 握手），
// 但责任链是同步的（fn apply）。所以 MCP 初始化提前在 Service 层
// 用 async 做完，把结果注入 ArmoryDynamicContext.mcp_tools，
// 责任链里的 ChatModelNode / AgentNode 直接读取。

use std::collections::HashMap;
use std::sync::Arc;

use rig::tool::DynamicTool;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_config::{AgentConfig, ToolMcp};
use crate::agent::service::armory::factory::{ArmoryDynamicContext, ArmoryFactory, McpToolBundle};
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;

/// Agent 装配服务
pub struct ArmoryService {
    factory: Arc<ArmoryFactory>,
}

impl ArmoryService {
    pub fn new(factory: Arc<ArmoryFactory>) -> Self {
        Self { factory }
    }

    /// 批量装配 agent（对应 Java acceptArmoryAgents）
    ///
    /// async 原因：MCP 工具初始化需要网络连接（Streamable HTTP / Legacy SSE / Stdio），
    /// 必须在 async 上下文里完成。责任链本身保持同步。
    pub async fn accept_armory_agents(&self, configs: Vec<AgentConfig>) -> anyhow::Result<()> {
        for cfg in configs {
            let agent_id = cfg.agent.agent_id.clone();
            tracing::info!("开始装配 agent: id={}, name={}", agent_id, cfg.agent.agent_name);

            // === Step 1: MCP 工具预装配 (async,仅 sse/stdio) ===
            // module 级共享层:所有 agent 默认可用
            let mcp_tools = self.init_mcp_tools(&cfg).await?;
            let local_tools = self.init_local_tools(&cfg);

            // === Step 1.5: agent 级增量装配 ===
            // agents[].tool-mcp-list 非空时,该 agent 工具集 = module 共享层 + agent 自有层
            // (未配置 agent 级列表的 agent 不进 map,直接用 module 级共享,行为不变)
            let agent_mcp_tools = self.init_agent_mcp_tools(&cfg, &mcp_tools).await?;
            let agent_local_tools = self.init_agent_local_tools(&cfg, &local_tools);

            // === Step 2: 创建命令 + 上下文（注入预构建好的 MCP + local 工具 + 子代理调度服务） ===
            let cmd = ArmoryCommandEntity::new(cfg);
            let ctx: ArmoryDynamicContext = self.factory
                .create_context(&cmd.config.module)
                .with_mcp_tools(mcp_tools)
                .with_local_tools(local_tools)
                .with_agent_mcp_tools(agent_mcp_tools)
                .with_agent_local_tools(agent_local_tools)
                .with_sub_agent_dispatch_service(self.factory.sub_agent_dispatch_service().clone());

            // === Step 3: 从 NodeRegistry 拿 RootNode，启动同步责任链 ===
            let root_node = self.factory.node_registry().get("rootNode")
                .expect("RootNode 未注册，需先调用 factory.init_nodes()");

            // RootNode 是 Arc<dyn StrategyRouter>，可以直接 router()
            let _vo: AiAgentRegisterVO = root_node.router(cmd, ctx);

            tracing::info!("agent 装配完成: id={}", agent_id);
        }
        Ok(())
    }

    /// 异步初始化 MCP 工具 — 根据 ChatModel.tool_mcp_list 逐个连接（module 级默认）
    ///
    /// 返回的 Vec<McpToolBundle> 包含：
    /// - Vec<rmcp::model::Tool> ：工具定义列表
    /// - ServerSink (Peer<RoleClient>) ：用于后续 call_tool 调用
    /// RunningService 被注册到 McpClientRegistry 防 drop，生命周期 = App 生命周期
    async fn init_mcp_tools(&self, cfg: &AgentConfig) -> anyhow::Result<Vec<McpToolBundle>> {
        let tool_mcp_list = &cfg.module.chat_model.tool_mcp_list;
        if tool_mcp_list.is_empty() {
            tracing::info!("ChatModel 未配置 tool-mcp-list，跳过 MCP 初始化");
            return Ok(Vec::new());
        }
        self.connect_mcp_list(tool_mcp_list).await
    }

    /// agent 级 MCP 增量装配 — 给 agents[].tool-mcp-list 非空的 agent 独立连接
    ///
    /// 增量语义:agent 的工具集 = module 级共享层(module_bundles 克隆)+ agent 自有层
    /// (connect_mcp_list 连接)。module 级为空时退化为该 agent 独占自有列表。
    /// 未配置 agent 级列表的 agent 不进 map(直接用 module 级共享,行为不变)。
    async fn init_agent_mcp_tools(
        &self,
        cfg: &AgentConfig,
        module_bundles: &[McpToolBundle],
    ) -> anyhow::Result<HashMap<String, Vec<McpToolBundle>>> {
        let mut map: HashMap<String, Vec<McpToolBundle>> = HashMap::new();
        for agent in &cfg.module.agents {
            if agent.tool_mcp_list.is_empty() {
                continue;
            }
            tracing::info!(
                "agent '{}' 配置了独立 tool-mcp-list({} 个 MCP 条目),按 agent 增量装配",
                agent.name,
                agent.tool_mcp_list.len()
            );
            let mut bundles = module_bundles.to_vec();
            bundles.extend(self.connect_mcp_list(&agent.tool_mcp_list).await?);
            map.insert(agent.name.clone(), bundles);
        }
        Ok(map)
    }

    /// 按 MCP 列表异步连接（sse/stdio），返回 bundles — module 级与 agent 级共用
    async fn connect_mcp_list(&self, tool_mcp_list: &[ToolMcp]) -> anyhow::Result<Vec<McpToolBundle>> {
        let mcp_factory = self.factory.mcp_factory();
        let mcp_registry = self.factory.mcp_registry();
        let mut all_bundles: Vec<McpToolBundle> = Vec::new();

        for tool_mcp in tool_mcp_list {
            // local 类型不走 rmcp,跳过(由 init_local_tools 单独收集为 DynamicTool)
            if tool_mcp.local.is_some() {
                tracing::debug!(
                    "local 类型 MCP 条目跳过 rmcp 通道: name={}",
                    tool_mcp.local.as_ref().unwrap().name
                );
                continue;
            }

            // 1. 选择传输实现（sse / stdio）
            let create_service = mcp_factory.select(tool_mcp)?;

            // 2. 调用 build_tool_callbacks — async 连接 + 握手 + list_tools
            match create_service.build_tool_callbacks(tool_mcp, mcp_registry).await {
                Ok((tools, peer)) => {
                    tracing::info!(
                        "MCP 工具装配成功: name={}, 发现 {} 个工具",
                        tool_mcp.sse.as_ref().map(|s| s.name.as_str())
                            .or_else(|| tool_mcp.stdio.as_ref().map(|s| s.name.as_str()))
                            .unwrap_or("unknown"),
                        tools.len()
                    );
                    all_bundles.push((tools, peer));
                }
                Err(e) => {
                    // 单个 MCP 服务器连接失败不影响其他，打 warn 跳过
                    tracing::warn!(
                        "MCP 工具装配失败 (将跳过): {}", e
                    );
                }
            }
        }

        if !all_bundles.is_empty() {
            tracing::info!(
                "MCP 工具汇总: 共装配 {} 个 MCP 服务器, {} 个 RunningService 已注册",
                all_bundles.len(),
                mcp_registry.len()
            );
        }

        Ok(all_bundles)
    }

    /// 收集 local 类型 MCP 工具为 DynamicTool（进程内,不走 rmcp 传输）
    ///
    /// 遍历 yml tool-mcp-list 中 local 条目,按 name 从 LocalToolRegistry
    /// clone 一份 DynamicTool。工具未注册时打 warn 跳过,不影响其余装配。
    fn init_local_tools(&self, cfg: &AgentConfig) -> Vec<DynamicTool> {
        let tool_mcp_list = &cfg.module.chat_model.tool_mcp_list;
        if tool_mcp_list.is_empty() {
            return Vec::new();
        }
        self.collect_local_tools(tool_mcp_list)
    }

    /// agent 级 local 工具增量装配 — 给 agents[].tool-mcp-list 非空的 agent 独立收集
    ///
    /// 增量语义:agent 的 local 工具 = module 级共享层(module_local 克隆)+ agent 自有层。
    /// 未配置 agent 级列表的 agent 不进 map(直接用 module 级共享,行为不变)。
    fn init_agent_local_tools(
        &self,
        cfg: &AgentConfig,
        module_local: &[DynamicTool],
    ) -> HashMap<String, Vec<DynamicTool>> {
        let mut map: HashMap<String, Vec<DynamicTool>> = HashMap::new();
        for agent in &cfg.module.agents {
            if agent.tool_mcp_list.is_empty() {
                continue;
            }
            let mut tools = module_local.to_vec();
            tools.extend(self.collect_local_tools(&agent.tool_mcp_list));
            map.insert(agent.name.clone(), tools);
        }
        map
    }

    /// 从 MCP 列表收集 local 类型 DynamicTool — module 级与 agent 级共用
    fn collect_local_tools(&self, tool_mcp_list: &[ToolMcp]) -> Vec<DynamicTool> {
        let registry = self.factory.local_tool_registry();
        let mut tools: Vec<DynamicTool> = Vec::new();

        for tool_mcp in tool_mcp_list {
            if let Some(local) = tool_mcp.local.as_ref() {
                match registry.build(&local.name) {
                    Some(tool) => {
                        tracing::info!("local 工具装配成功: name={}", local.name);
                        tools.push(tool);
                    }
                    None => {
                        tracing::warn!(
                            "local 工具 '{}' 未注册,请在 app 启动阶段调用 LocalToolRegistry.register()",
                            local.name
                        );
                    }
                }
            }
        }

        if !tools.is_empty() {
            tracing::info!("local 工具汇总: 共装配 {} 个本地工具", tools.len());
        }

        tools
    }

    pub fn factory(&self) -> &Arc<ArmoryFactory> {
        &self.factory
    }
}
