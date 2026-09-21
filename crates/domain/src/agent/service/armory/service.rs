// armory/service：ArmoryService 对外入口
// 对应 Java 端 ArmoryService.acceptArmoryAgents
//
// 关键设计：MCP 工具初始化是 async 的（需要网络连接 + 握手），
// 但责任链是同步的（fn apply）。所以 MCP 初始化提前在 Service 层
// 用 async 做完，把结果注入 ArmoryDynamicContext.mcp_tools，
// 责任链里的 ChatModelNode / AgentNode 直接读取。

use std::sync::Arc;

use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_config::AgentConfig;
use crate::agent::service::armory::factory::{ArmoryDynamicContext, ArmoryFactory};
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

            // === Step 1: MCP 工具预装配 (async) ===
            let mcp_tools = self.init_mcp_tools(&cfg).await?;

            // === Step 2: 创建命令 + 上下文（注入预构建好的 MCP 工具） ===
            let cmd = ArmoryCommandEntity::new(cfg);
            let ctx: ArmoryDynamicContext = self.factory
                .create_context(&cmd.config.module)
                .with_mcp_tools(mcp_tools);

            // === Step 3: 从 NodeRegistry 拿 RootNode，启动同步责任链 ===
            let root_node = self.factory.node_registry().get("rootNode")
                .expect("RootNode 未注册，需先调用 factory.init_nodes()");

            // RootNode 是 Arc<dyn StrategyRouter>，可以直接 router()
            let _vo: AiAgentRegisterVO = root_node.router(cmd, ctx);

            tracing::info!("agent 装配完成: id={}", agent_id);
        }
        Ok(())
    }

    /// 异步初始化 MCP 工具 — 根据 ChatModel.tool_mcp_list 逐个连接
    ///
    /// 返回的 Vec<McpToolBundle> 包含：
    /// - Vec<rmcp::model::Tool> ：工具定义列表
    /// - ServerSink (Peer<RoleClient>) ：用于后续 call_tool 调用
    /// RunningService 被注册到 McpClientRegistry 防 drop，生命周期 = App 生命周期
    async fn init_mcp_tools(&self, cfg: &AgentConfig) -> anyhow::Result<Vec<crate::agent::service::armory::factory::McpToolBundle>> {
        let tool_mcp_list = &cfg.module.chat_model.tool_mcp_list;
        if tool_mcp_list.is_empty() {
            tracing::info!("ChatModel 未配置 tool-mcp-list，跳过 MCP 初始化");
            return Ok(Vec::new());
        }

        let mcp_factory = self.factory.mcp_factory();
        let mcp_registry = self.factory.mcp_registry();
        let mut all_bundles: Vec<crate::agent::service::armory::factory::McpToolBundle> = Vec::new();

        for tool_mcp in tool_mcp_list {
            // 1. 选择传输实现（sse / stdio / local）
            let create_service = mcp_factory.select(tool_mcp)?;

            // 2. 调用 build_tool_callbacks — async 连接 + 握手 + list_tools
            match create_service.build_tool_callbacks(tool_mcp, mcp_registry).await {
                Ok((tools, peer)) => {
                    tracing::info!(
                        "MCP 工具装配成功: name={}, 发现 {} 个工具",
                        tool_mcp.sse.as_ref().map(|s| s.name.as_str())
                            .or_else(|| tool_mcp.stdio.as_ref().map(|s| s.name.as_str()))
                            .or_else(|| tool_mcp.local.as_ref().map(|l| l.name.as_str()))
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

    pub fn factory(&self) -> &Arc<ArmoryFactory> {
        &self.factory
    }
}
