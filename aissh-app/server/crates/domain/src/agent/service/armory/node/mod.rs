pub mod root_node;
pub mod ai_api_node;
pub mod chat_model_node;
pub mod agent_node;
pub mod agent_workflow_node;
pub mod runner_node;
pub mod workflow;

pub use root_node::RootNode;
pub use ai_api_node::AiApiNode;
pub use chat_model_node::ChatModelNode;
pub use agent_node::AgentNode;
pub use agent_workflow_node::AgentWorkFlowNode;
pub use runner_node::RunnerNode;

use crate::agent::model::valobj::agent_config::AgentConfig;

pub trait ArmoryNode: Send + Sync {
    fn apply(&self, config: &AgentConfig, ctx: &mut crate::agent::service::armory::factory::ArmoryDynamicContext) -> anyhow::Result<()>;
}
