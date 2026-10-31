//! sub_agent/plan — 动态计划:规划 Agent 构建 + 计划解析/校验
//!
//! 对应设计文档 .trae/documents/sub-agent-dispatch-design.md 第 3.3 节。
//! dynamicPlanDispatch 工具的执行路径:
//! PlanAgent.run(goal) → PlanParser::parse → PlanValidate::validate
//! → DynamicAgentOrchestrator 执行 → 聚合 JSON。

use std::sync::Arc;

use rig::client::AgentClientExt;
use rig::providers::openai;
use serde::Deserialize;

use super::orchestrator::PlanTask;

/// 任务总数上限(集中常量,便于调整)
pub const MAX_PLAN_TASKS: usize = 10;

/// 计划文档顶层结构:`{"tasks": [...]}`
#[derive(Debug, Deserialize)]
pub struct PlanPlan {
    pub tasks: Vec<PlanTask>,
}

/// 计划解析:剥 ```json 围栏 → 截取首个 '{' 到末个 '}' → serde_json 解析
///
/// 兼容 LLM 三种典型输出:纯 JSON / 带 ```json 围栏 / 前后带解释性噪声。
pub struct PlanParser;

impl PlanParser {
    pub fn parse(text: &str) -> anyhow::Result<PlanPlan> {
        let trimmed = text.trim();

        // 剥 ```json ... ``` 围栏(也容忍 ``` 不带语言标识)
        let body = strip_code_fence(trimmed);

        // 截取首个 '{' 到末个 '}'(容忍前后噪声)
        let start = body
            .find('{')
            .ok_or_else(|| anyhow::anyhow!("计划输出中未找到 JSON 对象"))?;
        let end = body
            .rfind('}')
            .ok_or_else(|| anyhow::anyhow!("计划输出中未找到 JSON 对象结束括号"))?;
        if end <= start {
            anyhow::bail!("计划输出 JSON 结构不完整");
        }
        let json_slice = &body[start..=end];

        serde_json::from_str::<PlanPlan>(json_slice)
            .map_err(|e| anyhow::anyhow!("计划 JSON 解析失败: {e}"))
    }
}

/// 剥 ```json 围栏;无围栏时原样返回
fn strip_code_fence(text: &str) -> &str {
    let after_open = if let Some(rest) = text.strip_prefix("```json") {
        rest
    } else if let Some(rest) = text.strip_prefix("```") {
        rest
    } else {
        return text;
    };
    // 去掉结尾 ```(若存在)
    after_open
        .trim()
        .strip_suffix("```")
        .unwrap_or_else(|| after_open.trim())
        .trim()
}

/// 计划校验:tasks 非空 / task 与 agent 非空白 / id 唯一 / depends_on 引用存在 / 总数 ≤ MAX_PLAN_TASKS
///
/// Batch 与 DynamicPlan 共用同一校验规则。
pub struct PlanValidate;

impl PlanValidate {
    pub fn validate(plan: &PlanPlan) -> anyhow::Result<()> {
        let tasks = &plan.tasks;
        if tasks.is_empty() {
            anyhow::bail!("计划任务列表为空");
        }
        if tasks.len() > MAX_PLAN_TASKS {
            anyhow::bail!(
                "计划任务数 {} 超过上限 {}",
                tasks.len(),
                MAX_PLAN_TASKS
            );
        }
        let mut id_set = std::collections::HashSet::new();
        for t in tasks {
            if t.id.trim().is_empty() {
                anyhow::bail!("存在空白任务 id");
            }
            if t.task.trim().is_empty() {
                anyhow::bail!("任务 {} 的 task 描述为空", t.id);
            }
            if t.agent.trim().is_empty() {
                anyhow::bail!("任务 {} 未指定执行 agent", t.id);
            }
            if !id_set.insert(t.id.as_str()) {
                anyhow::bail!("任务 id 重复: {}", t.id);
            }
        }
        for t in tasks {
            for dep in &t.depends_on {
                if !id_set.contains(dep.as_str()) {
                    anyhow::bail!("任务 {} 的依赖 {} 不存在(悬空依赖)", t.id, dep);
                }
            }
        }
        Ok(())
    }
}

/// 规划 Agent 构建器 — 用 openai client + model 构建无工具规划 agent
///
/// instruction(preamble)内含可用 agent 清单 + JSON 输出 schema,
/// 由调用方包 EventAgent 后经 run() 非流式拿计划文本。
pub struct PlannerAgentBuilder {
    client: Arc<openai::CompletionsClient>,
    model: String,
    preamble: String,
}

impl PlannerAgentBuilder {
    pub fn new(
        client: Arc<openai::CompletionsClient>,
        model: impl Into<String>,
        preamble: impl Into<String>,
    ) -> Self {
        Self {
            client,
            model: model.into(),
            preamble: preamble.into(),
        }
    }

    /// 生成规划 agent 的 system prompt
    ///
    /// available_agents: (name, description) 列表,来自该父 agent 已解析的子代理。
    /// 用户目标在运行期经 `run(goal)` 作为消息传入,不进静态 preamble。
    pub fn build_preamble(available_agents: &[(String, String)]) -> String {
        let mut agent_lines = String::new();
        for (name, desc) in available_agents {
            agent_lines.push_str(&format!("- {name}: {desc}\n"));
        }
        format!(
            "你是一个任务规划器。请把用户目标拆解为可并行的子任务列表,每个子任务指派给一个合适的子 agent 执行。\n\n\
             ## 可用子 agent 清单\n{agent_lines}\n\
             ## 输出格式(只输出 JSON,不要输出任何其他文字)\n\
             {{\"tasks\": [{{\"id\": \"task1\", \"agent\": \"<子agent名>\", \"task\": \"<任务描述>\", \"dependsOn\": [\"<依赖的任务id>\"]}}]}}\n\n\
             ## 规则\n\
             1. 每个任务的 agent 必须是上述清单中的子 agent 名,必须原样引用\n\
             2. id 必须唯一且非空白,task 与 agent 不得为空\n\
             3. dependsOn 只允许引用本计划中已出现的任务 id,不得悬空;无依赖的任务省略 dependsOn 或给空数组\n\
             4. 任务总数不超过 {MAX_PLAN_TASKS} 个,尽量让无依赖的任务并行\n\
             5. 只输出 JSON 对象本身",
        )
    }

    pub fn build(self) -> rig::agent::Agent {
        self.client
            .agent(&self.model)
            .preamble(&self.preamble)
            .default_max_turns(1)
            .build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_json(n: usize) -> String {
        let tasks: Vec<String> = (0..n)
            .map(|i| {
                format!(
                    r#"{{"id": "t{i}", "agent": "researcher", "task": "task-{i}"}}"#
                )
            })
            .collect();
        format!("{{\"tasks\": [{}]}}", tasks.join(", "))
    }

    #[test]
    fn parse_plain_json() {
        let plan = PlanParser::parse(&plan_json(2)).expect("纯 JSON 应解析成功");
        assert_eq!(plan.tasks.len(), 2);
        assert_eq!(plan.tasks[0].id, "t0");
        assert_eq!(plan.tasks[0].agent, "researcher");
        assert!(plan.tasks[0].depends_on.is_empty());
    }

    #[test]
    fn parse_with_code_fence() {
        let text = format!("```json\n{}\n```", plan_json(1));
        let plan = PlanParser::parse(&text).expect("带 ```json 围栏应解析成功");
        assert_eq!(plan.tasks.len(), 1);
    }

    #[test]
    fn parse_with_surrounding_noise() {
        let text = format!("好的,以下是计划:\n{}\n希望有帮助。", plan_json(1));
        let plan = PlanParser::parse(&text).expect("前后带噪声应解析成功");
        assert_eq!(plan.tasks.len(), 1);
    }

    #[test]
    fn parse_depends_on_camel_case() {
        let text = r#"{"tasks": [{"id": "t1", "agent": "a", "task": "x", "dependsOn": ["t0"]}]}"#;
        let plan = PlanParser::parse(text).expect("应解析成功");
        assert_eq!(plan.tasks[0].depends_on, vec!["t0".to_string()]);
    }

    #[test]
    fn parse_invalid_returns_err() {
        assert!(PlanParser::parse("完全没有 JSON").is_err());
    }

    #[test]
    fn validate_ok() {
        let plan = PlanParser::parse(&plan_json(2)).unwrap();
        assert!(PlanValidate::validate(&plan).is_ok());
    }

    #[test]
    fn validate_empty_returns_err() {
        let plan = PlanPlan { tasks: vec![] };
        assert!(PlanValidate::validate(&plan).is_err());
    }

    #[test]
    fn validate_over_limit_returns_err() {
        let plan = PlanParser::parse(&plan_json(MAX_PLAN_TASKS + 1)).unwrap();
        assert!(PlanValidate::validate(&plan).is_err());
    }

    #[test]
    fn validate_duplicate_id_returns_err() {
        let text = r#"{"tasks": [
            {"id": "t1", "agent": "a", "task": "x"},
            {"id": "t1", "agent": "a", "task": "y"}
        ]}"#;
        let plan = PlanParser::parse(text).unwrap();
        assert!(PlanValidate::validate(&plan).is_err());
    }

    #[test]
    fn validate_blank_task_returns_err() {
        let text = r#"{"tasks": [{"id": "t1", "agent": "a", "task": "  "}]}"#;
        let plan = PlanParser::parse(text).unwrap();
        assert!(PlanValidate::validate(&plan).is_err());
    }

    #[test]
    fn validate_dangling_dependency_returns_err() {
        let text = r#"{"tasks": [
            {"id": "t1", "agent": "a", "task": "x"},
            {"id": "t2", "agent": "a", "task": "y", "dependsOn": ["ghost"]}
        ]}"#;
        let plan = PlanParser::parse(text).unwrap();
        assert!(PlanValidate::validate(&plan).is_err());
    }

    #[test]
    fn build_preamble_contains_agent_list_and_schema() {
        let available = vec![("researcher".to_string(), "检索专家".to_string())];
        let preamble = PlannerAgentBuilder::build_preamble(&available);
        assert!(preamble.contains("researcher"));
        assert!(preamble.contains("检索专家"));
        assert!(preamble.contains("\"tasks\""));
        assert!(preamble.contains("dependsOn"));
    }
}
