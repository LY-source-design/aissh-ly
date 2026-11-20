// matter/skills/loader — ToolSkillsCreateService：按 yml 清单加载技能
// 对应 Java 端 matter/skills/impl/DefaultToolSkillsCreateService.java：
//   逐个 ToolSkills 调用 addSkillsDirectory(path) / addSkillsResource(ClassPathResource)
//
// Rust 端差异：
//   directory — std::fs 扫描目录，每个子目录视为一个技能（需含 SKILL.md）
//   resource  — Java classpath 的 Rust 替代：基于注入的 SkillLoaderConfig.resource_base 解析
// 加载是本地文件 IO（同步安全），与 MCP 的 async 网络初始化不同，直接在装配责任链中调用。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;
use tracing::warn;

use crate::agent::model::valobj::agent_config::ToolSkills;

use super::model::Skill;

/// 技能清单文件名（每个技能目录下固定约定）
const SKILL_FILE_NAME: &str = "SKILL.md";

/// Skills 加载路径配置（供 ArmoryFactory 持有、app 层注入）
#[derive(Debug, Clone)]
pub struct SkillLoaderConfig {
    /// type=resource 的根目录（Java classpath 的 Rust 替代），默认当前目录
    pub resource_base: PathBuf,
}

impl Default for SkillLoaderConfig {
    fn default() -> Self {
        Self {
            resource_base: PathBuf::from("."),
        }
    }
}

impl SkillLoaderConfig {
    pub fn new(resource_base: impl Into<PathBuf>) -> Self {
        Self {
            resource_base: resource_base.into(),
        }
    }
}

/// 对应 Java 端 ToolSkillsCreateService.java
pub trait ToolSkillsCreateService {
    /// 按 yml 清单装配全部技能
    ///
    /// 单个配置 / 单个技能加载失败只打 warn 跳过，不影响其余能力
    /// （与 ArmoryService 中 MCP 失败处理风格一致）。
    fn build_skills(&self, tool_skills_list: &[ToolSkills]) -> Vec<Skill>;
}

/// 对应 Java 端 DefaultToolSkillsCreateService
pub struct DefaultToolSkillsCreateService {
    config: SkillLoaderConfig,
}

impl DefaultToolSkillsCreateService {
    pub fn new(config: SkillLoaderConfig) -> Self {
        Self { config }
    }

    /// 解析单个 ToolSkills 配置
    fn load_skills(&self, tool_skills: &ToolSkills) -> Result<Vec<Skill>> {
        match tool_skills.r#type.as_str() {
            // Java: addSkillsResource(new ClassPathResource(path))
            "resource" => {
                let base = self.config.resource_base.join(&tool_skills.path);
                load_skills_from_directory(&base)
                    .with_context(|| {
                        format!(
                            "加载 resource skills 失败: resource_base={}, path={}",
                            self.config.resource_base.display(),
                            tool_skills.path
                        )
                    })
            }
            // directory 及其他值一律按文件系统目录处理（Java addSkillsDirectory）
            _ => load_skills_from_directory(Path::new(&tool_skills.path))
                .with_context(|| format!("加载 directory skills 失败: {}", tool_skills.path)),
        }
    }
}

impl ToolSkillsCreateService for DefaultToolSkillsCreateService {
    fn build_skills(&self, tool_skills_list: &[ToolSkills]) -> Vec<Skill> {
        if tool_skills_list.is_empty() {
            return Vec::new();
        }

        let mut skills = Vec::new();
        for tool_skills in tool_skills_list {
            match self.load_skills(tool_skills) {
                Ok(loaded) => skills.extend(loaded),
                Err(e) => warn!(
                    "skills: 加载配置(type={}, path={})失败: {e:#}",
                    tool_skills.r#type, tool_skills.path
                ),
            }
        }

        tracing::info!("skills: 共加载 {} 个技能", skills.len());
        skills
    }
}

/// 扫描技能目录：每个子目录是一个技能，需包含 SKILL.md
fn load_skills_from_directory(dir: &Path) -> Result<Vec<Skill>> {
    let mut skills = Vec::new();

    let entries =
        std::fs::read_dir(dir).with_context(|| format!("读取 skills 目录失败: {}", dir.display()))?;

    for entry in entries {
        let entry =
            entry.with_context(|| format!("遍历 skills 目录失败: {}", dir.display()))?;

        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let skill_file = path.join(SKILL_FILE_NAME);
        if !skill_file.is_file() {
            warn!("skills: 目录 {} 缺少 {},跳过", path.display(), SKILL_FILE_NAME);
            continue;
        }

        match parse_skill_file(&skill_file, &path) {
            Ok(skill) => skills.push(skill),
            Err(e) => warn!("skills: 解析 {} 失败: {e:#},跳过", skill_file.display()),
        }
    }

    Ok(skills)
}

/// SKILL.md frontmatter（仅关心 name/description，缺失时回退）
#[derive(Debug, Default, Deserialize)]
struct SkillFrontmatter {
    name: Option<String>,
    description: Option<String>,
}

/// 解析单个 SKILL.md：frontmatter（name/description）+ 正文
fn parse_skill_file(skill_file: &Path, skill_dir: &Path) -> Result<Skill> {
    let content = std::fs::read_to_string(skill_file)
        .with_context(|| format!("读取 {} 失败", skill_file.display()))?;

    let fallback_name = skill_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown-skill".to_string());

    let trimmed = content.trim_start();
    let Some(rest) = trimmed.strip_prefix("---") else {
        // 无 frontmatter：全文即正文
        return Ok(Skill {
            name: fallback_name,
            description: fallback_description(&content),
            body: content,
            root_dir: skill_dir.to_path_buf(),
        });
    };

    // frontmatter：起始 --- 行与下一个独立 --- 行之间；按行扫描并累计字节偏移
    let mut frontmatter_lines = Vec::new();
    let mut consumed = 0usize;
    let mut closed = false;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            closed = true;
            consumed += line.len();
            break;
        }
        frontmatter_lines.push(line.trim_end_matches(['\r', '\n']));
        consumed += line.len();
    }

    if !closed {
        // frontmatter 未闭合：容错，全文作为正文
        return Ok(Skill {
            name: fallback_name,
            description: fallback_description(&content),
            body: content,
            root_dir: skill_dir.to_path_buf(),
        });
    }

    let body = rest[consumed..].trim_start_matches(['\n', '\r']).to_string();

    let frontmatter = {
        let raw = frontmatter_lines.join("\n");
        if raw.trim().is_empty() {
            SkillFrontmatter::default()
        } else {
            match serde_yaml::from_str::<SkillFrontmatter>(&raw) {
                Ok(fm) => fm,
                Err(e) => {
                    warn!("skills: {} frontmatter 解析失败: {e}", skill_file.display());
                    SkillFrontmatter::default()
                }
            }
        }
    };

    let name = frontmatter
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_name);
    let description = frontmatter
        .description
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback_description(&body));

    Ok(Skill {
        name,
        description,
        body,
        root_dir: skill_dir.to_path_buf(),
    })
}

/// 无 description 时回退：正文首个非空行（去掉 markdown 标题符号）截断展示
fn fallback_description(body: &str) -> String {
    let line = body
        .lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    truncate(&line, 120)
}

/// 按字符数截断（防 UTF-8 边界 panic）
fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skills_config(r#type: &str, path: &str) -> ToolSkills {
        ToolSkills {
            r#type: r#type.to_string(),
            path: path.to_string(),
        }
    }

    /// 在临时目录下构造一个技能目录
    fn make_skill_dir(root: &Path, dir_name: &str, skill_md: &str) {
        let skill_dir = root.join(dir_name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), skill_md).unwrap();
    }

    #[test]
    fn parse_skill_md_with_frontmatter() {
        let tmp = tempdir_for_test("with_fm");
        let skill_dir = tmp.join("ssh-diagnosis");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: ssh-diagnosis\ndescription: SSH 连通性诊断\n---\n\n# 诊断步骤\n1. ping\n2. telnet 22\n",
        )
        .unwrap();

        let skill = parse_skill_file(&skill_dir.join("SKILL.md"), &skill_dir).unwrap();
        assert_eq!(skill.name, "ssh-diagnosis");
        assert_eq!(skill.description, "SSH 连通性诊断");
        assert_eq!(skill.body, "# 诊断步骤\n1. ping\n2. telnet 22\n");
        assert_eq!(skill.root_dir, skill_dir);

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn parse_skill_md_without_frontmatter_falls_back() {
        let tmp = tempdir_for_test("no_fm");
        let skill_dir = tmp.join("plain-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "# 无 frontmatter 技能\n\n正文内容\n",
        )
        .unwrap();

        let skill = parse_skill_file(&skill_dir.join("SKILL.md"), &skill_dir).unwrap();
        assert_eq!(skill.name, "plain-skill");
        assert_eq!(skill.description, "无 frontmatter 技能");
        assert_eq!(skill.body, "# 无 frontmatter 技能\n\n正文内容\n");

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn parse_skill_md_missing_fields_uses_fallbacks() {
        let tmp = tempdir_for_test("partial_fm");
        let skill_dir = tmp.join("only-name-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: only-name-skill\n---\n\n# 标题即描述\n",
        )
        .unwrap();

        let skill = parse_skill_file(&skill_dir.join("SKILL.md"), &skill_dir).unwrap();
        assert_eq!(skill.name, "only-name-skill");
        assert_eq!(skill.description, "标题即描述");

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn build_skills_from_directory_skips_bad_entries() {
        let tmp = tempdir_for_test("load_dir");
        make_skill_dir(&tmp, "good-skill", "---\nname: good-skill\ndescription: 好技能\n---\n\nbody\n");
        make_skill_dir(&tmp, "empty-fm", "no frontmatter\n");
        // 缺少 SKILL.md 的目录应被跳过
        std::fs::create_dir_all(tmp.join("no-skill-md")).unwrap();
        // 顶层散落文件应被跳过
        std::fs::write(tmp.join("README.md"), "not a skill").unwrap();

        let service = DefaultToolSkillsCreateService::new(SkillLoaderConfig::default());
        let skills =
            service.build_skills(&[skills_config("directory", tmp.to_str().unwrap())]);

        assert_eq!(skills.len(), 2);
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"good-skill"));
        assert!(names.contains(&"empty-fm"));

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn build_skills_resource_resolves_against_base() {
        let tmp = tempdir_for_test("load_resource");
        let resource_root = tmp.join("resources");
        make_skill_dir(
            &resource_root.join("agent/skills"),
            "resource-skill",
            "---\nname: resource-skill\ndescription: 资源技能\n---\n\nbody\n",
        );

        let config = SkillLoaderConfig::new(resource_root.to_str().unwrap());
        let service = DefaultToolSkillsCreateService::new(config);
        let skills =
            service.build_skills(&[skills_config("resource", "agent/skills")]);

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "resource-skill");

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn build_skills_empty_config_returns_empty() {
        let service = DefaultToolSkillsCreateService::new(SkillLoaderConfig::default());
        assert!(service.build_skills(&[]).is_empty());
    }

    #[test]
    fn build_skills_missing_directory_warns_and_skips() {
        let service = DefaultToolSkillsCreateService::new(SkillLoaderConfig::default());
        let skills = service.build_skills(&[skills_config(
            "directory",
            "./definitely-not-exist-skills-dir",
        )]);
        assert!(skills.is_empty());
    }

    /// 测试用临时目录（target/tmp/skills_tests/<name>），避免引入 dev-dependencies
    fn tempdir_for_test(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("aissh_skills_tests")
            .join(name);
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
