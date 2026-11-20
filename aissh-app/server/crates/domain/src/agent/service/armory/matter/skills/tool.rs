// matter/skills/tool — Skill 动态工具（对齐 Java SkillsTool 渐进披露语义）
//
// SkillsTool 通过单个 `Skill` 工具向模型暴露技能书：
//   发现 — 工具描述中列出全部技能 name + description（无需额外调用即可见）
//   激活 — 模型传入 skill_name，返回该技能 SKILL.md 全文指令
//
// DynamicTool 实现 Clone，同一份工具可被本 yml 内所有 agent 共享。

use std::sync::Arc;

use rig::tool::{DynamicTool, ToolContext, ToolExecutionError, ToolOutput};

use super::model::Skill;

/// 工具名（与 Java SkillsTool 暴露的函数名保持一致，降低提示词迁移成本）
pub const SKILL_TOOL_NAME: &str = "Skill";

/// 参数名：要激活的技能名
const ARG_SKILL_NAME: &str = "skill_name";

/// 由技能清单构建 rig 动态工具；空清单返回空 Vec
pub fn build_skill_tools(skills: Arc<Vec<Skill>>) -> Vec<DynamicTool> {
    if skills.is_empty() {
        return Vec::new();
    }

    let available = skills
        .iter()
        .map(|s| format!("- {}: {}", s.name, s.description))
        .collect::<Vec<_>>()
        .join("\n");

    let description = format!(
        "Discover and activate reusable skills (progressive disclosure). \
         Call this tool with the name of a skill to load its full instructions. \
         Available skills:\n{available}"
    );

    let parameters = serde_json::json!({
        "type": "object",
        "properties": {
            ARG_SKILL_NAME: {
                "type": "string",
                "description": "Name of the skill to load, e.g. \"ssh-diagnosis\""
            }
        },
        "required": [ARG_SKILL_NAME]
    });

    let tool = DynamicTool::new(
        SKILL_TOOL_NAME,
        description,
        parameters,
        move |_ctx: &mut ToolContext, args: serde_json::Value| {
            let skills = Arc::clone(&skills);
            Box::pin(async move { resolve_skill_output(&skills, &args) })
        },
    );

    vec![tool]
}

/// 按参数解析技能输出（与回调分离,便于单测;rig 的 ErasedTool 分发边界私有,无法直接 invoke）
fn resolve_skill_output(
    skills: &[Skill],
    args: &serde_json::Value,
) -> Result<ToolOutput, ToolExecutionError> {
    let skill_name = args
        .get(ARG_SKILL_NAME)
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ToolExecutionError::invalid_args(format!("缺少参数 {ARG_SKILL_NAME}")))?;

    let skill = skills.iter().find(|s| s.name == skill_name).ok_or_else(|| {
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        ToolExecutionError::invalid_args(format!(
            "技能 '{skill_name}' 不存在,可用技能: {}",
            names.join(", ")
        ))
    })?;

    Ok(ToolOutput::text(skill.body.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_skills() -> Arc<Vec<Skill>> {
        Arc::new(vec![
            Skill {
                name: "ssh-diagnosis".to_string(),
                description: "SSH 连通性诊断".to_string(),
                body: "# 诊断步骤\n1. ping\n2. telnet 22".to_string(),
                root_dir: std::path::PathBuf::from("/tmp/skills/ssh-diagnosis"),
            },
            Skill {
                name: "log-analysis".to_string(),
                description: "日志分析".to_string(),
                body: "# 分析流程".to_string(),
                root_dir: std::path::PathBuf::from("/tmp/skills/log-analysis"),
            },
        ])
    }

    #[test]
    fn build_skill_tools_empty_returns_empty() {
        assert!(build_skill_tools(Arc::new(Vec::new())).is_empty());
    }

    #[test]
    fn build_skill_tools_produces_one_tool() {
        let tools = build_skill_tools(test_skills());
        assert_eq!(tools.len(), 1);
        // 渐进披露:描述中含全部技能清单,命名为 Skill(与 Java SkillsTool 一致)
        let def = tools[0].definition();
        assert_eq!(def.name, SKILL_TOOL_NAME);
        assert!(def.description.contains("ssh-diagnosis"));
        assert!(def.description.contains("log-analysis"));
        assert!(def.description.contains("SSH 连通性诊断"));
    }

    #[test]
    fn resolve_skill_output_returns_skill_body() {
        let skills = test_skills();
        let output = resolve_skill_output(&skills, &serde_json::json!({"skill_name": "ssh-diagnosis"}))
            .expect("已知技能应返回正文");
        let text = output.as_content().first().and_then(|c| c.as_text());
        assert_eq!(text, Some("# 诊断步骤\n1. ping\n2. telnet 22"));
    }

    #[test]
    fn resolve_skill_output_rejects_unknown_skill_with_available_list() {
        let skills = test_skills();
        let err = resolve_skill_output(&skills, &serde_json::json!({"skill_name": "no-such"}))
            .expect_err("未知技能应报错");
        let msg = err.to_string();
        assert!(msg.contains("no-such"), "错误信息应包含技能名: {msg}");
        assert!(msg.contains("ssh-diagnosis") && msg.contains("log-analysis"), "错误信息应列出可用技能: {msg}");
    }

    #[test]
    fn resolve_skill_output_rejects_missing_or_blank_arg() {
        let skills = test_skills();
        assert!(resolve_skill_output(&skills, &serde_json::json!({})).is_err());
        assert!(resolve_skill_output(&skills, &serde_json::json!({"skill_name": "  "})).is_err());
    }
}
