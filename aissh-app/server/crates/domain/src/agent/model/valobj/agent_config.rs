// valobj::agent_config：智能体配置值对象
// 对应 Java 端 AiAgentConfigTableVO，反映一个 agent 的完整配置表
// yml 统一用 config: 外层 + kebab-case 字段名，故所有结构体加 rename_all = "kebab-case"

use serde::Deserialize;

// ============================================================================
// SinkConfig — 事件通道配置（module 级，一个 yml 文件所有 agent + workflow 共享一份）
// 支持两种 YAML 写法：
//   简写: sinks: [logging, recording]
//   完整: sinks: [{type: logging}, {type: broadcast, config: {buffer: 512}}]
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SinkConfig {
    /// 简写：直接写字符串，如 "logging"
    Shorthand(String),
    /// 完整对象：带 type + 可选 config
    Full {
        #[serde(rename = "type")]
        sink_type: String,
        #[serde(default)]
        config: std::collections::HashMap<String, serde_json::Value>,
    },
}

impl SinkConfig {
    pub fn sink_type(&self) -> &str {
        match self {
            SinkConfig::Shorthand(s) => s.as_str(),
            SinkConfig::Full { sink_type, .. } => sink_type.as_str(),
        }
    }

    pub fn config(&self) -> &std::collections::HashMap<String, serde_json::Value> {
        match self {
            SinkConfig::Shorthand(_) => &EMPTY_MAP,
            SinkConfig::Full { config, .. } => config,
        }
    }
}

/// 空 HashMap 常量（Shorthand 变体返回）
static EMPTY_MAP: std::sync::LazyLock<std::collections::HashMap<String, serde_json::Value>> =
    std::sync::LazyLock::new(std::collections::HashMap::new);

/// yml 外层统一包装：每个 agent yml 根都是 config:
#[derive(Debug, Clone, Deserialize)]
pub struct AgentConfigWrapper {
    pub config: AgentConfig,
}

/// 智能体配置结构体（一个 agent 的完整配置表）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AgentConfig {
    /// 应用名称
    pub app_name: String,
    /// 智能体入口信息
    pub agent: AgentInfo,
    /// 多 agent 执行流程配置
    pub module: Module,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AgentInfo {
    /// 智能体 id
    pub agent_id: String,
    /// 智能体名字
    pub agent_name: String,
    /// 智能体描述
    pub agent_desc: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Module {
    pub ai_api: AiApi,
    /// 长期记忆向量化专用 API（可选）；未配置时降级复用 [ai_api]
    #[serde(default)]
    pub embedding_api: Option<AiApi>,
    pub chat_model: ChatModel,
    /// 智能体定义列表（对应 Java Module.Agents）
    #[serde(default)]
    pub agents: Vec<Agent>,
    /// 事件通道配置（module 级，本 yml 内所有 agent + workflow 共享同一份 sink）
    #[serde(default)]
    pub sinks: Vec<SinkConfig>,
    /// 多 Agent 工作流配置（对应 Java Module.AgentWorkflows）
    #[serde(default, rename = "agent-workflows")]
    pub agent_workflows: Vec<AgentWorkflow>,
    /// 子代理调度配置（对应 Java Module.SubAgents）— 父 agent 运行期指派子 agent 执行任务
    #[serde(default, rename = "sub-agents")]
    pub sub_agents: Vec<SubAgentConfig>,
    pub runner: Runner,
}

/// 子代理配置（对应 yml module.sub-agents 条目，对应 Java Module.SubAgents）
///
/// 为父 agent 挂载子代理调度工具：单派发工具(名=子 agent 名) +
/// 批量派发工具(batchDispatchSubAgents) + 动态计划派发工具(dynamicPlanDispatch)。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SubAgentConfig {
    /// 父 agent 名（引用 agents[].name）
    pub agent: String,
    /// 子代理名列表（引用 agents[].name）
    #[serde(default, rename = "sub-agents")]
    pub sub_agents: Vec<String>,
    /// 可选：覆盖单派发工具的默认描述（默认取子 agent 的 description）
    pub description: Option<String>,
    /// 子代理事件透出总开关（默认 true; false 时退化为黑盒收集, 即旧行为）
    #[serde(default = "default_forward_events")]
    pub forward_events: bool,
    /// 是否透出子代理流式文本（默认 false 降噪）
    #[serde(default = "default_forward_stream_chunks")]
    pub forward_stream_chunks: bool,
}

fn default_forward_events() -> bool {
    true
}

fn default_forward_stream_chunks() -> bool {
    false
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AiApi {
    pub base_url: String,
    pub api_key: String,
    /// 带默认值
    #[serde(default = "default_completions_path")]
    pub completions_path: String,
    #[serde(default = "default_embeddings_path")]
    pub embeddings_path: String,
    /// 长期记忆向量化模型名（OpenAI 兼容 `/embeddings`；换模型后旧记忆向量只走 BM25）
    #[serde(default = "default_embedding_model")]
    pub embedding_model: String,
}

fn default_completions_path() -> String {
    "/v1/chat/completions".to_string()
}

fn default_embeddings_path() -> String {
    "/v1/embeddings".to_string()
}

fn default_embedding_model() -> String {
    "text-embedding-3-small".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ChatModel {
    /// 模型名
    pub model: String,
    /// MCP 工具列表（对应 Java toolMcpList）
    #[serde(default, rename = "tool-mcp-list")]
    pub tool_mcp_list: Vec<ToolMcp>,
    /// Skills 技能列表（对应 Java toolSkillsList）
    #[serde(default, rename = "tool-skills-list")]
    pub tool_skills_list: Vec<ToolSkills>,
}

/// MCP 工具配置（对应 Java ChatModel.ToolMcp）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ToolMcp {
    /// SSE/Streamable HTTP 传输
    pub sse: Option<SseServerParameters>,
    /// Stdio 传输
    pub stdio: Option<StdioServerParameters>,
    /// 本地 Bean 查找
    pub local: Option<LocalParameters>,
}

/// SSE MCP 服务器参数
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SseServerParameters {
    pub name: String,
    pub base_uri: String,
    #[serde(rename = "sse-endpoint")]
    pub sse_endpoint: Option<String>,
    #[serde(default = "default_request_timeout")]
    pub request_timeout: u64,
    /// 自定义 HTTP Headers（用于鉴权，如 x-appbuilder-authorization）
    #[serde(default)]
    pub headers: std::collections::HashMap<String, String>,
}

fn default_request_timeout() -> u64 {
    3000
}

/// Stdio MCP 服务器参数
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct StdioServerParameters {
    pub name: String,
    #[serde(default = "default_request_timeout")]
    pub request_timeout: u64,
    pub server_parameters: StdioServerParams,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct StdioServerParams {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
}

/// 本地 MCP 参数（Spring Bean 名查找，Rust 端改为本地 ToolDefinition 注册）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LocalParameters {
    pub name: String,
}

/// Skills 技能配置（对应 Java ChatModel.ToolSkills）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ToolSkills {
    /// 类型：directory（配置目录）/ resource（工程资源）
    #[serde(default = "default_skills_type")]
    pub r#type: String,
    /// 路径
    pub path: String,
}

fn default_skills_type() -> String {
    "directory".to_string()
}

/// Agent 定义（对应 Java Module.Agent）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Agent {
    pub name: String,
    pub instruction: String,
    pub description: String,
    #[serde(rename = "output-key")]
    pub output_key: Option<String>,
    /// agent 级 MCP 列表（对应 Java ChatModel.ToolMcp）
    /// 增量语义：非空时该 agent 的工具集 = module.chat-model.tool-mcp-list + 本列表；
    /// module 级置空时退化为该 agent 独占本列表
    #[serde(default, rename = "tool-mcp-list")]
    pub tool_mcp_list: Vec<ToolMcp>,
    /// agent 级 Skills 列表（对应 Java ChatModel.ToolSkills）
    /// 覆盖语义（父子隔离）：非空时该 agent 仅挂载本列表的技能（不叠加 module 级），
    /// 为空时共享 module.chat-model.tool-skills-list（全局默认，兼容旧配置）
    /// 目录约定：agent/skills/{app-name}/common 为全局；{app-name}/{agent-name} 为该 agent 隔离技能，
    /// 需保留全局技能时在此显式同时列出 common 与自身目录
    #[serde(default, rename = "tool-skills-list")]
    pub tool_skills_list: Vec<ToolSkills>,
}

/// Agent 工作流配置（对应 Java Module.AgentWorkflow）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AgentWorkflow {
    /// 类型：loop / parallel / sequential
    pub r#type: String,
    pub name: String,
    /// 子 agent 名称列表
    #[serde(default, rename = "sub-agents")]
    pub sub_agents: Vec<String>,
    pub description: Option<String>,
    #[serde(default = "default_max_iterations", rename = "max-iterations")]
    pub max_iterations: u32,
}

fn default_max_iterations() -> u32 {
    3
}

/// Runner 配置
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Runner {
    pub agent_name: String,
    /// 插件列表（暂不处理，预留）
    #[serde(default, rename = "plugin-name-list")]
    pub plugin_name_list: Vec<String>,
}
