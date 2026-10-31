// armory/factory：ArmoryDynamicContext + ArmoryFactory
// 对应 Java 端 DefaultArmoryFactory.DynamicContext + DefaultArmoryFactory

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rig::providers::openai;
use rig::tool::DynamicTool;

use super::event::{AgentEventSink, CompositeSink, EventSequence, NoopSink, build_from_configs};
use super::runner::AgentEntry;
use super::matter::mcp::{McpClientFactory, McpClientRegistry, LocalToolRegistry};
use super::matter::skills::SkillLoaderConfig;
use super::matter::sub_agent::SubAgentDispatchService;
use crate::agent::service::armory::runner::AgentRegistry;
use crate::agent::model::entity::armory_command::ArmoryCommandEntity;
use crate::agent::model::valobj::agent_config::{AgentWorkflow, Module};
use crate::agent::model::valobj::agent_register::AiAgentRegisterVO;
use crate::framework::chain_of_responsibility::NodeRegistry;

// ============================================================================
// MCP 工具装配结果类型 — 放入 ArmoryDynamicContext.mcp_tools
// ============================================================================

/// 单个 MCP 服务器装配结果：工具列表 + ServerSink(Peer<RoleClient>)
/// ServerSink 用于后续 call_tool 调用，McpClientRegistry 持有 RunningService 防 drop
pub type McpToolBundle = (Vec<rmcp::model::Tool>, rmcp::service::ServerSink);

// ============================================================================
// Agent 装配动态上下文
// ============================================================================

/// 装配动态上下文（责任链数据传输载体）
/// 对应 Java DefaultArmoryFactory.DynamicContext
pub struct ArmoryDynamicContext {
    /// AI API 客户端（对应 Java openAiApi）
    pub openai_client: Option<Arc<openai::CompletionsClient>>,
    /// 已装配的 agent 组（对应 Java agentGroup: Map<String, BaseAgent>）
    pub agent_group: HashMap<String, AgentEntry>,
    /// 当前 workflow 索引（对应 Java currentStepIndex）
    pub current_step_index: AtomicUsize,
    /// 当前 workflow 配置（对应 Java currentAgentWorkflow）
    pub current_agent_workflow: Option<AgentWorkflow>,
    /// 兜底 KV（对应 Java dataObjects）
    pub data_objects: HashMap<String, Arc<dyn Any + Send + Sync>>,
    /// 事件通道 sink(装饰器织入用)
    pub event_sink: Arc<dyn AgentEventSink>,
    /// 全局事件序列号生成器
    pub event_sequence: Arc<EventSequence>,
    /// MCP 工具装配结果 — 由 ArmoryService 在责任链启动前 async 构建好注入
    /// ChatModelNode 和 AgentNode 在同步责任链里直接读取使用
    /// module 级默认:agents[].tool-mcp-list 为空的 agent 共享这份
    pub mcp_tools: Vec<McpToolBundle>,
    /// agent 级 MCP 覆盖（agent 名 → bundles）— 由 ArmoryService.init_agent_mcp_tools() 注入
    /// AgentNode 按 agent 名查表,查不到时回退到 module 级 mcp_tools
    pub agent_mcp_tools: HashMap<String, Vec<McpToolBundle>>,
    /// 本地 MCP 工具(DynamicTool) — local 类型不走 rmcp,与 Skills 同走 dynamic_tools 通道
    /// 由 ArmoryService.init_local_tools() 从 LocalToolRegistry 收集后注入
    /// module 级默认:agents[].tool-mcp-list 为空的 agent 共享这份
    pub local_tools: Vec<DynamicTool>,
    /// agent 级 local 工具覆盖（agent 名 → DynamicTool 列表）— 由 ArmoryService.init_agent_local_tools() 注入
    /// AgentNode 按 agent 名查表,查不到时回退到 module 级 local_tools
    pub agent_local_tools: HashMap<String, Vec<DynamicTool>>,
    /// Skills 加载路径配置（resource 类型根目录）— factory 注入,AgentNode 读取
    pub skill_loader_config: SkillLoaderConfig,
    /// 子代理调度服务 — 由 ArmoryService 在 create_context 后注入(与 mcp_tools/local_tools 一致)
    /// AgentNode Phase 1 注册 catalog,Phase 2 为父 agent 挂载调度工具时读取
    pub sub_agent_dispatch_service: Option<Arc<SubAgentDispatchService>>,
}

impl ArmoryDynamicContext {
    pub fn new() -> Self {
        Self {
            openai_client: None,
            agent_group: HashMap::new(),
            current_step_index: AtomicUsize::new(0),
            current_agent_workflow: None,
            data_objects: HashMap::new(),
            event_sink: Arc::new(NoopSink),
            event_sequence: Arc::new(EventSequence::default()),
            mcp_tools: Vec::new(),
            agent_mcp_tools: HashMap::new(),
            local_tools: Vec::new(),
            agent_local_tools: HashMap::new(),
            skill_loader_config: SkillLoaderConfig::default(),
            sub_agent_dispatch_service: None,
        }
    }

    /// 注入事件通道(装配前调用,覆盖默认 NoopSink)
    pub fn with_event_sink(mut self, sink: Arc<dyn AgentEventSink>, seq: Arc<EventSequence>) -> Self {
        self.event_sink = sink;
        self.event_sequence = seq;
        self
    }

    /// 注入预构建好的 MCP 工具 bundle
    pub fn with_mcp_tools(mut self, mcp_tools: Vec<McpToolBundle>) -> Self {
        self.mcp_tools = mcp_tools;
        self
    }

    /// 注入 agent 级 MCP 工具 bundle 覆盖（agent 名 → bundles）
    pub fn with_agent_mcp_tools(mut self, agent_mcp_tools: HashMap<String, Vec<McpToolBundle>>) -> Self {
        self.agent_mcp_tools = agent_mcp_tools;
        self
    }

    /// 注入本地 MCP 工具(local 类型 DynamicTool,不走 rmcp)
    pub fn with_local_tools(mut self, local_tools: Vec<DynamicTool>) -> Self {
        self.local_tools = local_tools;
        self
    }

    /// 注入 agent 级 local 工具覆盖（agent 名 → DynamicTool 列表）
    pub fn with_agent_local_tools(mut self, agent_local_tools: HashMap<String, Vec<DynamicTool>>) -> Self {
        self.agent_local_tools = agent_local_tools;
        self
    }

    /// 注入 Skills 加载路径配置（resource 类型根目录）
    pub fn with_skill_loader_config(mut self, config: SkillLoaderConfig) -> Self {
        self.skill_loader_config = config;
        self
    }

    /// 注入子代理调度服务(由 ArmoryService 在 create_context 后调用)
    pub fn with_sub_agent_dispatch_service(
        mut self,
        service: Arc<SubAgentDispatchService>,
    ) -> Self {
        self.sub_agent_dispatch_service = Some(service);
        self
    }

    pub fn set_value<T: Any + Send + Sync + 'static>(&mut self, key: &str, v: T) {
        self.data_objects.insert(key.to_string(), Arc::new(v));
    }

    pub fn get_value<T: Any + Send + Sync + 'static>(&self, key: &str) -> Option<&T> {
        self.data_objects.get(key).and_then(|arc| arc.downcast_ref::<T>())
    }

    pub fn query_agent_list(&self, names: &[String]) -> Vec<AgentEntry> {
        names
            .iter()
            .filter_map(|n| self.agent_group.get(n).cloned())
            .collect()
    }

    pub fn add_current_step_index(&self) {
        self.current_step_index.fetch_add(1, Ordering::SeqCst);
    }

    pub fn get_current_step_index(&self) -> usize {
        self.current_step_index.load(Ordering::SeqCst)
    }
}

impl Default for ArmoryDynamicContext {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// ArmoryFactory — 装配工厂
// ============================================================================

/// 装配工厂（对应 Java DefaultArmoryFactory）
///
/// 持有：
/// - NodeRegistry：责任链节点注册表（避免循环引用）
/// - AgentRegistry：装配完成的 Agent 注册表
/// - event_sink / event_sequence：事件通道（可选，未设置则用 NoopSink）
/// - McpClientFactory：MCP 客户端工厂（支持 sse/stdio/local 三种传输）
/// - McpClientRegistry：持有所有 MCP RunningService 防 drop
/// - skill_loader_config：Skills 加载路径配置（resource 类型根目录，app 层注入）
/// - sub_agent_dispatch_service：子代理调度服务（app 级单例，跨 yml 共享 catalog）
pub struct ArmoryFactory {
    node_registry: Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>>,
    agent_registry: Arc<AgentRegistry>,
    event_sink: Arc<dyn AgentEventSink>,
    event_sequence: Arc<EventSequence>,
    /// 本地工具注册表 — local 类型 MCP 工具(进程内 DynamicTool)
    /// app 层在装配 agent 前调用 register() 注册,ArmoryService.init_local_tools() 收集
    local_registry: Arc<LocalToolRegistry>,
    /// MCP 客户端工厂 — 根据配置选择 sse/stdio/local 传输
    mcp_factory: Arc<McpClientFactory>,
    /// MCP 客户端注册表 — 持有所有 RunningService 防 drop
    /// 生命周期 = ArmoryFactory 生命周期 = App 生命周期
    mcp_registry: Arc<McpClientRegistry>,
    /// Skills 加载路径配置 — resource 类型根目录(Java classpath 的 Rust 替代)
    skill_loader_config: SkillLoaderConfig,
    /// 子代理调度服务 — app 级单例,跨 yml 共享 catalog,
    /// 生命周期 = ArmoryFactory 生命周期 = App 生命周期
    sub_agent_dispatch_service: Arc<SubAgentDispatchService>,
}

impl ArmoryFactory {
    pub fn new() -> Self {
        let local_registry = Arc::new(LocalToolRegistry::new());
        let mcp_factory = Arc::new(McpClientFactory::new(local_registry.clone()));
        let mcp_registry = Arc::new(McpClientRegistry::new());
        Self {
            node_registry: Arc::new(NodeRegistry::new()),
            agent_registry: Arc::new(AgentRegistry::new()),
            event_sink: Arc::new(NoopSink),
            event_sequence: Arc::new(EventSequence::default()),
            local_registry,
            mcp_factory,
            mcp_registry,
            skill_loader_config: SkillLoaderConfig::default(),
            sub_agent_dispatch_service: Arc::new(SubAgentDispatchService::new()),
        }
    }

    /// 注入事件通道(在 init_nodes 之后、accept_armory_agents 之前调用)
    pub fn with_event_sink(mut self, sink: Arc<dyn AgentEventSink>) -> Self {
        self.event_sink = sink;
        // 每次注入新 sink 时重置序列号,避免跨装配会话序号混淆
        self.event_sequence = Arc::new(EventSequence::default());
        self
    }

    /// 注入 Skills 加载路径配置(resource 类型根目录)
    /// 应在 init_nodes / accept_armory_agents 之前调用
    pub fn with_skill_loader_config(mut self, config: SkillLoaderConfig) -> Self {
        self.skill_loader_config = config;
        self
    }

    /// 创建带事件通道的 DynamicContext（不含 MCP tools，需后续注入）
    ///
    /// 事件通道来源(优先级从高到低):
    /// 1. module.sinks(yml 配置,module 级,所有 agent + workflow 共享)
    /// 2. factory.event_sink(with_event_sink 注入,主要用于测试收集事件)
    /// 两者非 Noop 时自动组合成 CompositeSink。
    pub fn create_context(&self, module: &Module) -> ArmoryDynamicContext {
        // 从 yml module.sinks 构建 sink(module 级,本 yml 内共享)
        let yml_sink = build_from_configs(&module.sinks);

        // 若 factory 注入了全局 sink(非 Noop),与 yml sink 组合;否则直接用 yml sink
        let sink: Arc<dyn AgentEventSink> = {
            let has_global = !(self.event_sink.as_ref() as &dyn std::any::Any).is::<NoopSink>();
            if has_global {
                Arc::new(CompositeSink::new(vec![yml_sink, self.event_sink.clone()]))
            } else {
                yml_sink
            }
        };

        ArmoryDynamicContext::new()
            .with_event_sink(sink, self.event_sequence.clone())
            .with_skill_loader_config(self.skill_loader_config.clone())
    }

    /// 初始化责任链节点并注册到 NodeRegistry
    /// 必须在使用 factory 前调用一次
    pub fn init_nodes(&self) {
        use super::node::{
            RootNode, AiApiNode, ChatModelNode, AgentNode, AgentWorkFlowNode, RunnerNode,
        };
        use super::node::workflow::{LoopWorkflowNode, SequentialWorkflowNode, ParallelWorkflowNode};
        use crate::framework::chain_of_responsibility::panic_handler;

        let default: Arc<dyn crate::framework::chain_of_responsibility::StrategyHandler<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> = panic_handler();
        let nr = &self.node_registry;
        let ar = &self.agent_registry;

        // 注册节点（每个节点都从 NodeRegistry 查找下一个，避免循环引用）
        nr.register_dyn("rootNode", Arc::new(RootNode::new(nr.clone(), default.clone())));
        nr.register_dyn("aiApiNode", Arc::new(AiApiNode::new(nr.clone(), default.clone())));
        nr.register_dyn("chatModelNode", Arc::new(ChatModelNode::new(nr.clone(), default.clone())));
        nr.register_dyn("agentNode", Arc::new(AgentNode::new(nr.clone(), default.clone())));
        nr.register_dyn("agentWorkFlowNode", Arc::new(AgentWorkFlowNode::new(nr.clone(), default.clone())));
        nr.register_dyn("loopNode", Arc::new(LoopWorkflowNode::new(nr.clone(), default.clone())));
        nr.register_dyn("sequentialNode", Arc::new(SequentialWorkflowNode::new(nr.clone(), default.clone())));
        nr.register_dyn("parallelNode", Arc::new(ParallelWorkflowNode::new(nr.clone(), default.clone())));
        nr.register_dyn("runnerNode", Arc::new(RunnerNode::new(nr.clone(), ar.clone())));

        tracing::info!("ArmoryFactory 节点初始化完成，共注册 {} 个节点", nr.len());
    }

    pub fn node_registry(&self) -> &Arc<NodeRegistry<ArmoryCommandEntity, ArmoryDynamicContext, AiAgentRegisterVO>> {
        &self.node_registry
    }

    pub fn agent_registry(&self) -> &Arc<AgentRegistry> {
        &self.agent_registry
    }

    /// 获取 MCP 客户端工厂（供 ArmoryService 异步装配 MCP 使用）
    pub fn mcp_factory(&self) -> &Arc<McpClientFactory> {
        &self.mcp_factory
    }

    /// 获取本地工具注册表(供 app 层在装配 agent 前注册 local 工具)
    pub fn local_tool_registry(&self) -> &Arc<LocalToolRegistry> {
        &self.local_registry
    }

    /// 获取 MCP 客户端注册表（持有所有 RunningService 防 drop）
    pub fn mcp_registry(&self) -> &Arc<McpClientRegistry> {
        &self.mcp_registry
    }

    /// 获取 Skills 加载路径配置（供装配链路读取）
    pub fn skill_loader_config(&self) -> &SkillLoaderConfig {
        &self.skill_loader_config
    }

    /// 获取子代理调度服务（供 ArmoryService 注入 ctx + 装配期注册 catalog）
    pub fn sub_agent_dispatch_service(&self) -> &Arc<SubAgentDispatchService> {
        &self.sub_agent_dispatch_service
    }
}

impl Default for ArmoryFactory {
    fn default() -> Self {
        Self::new()
    }
}
