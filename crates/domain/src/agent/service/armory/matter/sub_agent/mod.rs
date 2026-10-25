//! armory/matter/sub_agent — 子 Agent(Sub-Agent)运行时调度
//!
//! 对应设计文档 .trae/documents/sub-agent-dispatch-design.md。
//! 在 yml 配置驱动的工作流(sequential/parallel/loop)之外,提供 LLM 运行期
//! 自主指派子 agent 的能力,3 个工具(tools.rs):
//! - 单派发:工具名 = 子 agent 名,如 `researcher`,参数 {task}
//! - 批量派发:`batchDispatchSubAgents`,参数 {tasks: [{id, agent, task, dependsOn?}]}
//! - 动态计划:`dynamicPlanDispatch`,参数 {goal},先规划后执行
//!
//! 底层统一基于本模块的 SubAgentDispatchService(持 AgentCatalog 双重映射),
//! 调度工具无需自持 sink —— 子 agent 是已装饰的 EventAgent,事件经其内置 sink 自动发出。

pub mod orchestrator;
pub mod plan;
pub mod tools;

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;

use crate::agent::service::armory::runner::AgentRunner;

pub use orchestrator::{DispatchEvents, DynamicAgentOrchestrator, PlanTask};
pub use plan::{MAX_PLAN_TASKS, PlanParser, PlanPlan, PlanValidate, PlannerAgentBuilder};
pub use tools::{
    BATCH_DISPATCH_TOOL_NAME, DYNAMIC_PLAN_TOOL_NAME, ForwardEventsConfig,
    build_batch_sub_agent_dispatch_tool, build_dynamic_plan_dispatch_tool,
    build_sub_agent_dispatch_tool,
};

/// agentId → (agentName → EventAgent runner) 双重映射
///
/// 外层 agent_id(app 级,来自 cmd.config.agent.agent_id)天然支持跨 yml 引用;
/// 当前同一 yml 内使用。runner 为已装饰的 EventAgent(Arc<dyn AgentRunner>),
/// 事件经其内置 sink 自动发出。
#[derive(Default)]
pub struct AgentCatalog {
    map: RwLock<HashMap<String, HashMap<String, Arc<dyn AgentRunner>>>>,
}

impl AgentCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册(或同名覆盖)一个 agent runner
    pub fn register(&self, agent_id: &str, agent_name: &str, runner: Arc<dyn AgentRunner>) {
        self.map
            .write()
            .entry(agent_id.to_string())
            .or_default()
            .insert(agent_name.to_string(), runner);
    }

    /// 查询单个 runner
    pub fn get(&self, agent_id: &str, agent_name: &str) -> Option<Arc<dyn AgentRunner>> {
        self.map
            .read()
            .get(agent_id)
            .and_then(|inner| inner.get(agent_name))
            .cloned()
    }

    /// 列出某个 agent_id 下已注册的全部 agent 名
    pub fn names(&self, agent_id: &str) -> Vec<String> {
        self.map
            .read()
            .get(agent_id)
            .map(|inner| inner.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// 子代理调度服务 — 装配期注册、运行期由调度工具按父 agent 视角解析子代理
///
/// app 级单例,由 ArmoryFactory 持有,跨 yml 共享,
/// 生命周期 = ArmoryFactory 生命周期 = App 生命周期。
#[derive(Default)]
pub struct SubAgentDispatchService {
    catalog: AgentCatalog,
}

impl SubAgentDispatchService {
    pub fn new() -> Self {
        Self::default()
    }

    /// 按父 agent 视角解析子代理列表(缺失名跳过并 warn)
    pub fn resolve(&self, agent_id: &str, names: &[String]) -> Vec<(String, Arc<dyn AgentRunner>)> {
        let mut resolved = Vec::new();
        for name in names {
            match self.catalog.get(agent_id, name) {
                Some(runner) => resolved.push((name.clone(), runner)),
                None => {
                    tracing::warn!(
                        "子代理 '{}' 未在 agent '{}' 的 catalog 中注册,跳过该子项",
                        name,
                        agent_id
                    );
                }
            }
        }
        resolved
    }

    pub fn catalog(&self) -> &AgentCatalog {
        &self.catalog
    }
}
