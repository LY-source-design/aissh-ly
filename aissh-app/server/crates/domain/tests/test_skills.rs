//! test_skills — Skills 装配链路集成测试
//!
//! 验证完整链路:
//!   yml tool-skills-list → DefaultToolSkillsCreateService 从 resource 目录加载
//!   → build_skill_tools(渐进披露描述) → ArmoryService 责任链装配到 agent
//!
//! 装配期是本地文件 IO + 本地 client 构建,无需 API Key / 网络,不标记 ignore。
//! 手动运行:
//!   cargo test -p domain --test test_skills

use std::path::PathBuf;
use std::sync::Arc;

use domain::agent::model::valobj::agent_config::{AgentConfig, AgentConfigWrapper};
use domain::agent::service::armory::factory::ArmoryFactory;
use domain::agent::service::armory::matter::skills::{
    build_skill_tools, DefaultToolSkillsCreateService, SkillLoaderConfig, ToolSkillsCreateService,
};
use domain::agent::service::armory::service::ArmoryService;

fn resources_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("infrastructure")
        .join("resources")
}

fn load_yml(name: &str) -> AgentConfig {
    let path = resources_dir().join(name);
    let content = std::fs::read_to_string(&path).expect(&format!("读取 {} 失败", name));
    let wrapper: AgentConfigWrapper =
        serde_yaml::from_str(&content).expect(&format!("解析 {} 失败", name));
    wrapper.config
}

#[tokio::test(flavor = "multi_thread")]
async fn skills_load_from_resource_and_mount_via_assembly_chain() {
    // 1. yml 层: skills-agent.yml 配置了 1 条 resource 技能清单
    let config = load_yml("skills-agent.yml");
    let agent_id = config.agent.agent_id.clone();
    let tool_skills_list = config.module.chat_model.tool_skills_list.clone();
    assert_eq!(
        tool_skills_list.len(),
        1,
        "skills-agent.yml 应配置 1 条 tool-skills-list"
    );

    // 2. loader 层: resource 路径基于 SkillLoaderConfig.resource_base 解析,
    //    目录约定 agent/skills/{app-name}/common 为全局技能(read_dir 顺序不确定,按名查找)
    let skills_service =
        DefaultToolSkillsCreateService::new(SkillLoaderConfig::new(resources_dir()));
    let skills = skills_service.build_skills(&tool_skills_list);
    assert_eq!(
        skills.len(),
        5,
        "agent/skills/sshAgent/common 应加载出 5 个全局技能"
    );
    let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
    for expected in [
        "ssh-diagnosis",
        "linux-health-check",
        "service-troubleshooting",
        "log-analysis",
        "network-diagnosis",
    ] {
        assert!(names.contains(&expected), "应加载出技能 {expected}");
    }
    let diagnosis = skills
        .iter()
        .find(|s| s.name == "ssh-diagnosis")
        .expect("应包含 ssh-diagnosis 技能");
    assert!(
        diagnosis.description.contains("SSH"),
        "技能描述应来自 frontmatter, 实际: {}",
        diagnosis.description
    );
    assert!(diagnosis.body.contains("ping"));

    // 3. tool 层: 渐进披露 — 工具描述中列出全部技能(发现),调用参数为 skill_name(激活)
    let tools = build_skill_tools(Arc::new(skills));
    assert_eq!(tools.len(), 1, "多技能应合并为单个 Skill 工具");
    let def = tools[0].definition();
    assert_eq!(def.name, "Skill");
    assert!(
        def.description.contains("ssh-diagnosis"),
        "工具描述应包含技能清单: {}",
        def.description
    );

    // 4. 装配链路: SkillLoaderConfig 经 factory 注入,完整走 yml → 责任链 → agent 注册
    let factory = Arc::new(
        ArmoryFactory::new().with_skill_loader_config(SkillLoaderConfig::new(resources_dir())),
    );
    factory.init_nodes();

    let armory_service = ArmoryService::new(factory.clone());
    armory_service
        .accept_armory_agents(vec![config])
        .await
        .expect("装配失败");

    let registry = factory.agent_registry();
    assert!(!registry.is_empty(), "装配后 AgentRegistry 不应为空");
    let vo = registry
        .get(&agent_id)
        .unwrap_or_else(|| panic!("Agent 未注册: {}", agent_id));
    assert_eq!(vo.agent_name, "Skills 演示 Agent");

    tracing::info!(
        "Skills 装配链路验证通过: 加载 7 个运维 SOP 技能并挂载到 agent {}",
        agent_id
    );
}

#[tokio::test]
async fn skills_empty_list_mounts_no_tool() {
    // tool-skills-list 为空 → build_skill_tools 返回空,装配链路不挂载 Skill 工具
    // (yml 中无 tool-skills-list 时等价此路径,装配仍应成功)
    let tools = build_skill_tools(Arc::new(Vec::new()));
    assert!(tools.is_empty());
}

/// 目录约定:agent/skills/{app-name}/common 为全局技能;
/// {app-name}/{agent-name} 为该 agent 隔离技能,agent 级显式列出 common + 自身
#[test]
fn agent_level_skills_add_own_folder_on_top_of_common() {
    let config = load_yml("ssh-agent.yml");
    let service = DefaultToolSkillsCreateService::new(SkillLoaderConfig::new(resources_dir()));

    // module 级 = 全局 common(5 个只读诊断技能)
    let module_skills = service.build_skills(&config.module.chat_model.tool_skills_list);
    assert_eq!(module_skills.len(), 5, "module 级 common 应加载 5 个全局技能");

    // sshChangeAgent 显式列出 common + 自身目录 → 5 + 2 = 7
    let change_agent = config
        .module
        .agents
        .iter()
        .find(|a| a.name == "sshChangeAgent")
        .expect("ssh-agent.yml 应包含 sshChangeAgent");
    let change_skills = service.build_skills(&change_agent.tool_skills_list);
    assert_eq!(change_skills.len(), 7, "common(5) + 自身隔离目录(2) 应加载 7 个技能");
    let names: Vec<&str> = change_skills.iter().map(|s| s.name.as_str()).collect();
    for expected in ["disk-cleanup", "change-safety-checklist"] {
        assert!(names.contains(&expected), "sshChangeAgent 应含隔离技能 {expected}");
    }
    for expected in ["ssh-diagnosis", "linux-health-check"] {
        assert!(names.contains(&expected), "sshChangeAgent 应仍可见全局技能 {expected}");
    }

    // 未单独配置的 agent 继承 module 级 common
    let diagnosis_agent = config
        .module
        .agents
        .iter()
        .find(|a| a.name == "sshDiagnosisAgent")
        .expect("ssh-agent.yml 应包含 sshDiagnosisAgent");
    assert!(
        diagnosis_agent.tool_skills_list.is_empty(),
        "sshDiagnosisAgent 未单独配置,应共享 module 级 common"
    );
}

/// 覆盖语义回归:sshFileAgent 仅挂自身隔离目录(不列 common),
/// 应加载恰 3 个文件写入技能且不含任何 common 诊断技能
#[test]
fn file_agent_skills_isolated_to_own_folder() {
    let config = load_yml("ssh-agent.yml");
    let service = DefaultToolSkillsCreateService::new(SkillLoaderConfig::new(resources_dir()));

    let file_agent = config
        .module
        .agents
        .iter()
        .find(|a| a.name == "sshFileAgent")
        .expect("ssh-agent.yml 应包含 sshFileAgent");
    let file_skills = service.build_skills(&file_agent.tool_skills_list);
    assert_eq!(
        file_skills.len(),
        3,
        "sshFileAgent 仅挂自身目录,应加载 3 个隔离技能(纯隔离,不继承 common)"
    );
    let names: Vec<&str> = file_skills.iter().map(|s| s.name.as_str()).collect();
    for expected in [
        "file-write-sop",
        "config-file-edit",
        "file-write-safety-checklist",
    ] {
        assert!(names.contains(&expected), "sshFileAgent 应含隔离技能 {expected}");
    }
    for unexpected in ["ssh-diagnosis", "linux-health-check", "disk-cleanup"] {
        assert!(
            !names.contains(&unexpected),
            "sshFileAgent 为纯隔离挂载,不应包含 common 技能 {unexpected}"
        );
    }
}
