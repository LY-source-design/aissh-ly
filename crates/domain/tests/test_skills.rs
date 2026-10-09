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
    //    从 resources/agent/skills 加载出 ssh-diagnosis 技能
    let skills_service =
        DefaultToolSkillsCreateService::new(SkillLoaderConfig::new(resources_dir()));
    let skills = skills_service.build_skills(&tool_skills_list);
    assert_eq!(skills.len(), 1, "resources/agent/skills 应加载出 1 个技能");
    assert_eq!(skills[0].name, "ssh-diagnosis");
    assert!(
        skills[0].description.contains("SSH"),
        "技能描述应来自 frontmatter, 实际: {}",
        skills[0].description
    );
    assert!(skills[0].body.contains("ping"));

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
        "Skills 装配链路验证通过: 加载 1 个技能(ssh-diagnosis)并挂载到 agent {}",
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
