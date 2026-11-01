//! file_guard — AI 文件写入拦截校验(File Guard)
//!
//! 对 AI 工具通道(writeFile / editFile / appendFile)下发的文件写操作在执行前做
//! 危险路径判定,三级策略与 [`CommandGuard`] 完全一致:
//!
//! | 模式 | 行为 | 来源 |
//! |---|---|---|
//! | `ConfirmAll` | 全量人工审查:所有写操作均需确认 | 前端 UI 选择 |
//! | `Rules` | 命中危险路径规则的写操作需确认,其余直接放行(缺省) | 前端 UI 选择 |
//! | `AllowAll` | 全部放行,不拦截 | 前端 UI 选择 |
//!
//! - **模式**复用 [`GuardMode`]/[`GuardModeStore`](super::command_guard):前端选择随
//!   chat 请求上传,服务端按 chat sessionId 暂存;工具执行时读取,缺失按 `Rules`。
//! - **规则**由后端配置:代码内置默认正则([`DEFAULT_RULES`]),可经
//!   `infrastructure/resources/rule_config/file_guard.yml` 整体覆盖(提供即替换内置)。
//!
//! 仅拦截 AI 工具通道的写操作(readFile 只读不过守卫),不触碰 HTTP 文件管理链路
//! 与用户在前端资源管理器的手动操作。

use std::path::Path;

use regex::RegexBuilder;
use serde::Deserialize;

use super::command_guard::{GuardMode, GuardVerdict};

/// 内置默认危险路径规则(name, regex),大小写不敏感,对路径字符串匹配
///
/// yml 未提供 rules 时使用;yml 显式提供 rules 时整体替换(不合并)。
pub const DEFAULT_RULES: &[(&str, &str)] = &[
    ("系统账号文件", r"(^|/)etc/passwd$"),
    ("密码影子文件", r"(^|/)etc/shadow$"),
    ("sudo 提权配置", r"(^|/)etc/sudoers(\.d/|$)"),
    ("开机挂载表", r"(^|/)etc/fstab$"),
    ("内核与启动目录", r"(^|/)boot/"),
    ("设备文件目录", r"(^|/)dev/"),
    ("内核伪文件系统", r"(^|/)(proc|sys)/"),
    ("SSH 密钥与配置", r"(^|/)\.ssh/"),
];

/// 单条危险路径规则:名称 + 预编译正则(大小写不敏感)
#[derive(Debug, Clone)]
pub struct DangerPathRule {
    /// 规则名称(命中时作为确认理由展示给用户)
    pub name: String,
    pattern: regex::Regex,
}

impl DangerPathRule {
    /// 由 name + pattern 构造;正则编译失败返回 Err
    pub fn new(name: impl Into<String>, pattern: &str) -> anyhow::Result<Self> {
        let re = RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .map_err(|e| anyhow::anyhow!("危险路径规则正则编译失败: pattern={pattern}, err={e}"))?;
        Ok(Self {
            name: name.into(),
            pattern: re,
        })
    }

    /// 路径字符串是否命中本规则
    pub fn matches(&self, path: &str) -> bool {
        self.pattern.is_match(path)
    }
}

/// 文件写入守卫:持有规则集合(启动时加载一次,Arc 共享进工具闭包)
///
/// 注意:mode 不在此结构内 —— 模式随每次 chat 请求上传,按 sessionId 暂存于
/// [`GuardModeStore`](super::command_guard::GuardModeStore),工具执行时读取。
pub struct FileGuard {
    rules: Vec<DangerPathRule>,
}

impl FileGuard {
    /// 内置默认规则构造
    pub fn with_builtin_rules() -> anyhow::Result<Self> {
        Self::from_rules(DEFAULT_RULES.iter().map(|(n, p)| (*n, *p)))
    }

    /// 由 (name, pattern) 列表构造;单条正则编译失败整体返回 Err
    pub fn from_rules<'a>(rules: impl Iterator<Item = (&'a str, &'a str)>) -> anyhow::Result<Self> {
        let rules: anyhow::Result<Vec<DangerPathRule>> = rules
            .map(|(name, pattern)| DangerPathRule::new(name, pattern))
            .collect();
        Ok(Self { rules: rules? })
    }

    /// 从 yml 文件加载
    ///
    /// 覆盖语义(与 CommandGuard 一致):
    /// - 文件不存在 → Err(由调用方回落内置默认)
    /// - `rules` 显式提供 → **整体替换**内置默认
    /// - `rules` 省略/缺省 → 回落内置默认
    /// - 解析失败 / 正则编译失败 → Err(由调用方回落内置默认 + error 日志)
    pub fn load_from_yml(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("读取 file_guard.yml 失败: {}, err={e}", path.display()))?;
        let config: FileGuardConfig = serde_yaml::from_str(&text)
            .map_err(|e| anyhow::anyhow!("解析 file_guard.yml 失败: err={e}"))?;
        match config.rules {
            Some(rules) if !rules.is_empty() => Self::from_rules(
                rules.iter().map(|r| (r.name.as_str(), r.pattern.as_str())),
            ),
            _ => Self::with_builtin_rules(),
        }
    }

    /// 规则条数(启动日志用)
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// 按模式对写操作目标路径做危险判定
    ///
    /// 规则模式对规范化后的路径字符串做大小写不敏感匹配。
    pub fn check(&self, mode: GuardMode, path: &str) -> GuardVerdict {
        match mode {
            GuardMode::AllowAll => GuardVerdict::Allow,
            GuardMode::ConfirmAll => GuardVerdict::Confirm {
                reason: "全量审查模式：所有文件写操作均需人工确认".to_string(),
            },
            GuardMode::Rules => match self.rules.iter().find(|r| r.matches(path)) {
                Some(rule) => GuardVerdict::Confirm {
                    reason: format!("命中危险规则：{}", rule.name),
                },
                None => GuardVerdict::Allow,
            },
        }
    }
}

/// file_guard.yml 结构(无 mode 字段 —— 模式由前端选择并随请求上传,与命令守卫共用)
#[derive(Debug, Deserialize)]
pub struct FileGuardConfig {
    /// 危险路径规则列表;提供时整体替换内置默认,省略则回落内置
    #[serde(default)]
    pub rules: Option<Vec<DangerPathRuleConfig>>,
}

/// yml 单条规则配置
#[derive(Debug, Deserialize)]
pub struct DangerPathRuleConfig {
    pub name: String,
    pub pattern: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> FileGuard {
        FileGuard::with_builtin_rules().expect("内置默认规则应可编译")
    }

    #[test]
    fn allow_all_mode_always_allows() {
        assert!(matches!(
            guard().check(GuardMode::AllowAll, "/etc/passwd"),
            GuardVerdict::Allow
        ));
    }

    #[test]
    fn confirm_all_mode_always_confirms() {
        let v = guard().check(GuardMode::ConfirmAll, "/tmp/demo.txt");
        match v {
            GuardVerdict::Confirm { reason } => assert!(reason.contains("全量审查")),
            GuardVerdict::Allow => panic!("confirm_all 应拦截"),
        }
    }

    #[test]
    fn rules_mode_hits_sensitive_paths() {
        for path in [
            "/etc/passwd",
            "/etc/shadow",
            "/etc/sudoers",
            "/etc/sudoers.d/demo",
            "/etc/fstab",
            "/boot/grub/grub.cfg",
            "/dev/sda",
            "/proc/sys/kernel/hostname",
            "/sys/kernel/tuning",
            "/home/u/.ssh/authorized_keys",
        ] {
            assert!(
                matches!(guard().check(GuardMode::Rules, path), GuardVerdict::Confirm { .. }),
                "路径应命中: {path}"
            );
        }
    }

    #[test]
    fn rules_mode_allows_safe_paths() {
        for path in [
            "/tmp/demo/hello.txt",
            "/etc/nginx/nginx.conf",
            "/home/user/app.conf",
            "/var/log/myapp.log",
            "/opt/app/config.yml",
        ] {
            assert!(
                matches!(guard().check(GuardMode::Rules, path), GuardVerdict::Allow),
                "路径应放行: {path}"
            );
        }
    }

    #[test]
    fn rules_mode_matches_suffix_path_without_leading_slash() {
        // 相对/裸路径(etc/passwd 无前导斜杠)同样命中,防相对路径绕过
        assert!(matches!(
            guard().check(GuardMode::Rules, "etc/passwd"),
            GuardVerdict::Confirm { .. }
        ));
        // .ssh 目录任意层级命中
        assert!(matches!(
            guard().check(GuardMode::Rules, "/root/.ssh/id_rsa"),
            GuardVerdict::Confirm { .. }
        ));
    }

    #[test]
    fn rules_mode_case_insensitive() {
        assert!(matches!(
            guard().check(GuardMode::Rules, "/ETC/PASSWD"),
            GuardVerdict::Confirm { .. }
        ));
    }

    #[test]
    fn reason_contains_rule_name() {
        match guard().check(GuardMode::Rules, "/etc/passwd") {
            GuardVerdict::Confirm { reason } => assert!(reason.contains("系统账号文件")),
            GuardVerdict::Allow => panic!("/etc/passwd 应命中"),
        }
    }

    #[test]
    fn yml_rules_replace_builtin() {
        let yml = r#"
rules:
  - name: 自定义目录
    pattern: '^/data/critical/'
"#;
        let config: FileGuardConfig = serde_yaml::from_str(yml).unwrap();
        let rules = config.rules.unwrap();
        assert_eq!(rules.len(), 1);
        let guard = FileGuard::from_rules(
            rules.iter().map(|r| (r.name.as_str(), r.pattern.as_str())),
        )
        .unwrap();
        assert!(matches!(
            guard.check(GuardMode::Rules, "/data/critical/x.conf"),
            GuardVerdict::Confirm { .. }
        ));
        // 内置默认规则不再生效
        assert!(matches!(
            guard.check(GuardMode::Rules, "/etc/passwd"),
            GuardVerdict::Allow
        ));
    }

    #[test]
    fn yml_without_rules_falls_back_to_builtin() {
        let yml = "# 空配置\n";
        let config: FileGuardConfig = serde_yaml::from_str(yml).unwrap();
        assert!(config.rules.is_none());
    }

    #[test]
    fn bad_regex_returns_err() {
        assert!(DangerPathRule::new("坏正则", "(unclosed").is_err());
        assert!(FileGuard::from_rules(std::iter::once(("x", "(unclosed"))).is_err());
    }
}
