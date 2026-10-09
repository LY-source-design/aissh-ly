//! matter/skills — Skills 技能书：yml 清单 → 技能加载 → rig 动态工具
//!
//! 对应 Java 端 matter/skills/:
//!   ToolSkillsCreateService.java                     → loader.rs (ToolSkillsCreateService trait)
//!   impl/DefaultToolSkillsCreateService.java         → loader.rs (DefaultToolSkillsCreateService)
//!   SkillsTool(spring-ai-community agent tools)      → tool.rs (build_skill_tools)
//!
//! 渐进披露语义（对齐 SkillsTool）：
//!   发现 — Skill 工具描述中列出全部技能 name + description
//!   激活 — 模型传入 skill_name，返回 SKILL.md 全文
//!
//! 路径差异：Java `resource` 走 classpath；Rust 无 classpath，改为基于
//! SkillLoaderConfig.resource_base 解析（由 ArmoryFactory 持有、app 层注入）。

pub mod loader;
pub mod model;
pub mod tool;

pub use loader::{
    DefaultToolSkillsCreateService, SkillLoaderConfig, ToolSkillsCreateService,
};
pub use model::Skill;
pub use tool::{build_skill_tools, SKILL_TOOL_NAME};
