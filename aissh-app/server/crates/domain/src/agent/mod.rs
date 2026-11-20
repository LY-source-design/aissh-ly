// agent 领域：智能体配置值对象 + 仓储端口
// DDD 分层：model（aggregate/entity/valobj）+ adapter（端口）+ service（领域服务）
// domain 定义契约，infrastructure 负责具体 yml 读取
//
// mod.rs 仅声明子模块 + 对外 re-export，具体定义见同名 .rs 文件

pub mod adapter;
pub mod model;
pub mod service;

// 对外 re-export，保持 `domain::agent::{AgentConfig, AgentConfigRepository}` 引用路径不变
pub use adapter::repository::{AgentConfigRepository, LongMemoryRepository};
pub use adapter::port::{EmbeddingPort, TokenizerPort};
pub use model::valobj::agent_config::{AgentConfig, AgentConfigWrapper};
pub use model::valobj::agent_manifest::{AgentManifest, AgentManifestEntry};
pub use service::config_service::AgentConfigService;
pub use service::armory::{ArmoryDynamicContext, ArmoryFactory, ArmoryService, AgentEntry, AgentRegistry, AgentRunner};
pub use service::armory::event::{AgentEvent, AgentEventKind, AgentKind};
pub use service::context::{
    ContextProvider, ContextService, EnrichContext, IntentContextProvider,
    LongMemoryContextProvider, MileStoneProvider, MileStoneTracker, SessionMemoryMessage,
    SessionMemoryRepository, SessionMeta, SystemInfoContextProvider,
};
pub use service::intent::{
    IntentContextTracker, IntentResult, IntentService, IntentType, LLMIntentClassifier,
    RuleIntentClassifier,
};
pub use service::memory::longmemory::LongMemoryService;
pub use model::valobj::prompt_context::PromptContextVO;
pub use service::interaction::{
    CommandApprovalRequest, CommandApprovalResponse, ChooseRequest, ChooseResponse,
    InteractionResult, ToolSessionId, ToolTerminalSessionId, UiChoiceChannel,
};
pub use service::waiter_service::WaiterService;
