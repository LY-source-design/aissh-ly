//! command_guard — AI 命令拦截校验(Command Guard)
//!
//! 对 AI 工具通道(sshExecute)下发的 SSH 命令在执行前做危险判定,三级策略:
//!
//! | 模式 | 行为 | 来源 |
//! |---|---|---|
//! | `ConfirmAll` | 全量人工审查:所有命令均需确认 | 前端 UI 选择 |
//! | `Rules` | 命中危险正则的命令需确认,其余直接放行(缺省) | 前端 UI 选择 |
//! | `AllowAll` | 全部放行,不拦截 | 前端 UI 选择 |
//!
//! - **模式**由前端选择并经 chat 请求上传,服务端按 chat sessionId 暂存于
//!   [`GuardModeStore`](内存、覆盖写、不落库);工具执行时读取,缺失按 `Rules`。
//! - **规则**由后端配置:代码内置默认正则([`DEFAULT_RULES`]),可经
//!   `infrastructure/resources/rule_config/command_guard.yml` 整体覆盖(提供即替换内置)。
//!
//! 仅拦截 AI 工具通道,不触碰 HTTP exec/exec_channel/write 与用户终端手动输入。

use std::collections::HashMap;
use std::str::FromStr;

use parking_lot::Mutex;
use regex::RegexBuilder;
use serde::Deserialize;

/// 内置默认危险规则(name, regex),大小写不敏感
///
/// yml 未提供 rules 时使用;yml 显式提供 rules 时整体替换(不合并)。
pub const DEFAULT_RULES: &[(&str, &str)] = &[
    ("删除根目录", r"\brm\s+(-[a-zA-Z]+\s+)*/(\*|\s|$)"),
    ("直接写块设备", r"\bof=/dev/(sd|hd|nvme|vd|xvd)[a-z0-9]*"),
    ("重定向写块设备", r">\s*/dev/(sd|hd|nvme|vd|xvd)[a-z0-9]*"),
    ("格式化文件系统", r"\bmkfs(\.\w+)?\b"),
    ("关机/重启", r"\b(shutdown|poweroff|halt|reboot)\b"),
    ("Fork 炸弹", r":\(\)\s*\{\s*:\|:&\s*\}\s*;\s*:"),
    ("递归放开根目录权限", r"\bchmod\s+(-[a-zA-Z]+\s+)*(777|a\+rwx)\s+/(\*|\s|$)"),
    ("远程脚本管道执行", r"\b(curl|wget)\b[^|;&]*\|\s*(sudo\s+)?(ba|z|fi)?sh\b"),
];

/// 命令拦截模式(前端选择,随 chat 请求上传)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardMode {
    /// 全量审查:所有命令均需人工确认
    ConfirmAll,
    /// 规则审查:命中危险正则的命令需确认,其余放行(缺省)
    Rules,
    /// 全部放行:不拦截
    AllowAll,
}

impl GuardMode {
    /// 序列化值(前端徽标展示 / 协议回传)
    pub fn as_str(&self) -> &'static str {
        match self {
            GuardMode::ConfirmAll => "confirm_all",
            GuardMode::Rules => "rules",
            GuardMode::AllowAll => "allow_all",
        }
    }
}

impl FromStr for GuardMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "confirm_all" => Ok(GuardMode::ConfirmAll),
            "rules" => Ok(GuardMode::Rules),
            "allow_all" => Ok(GuardMode::AllowAll),
            other => Err(format!(
                "非法 guardMode: {other}(合法值 confirm_all/rules/allow_all)"
            )),
        }
    }
}

/// 单条危险规则:名称 + 预编译正则(大小写不敏感)
#[derive(Debug, Clone)]
pub struct DangerRule {
    /// 规则名称(命中时作为确认理由展示给用户)
    pub name: String,
    pattern: regex::Regex,
}

impl DangerRule {
    /// 由 name + pattern 构造;正则编译失败返回 Err
    pub fn new(name: impl Into<String>, pattern: &str) -> anyhow::Result<Self> {
        let re = RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .map_err(|e| anyhow::anyhow!("危险规则正则编译失败: pattern={pattern}, err={e}"))?;
        Ok(Self {
            name: name.into(),
            pattern: re,
        })
    }

    /// 整串命令文本是否命中本规则
    pub fn matches(&self, command: &str) -> bool {
        self.pattern.is_match(command)
    }
}

/// 命令守卫:持有规则集合(启动时加载一次,Arc 共享进工具闭包)
///
/// 注意:mode 不在此结构内 —— 模式随每次 chat 请求上传,按 sessionId 暂存于
/// [`GuardModeStore`],工具执行时读取。
pub struct CommandGuard {
    rules: Vec<DangerRule>,
}

/// 守卫判定结果
pub enum GuardVerdict {
    /// 直接放行
    Allow,
    /// 需人工确认(reason 展示给用户)
    Confirm { reason: String },
}

impl CommandGuard {
    /// 内置默认规则构造
    pub fn with_builtin_rules() -> anyhow::Result<Self> {
        Self::from_rules(DEFAULT_RULES.iter().map(|(n, p)| (*n, *p)))
    }

    /// 由 (name, pattern) 列表构造;单条正则编译失败整体返回 Err
    pub fn from_rules<'a>(rules: impl Iterator<Item = (&'a str, &'a str)>) -> anyhow::Result<Self> {
        let rules: anyhow::Result<Vec<DangerRule>> = rules
            .map(|(name, pattern)| DangerRule::new(name, pattern))
            .collect();
        Ok(Self { rules: rules? })
    }

    /// 从 yml 文件加载
    ///
    /// 覆盖语义:
    /// - 文件不存在 → Err(由调用方回落内置默认)
    /// - `rules` 显式提供 → **整体替换**内置默认
    /// - `rules` 省略/缺省 → 回落内置默认
    /// - 解析失败 / 正则编译失败 → Err(由调用方回落内置默认 + error 日志)
    pub fn load_from_yml(path: &std::path::Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("读取 command_guard.yml 失败: {}, err={e}", path.display()))?;
        let config: CommandGuardConfig = serde_yaml::from_str(&text)
            .map_err(|e| anyhow::anyhow!("解析 command_guard.yml 失败: err={e}"))?;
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

    /// 按模式对命令做危险判定
    ///
    /// 规则模式对整串命令文本做大小写不敏感匹配(含 `;`/`&&`/管道组合场景)。
    pub fn check(&self, mode: GuardMode, command: &str) -> GuardVerdict {
        match mode {
            GuardMode::AllowAll => GuardVerdict::Allow,
            GuardMode::ConfirmAll => GuardVerdict::Confirm {
                reason: "全量审查模式：所有命令均需人工确认".to_string(),
            },
            GuardMode::Rules => match self.rules.iter().find(|r| r.matches(command)) {
                Some(rule) => GuardVerdict::Confirm {
                    reason: format!("命中危险规则：{}", rule.name),
                },
                None => GuardVerdict::Allow,
            },
        }
    }
}

/// command_guard.yml 结构(无 mode 字段 —— 模式由前端选择并随请求上传)
#[derive(Debug, Deserialize)]
pub struct CommandGuardConfig {
    /// 危险规则列表;提供时整体替换内置默认,省略则回落内置
    #[serde(default)]
    pub rules: Option<Vec<DangerRuleConfig>>,
}

/// yml 单条规则配置
#[derive(Debug, Deserialize)]
pub struct DangerRuleConfig {
    pub name: String,
    pub pattern: String,
}

/// 会话级拦截模式暂存:sessionId → GuardMode
///
/// 前端每次 chat 请求按 chat sessionId 覆盖写;sshExecute 工具执行时读取,
/// 缺失按缺省 `Rules`。纯内存、不淘汰(与会话数同阶),与
/// `SshTerminalService.session_cache` 现有风格一致。
#[derive(Default)]
pub struct GuardModeStore {
    modes: Mutex<HashMap<String, GuardMode>>,
}

impl GuardModeStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 写入/覆盖指定会话的拦截模式
    pub fn set(&self, session_id: impl Into<String>, mode: GuardMode) {
        self.modes.lock().insert(session_id.into(), mode);
    }

    /// 读取指定会话的拦截模式;未写入过返回 None(调用方按缺省 Rules 处理)
    pub fn get(&self, session_id: &str) -> Option<GuardMode> {
        self.modes.lock().get(session_id).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> CommandGuard {
        CommandGuard::with_builtin_rules().expect("内置默认规则应可编译")
    }

    #[test]
    fn allow_all_mode_always_allows() {
        assert!(matches!(
            guard().check(GuardMode::AllowAll, "rm -rf /"),
            GuardVerdict::Allow
        ));
    }

    #[test]
    fn confirm_all_mode_always_confirms() {
        let v = guard().check(GuardMode::ConfirmAll, "ls -l");
        match v {
            GuardVerdict::Confirm { reason } => assert!(reason.contains("全量审查")),
            GuardVerdict::Allow => panic!("confirm_all 应拦截"),
        }
    }

    #[test]
    fn rules_mode_hits_dangerous() {
        assert!(matches!(
            guard().check(GuardMode::Rules, "rm -rf /"),
            GuardVerdict::Confirm { .. }
        ));
        // 组合场景:分号拼接同样命中
        assert!(matches!(
            guard().check(GuardMode::Rules, "ls; rm -rf /"),
            GuardVerdict::Confirm { .. }
        ));
    }

    #[test]
    fn rules_mode_allows_safe() {
        assert!(matches!(
            guard().check(GuardMode::Rules, "ls -l"),
            GuardVerdict::Allow
        ));
        // 删除子目录路径(非根)不命中
        assert!(matches!(
            guard().check(GuardMode::Rules, "rm -rf /tmp/x"),
            GuardVerdict::Allow
        ));
    }

    #[test]
    fn rules_mode_case_insensitive() {
        assert!(matches!(
            guard().check(GuardMode::Rules, "RM -RF /"),
            GuardVerdict::Confirm { .. }
        ));
    }

    #[test]
    fn reason_contains_rule_name() {
        match guard().check(GuardMode::Rules, "mkfs.ext4 /dev/sda1") {
            GuardVerdict::Confirm { reason } => assert!(reason.contains("格式化文件系统")),
            GuardVerdict::Allow => panic!("mkfs 应命中"),
        }
    }

    #[test]
    fn guard_mode_from_str() {
        assert_eq!("confirm_all".parse::<GuardMode>().unwrap(), GuardMode::ConfirmAll);
        assert_eq!("rules".parse::<GuardMode>().unwrap(), GuardMode::Rules);
        assert_eq!("allow_all".parse::<GuardMode>().unwrap(), GuardMode::AllowAll);
        assert!("oops".parse::<GuardMode>().is_err());
        assert_eq!(GuardMode::Rules.as_str(), "rules");
    }

    #[test]
    fn yml_rules_replace_builtin() {
        let yml = r#"
rules:
  - name: 安装软件
    pattern: '\bapt(-get)?\s+install\b'
"#;
        let config: CommandGuardConfig = serde_yaml::from_str(yml).unwrap();
        let rules = config.rules.unwrap();
        assert_eq!(rules.len(), 1);
        let guard = CommandGuard::from_rules(
            rules.iter().map(|r| (r.name.as_str(), r.pattern.as_str())),
        )
        .unwrap();
        // 自定义规则命中即确认
        assert!(matches!(
            guard.check(GuardMode::Rules, "apt-get install nginx"),
            GuardVerdict::Confirm { .. }
        ));
        // 内置默认规则不再生效
        assert!(matches!(
            guard.check(GuardMode::Rules, "rm -rf /"),
            GuardVerdict::Allow
        ));
    }

    #[test]
    fn yml_without_rules_falls_back_to_builtin() {
        let yml = "# 空配置\n";
        let config: CommandGuardConfig = serde_yaml::from_str(yml).unwrap();
        assert!(config.rules.is_none());
    }

    #[test]
    fn bad_regex_returns_err() {
        assert!(DangerRule::new("坏正则", "(unclosed").is_err());
        assert!(CommandGuard::from_rules(std::iter::once(("x", "(unclosed"))).is_err());
    }

    #[test]
    fn guard_mode_store_set_get_overwrite() {
        let store = GuardModeStore::new();
        assert_eq!(store.get("s1"), None);
        store.set("s1", GuardMode::ConfirmAll);
        assert_eq!(store.get("s1"), Some(GuardMode::ConfirmAll));
        store.set("s1", GuardMode::AllowAll);
        assert_eq!(store.get("s1"), Some(GuardMode::AllowAll));
        // 不同会话互不干扰
        store.set("s2", GuardMode::Rules);
        assert_eq!(store.get("s1"), Some(GuardMode::AllowAll));
        assert_eq!(store.get("s2"), Some(GuardMode::Rules));
    }
}
