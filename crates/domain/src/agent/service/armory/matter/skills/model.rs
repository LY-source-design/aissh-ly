// matter/skills/model — 技能模型
// 对应 Java 端 SkillsTool 的 Skill 概念（<skill-dir>/SKILL.md：frontmatter + 正文）

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 单个技能（对应一个 `<skill-dir>/SKILL.md`）
///
/// 渐进披露两段式（对齐 Java SkillsTool）：
///   发现 — name + description（进入 Skill 工具描述，模型始终可见）
///   激活 — body（SKILL.md 正文，模型调用 Skill 工具时才返回）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    /// 技能名（frontmatter name，缺失时回退目录名）
    pub name: String,
    /// 技能描述（frontmatter description，缺失时回退正文首行）
    pub description: String,
    /// SKILL.md 正文（frontmatter 之后的完整 markdown，激活时返回给模型）
    pub body: String,
    /// 技能目录（附属文件 references/、scripts/ 的根；二期读取附属文件时使用）
    pub root_dir: PathBuf,
}
