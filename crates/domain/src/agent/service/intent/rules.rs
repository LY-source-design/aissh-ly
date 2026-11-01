//! intent/rules — 规则意图分类器（第 1 层，< 1ms）
//!
//! 对标 walissh-server（Java）`RuleIntentClassifier`：
//! 关键词命中 0.5+(hits-1)*0.1（≤0.7）+ 正则命中 +0.2 + 上下文加权 +0.1；
//! ≥2 个意图 ≥0.5 判 COMPOUND；无命中返回 None（交 LLM）。
//!
//! 打分口径与 Java 逐条对齐：
//! - 关键词：对 `message.to_lowercase()` 做 contains（Java `lowerMsg::contains`）
//! - 正则：对**原消息** is_match（Java `Pattern.matches(".*"+p+".*", message)`）
//! - 上下文：recent_intents 含同意图 +0.1（Java 全窗口 anyMatch）

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;

use super::model::{
    IntentResult, IntentType, COMPOUND_MAX_CONFIDENCE, COMPOUND_THRESHOLD, CONTINUE_CONFIDENCE,
    INTENT_MISMATCH_MARKERS,
};

/// "继续"类关键词集合：命中后且去词剩余内容 ≤4 才视为纯 CONTINUE 指令
/// （对齐 Java `CONTINUE_KEYWORDS`）
const CONTINUE_KEYWORDS: &[&str] = &["继续", "continue", "接着", "往下", "go on"];

/// 服务名表：命中即写入 entities.service（对齐 Java `extractEntities`）
const SERVICE_NAMES: &[&str] = &[
    "nginx",
    "redis",
    "mysql",
    "postgres",
    "docker",
    "kafka",
    "rabbitmq",
    "elasticsearch",
    "tomcat",
    "spring",
];

/// 规则表：(意图 code, 关键词, 正则)，与 Java `RULES` 57-96 行逐条对齐
const RULES: &[(&str, &[&str], &[&str])] = &[
    (
        "DIAGNOSE",
        &[
            "挂了", "宕机", "down", "502", "503", "504", "OOM", "满", "过高", "异常", "报错", "告警",
            "超时", "timeout", "crash", "panic", "fatal",
        ],
        &[
            r"为什么.*(?:挂|报错|失败|不通)",
            r"排查.*问题",
            r"分析.*原因",
            r"(?:宕机|挂了|报错|超时|OOM|crash|panic)",
        ],
    ),
    (
        "CONFIGURE",
        &["配置", "config", "修改配置", "参数", "调整", "设置", "调优"],
        &[
            r"修改.*(?:conf|cfg|yml|properties|xml|json)",
            r"设置.*参数",
            r"(?:改|修改|调整|调优|设置).*(?:配置|参数|config)",
        ],
    ),
    (
        "DEPLOY",
        &["部署", "deploy", "发布", "回滚", "rollback", "上线", "更新版本", "重启服务"],
        &[r"(?:发布|部署).*版本", r"回滚.*版本"],
    ),
    (
        "MONITOR",
        &[
            "查看", "监控", "日志", "log", "cpu", "内存", "磁盘", "网络", "流量", "负载", "load", "使用率",
            "状态", "top", "htop", "free", "df",
        ],
        &[
            r"(?:看|查|check).*(?:状态|情况|使用率)",
            r"tail.*log",
            r"(?:top|htop|free|df)(?: |$)",
        ],
    ),
    (
        "SECURITY",
        &[
            "防火墙", "firewall", "iptables", "权限", "permission", "ssh", "密钥", "证书", "ssl", "tls",
            "安全", "漏洞", "CVE",
        ],
        &[r"(?:开放|关闭).*端口", r"配置.*(?:ssl|证书|密钥)"],
    ),
    (
        "BACKUP",
        &["备份", "backup", "恢复", "restore", "导出", "import", "迁移"],
        &[r"备份.*(?:数据库|文件|配置)", r"恢复.*数据"],
    ),
    (
        "EXPLAIN",
        &["什么意思", "怎么理解", "解释", "说明", "explain", "what is", "how to"],
        &[r"这个命令.*(?:意思|作用|用途)"],
    ),
    (
        "SEARCH",
        &[
            "找", "搜索", "grep", "find", "locate", "查找", "哪个进程", "哪个文件", "占用", "列出", "ls",
            "ps",
        ],
        &[
            r"(?:找|搜索).*(?:文件|进程|端口)",
            r"(?:占用|哪个).*(?:端口|进程|文件)",
            r"(?:grep|find|locate|ps|ls)(?: |$)",
        ],
    ),
];

/// 编译后的规则（正则惰性编译一次，跨调用复用）
struct CompiledRule {
    intent: IntentType,
    keywords: &'static [&'static str],
    patterns: Vec<Regex>,
}

fn compiled_rules() -> &'static Vec<CompiledRule> {
    static COMPILED: OnceLock<Vec<CompiledRule>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        RULES
            .iter()
            .map(|(code, keywords, patterns)| CompiledRule {
                intent: IntentType::from_code(code).expect("RULES 表意图 code 非法"),
                keywords,
                patterns: patterns
                    .iter()
                    .map(|p| Regex::new(p).expect("RULES 表正则非法"))
                    .collect(),
            })
            .collect()
    })
}

/// 规则意图分类器（无状态单例）
pub struct RuleIntentClassifier;

impl Default for RuleIntentClassifier {
    fn default() -> Self {
        Self
    }
}

impl RuleIntentClassifier {
    pub fn new() -> Self {
        Self
    }

    /// 规则分类主入口。
    ///
    /// 返回 None 表示规则层无意见（全部意图 0 分），交 LLM 分类；
    /// CONTINUE 短路判定（去掉继续类词后剩余 ≤4 字）优先于规则打分。
    pub fn classify(&self, message: &str, recent_intents: &[IntentType]) -> Option<IntentResult> {
        let lower_msg = message.to_lowercase();

        // ── CONTINUE 优先判定：消息本身即"继续"指令时短路 ──
        // 对齐 Java：无任务态时 conf=0.4；本实现裁剪任务态，固定 0.9 短路采信
        if Self::is_continue_directive(&lower_msg) {
            return Some(IntentResult::new(IntentType::Continue, CONTINUE_CONFIDENCE));
        }

        // ── 逐规则打分 ──
        let mut scored: Vec<(IntentType, f64)> = Vec::new();
        let mut entities_by_intent: HashMap<IntentType, HashMap<String, String>> = HashMap::new();
        for rule in compiled_rules() {
            let mut score = 0.0;

            // 关键词命中：0.5 + (hits-1)*0.1，封顶 0.7
            let hits = rule.keywords.iter().filter(|kw| lower_msg.contains(*kw)).count();
            if hits > 0 {
                score += (0.5 + (hits as f64 - 1.0) * 0.1).min(0.7);
            }

            // 正则命中：+0.2（对原消息匹配，对齐 Java）
            if rule.patterns.iter().any(|re| re.is_match(message)) {
                score += 0.2;
            }

            // 上下文加权：最近意图含同意图 +0.1
            if recent_intents.contains(&rule.intent) {
                score += 0.1;
            }

            score = score.min(1.0);
            if score > 0.0 {
                scored.push((rule.intent, score));
                entities_by_intent.insert(rule.intent, extract_entities(message));
            }
        }

        // 按得分降序（稳定排序：同分保持 RULES 声明序，对齐 Java stable sort）
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        if scored.is_empty() {
            return None;
        }

        // 复合意图检测：≥2 个意图达到阈值 → COMPOUND（候选=全部命中意图）
        let high_confidence_count = scored.iter().filter(|(_, s)| *s >= COMPOUND_THRESHOLD).count();
        if high_confidence_count >= 2 {
            let candidates: Vec<IntentType> = scored.iter().map(|(t, _)| *t).collect();
            let entities = entities_by_intent
                .get(&scored[0].0)
                .cloned()
                .unwrap_or_default();
            return Some(
                IntentResult::new(IntentType::Compound, COMPOUND_MAX_CONFIDENCE.min(scored[0].1))
                    .with_entities(entities)
                    .with_candidates(candidates),
            );
        }

        // 单一意图：主意图 + 候选（其余命中意图，降序）
        let (top_intent, top_score) = scored[0];
        let candidates: Vec<IntentType> = scored[1..].iter().map(|(t, _)| *t).collect();
        let entities = entities_by_intent.get(&top_intent).cloned().unwrap_or_default();
        Some(
            IntentResult::new(top_intent, top_score)
                .with_entities(entities)
                .with_candidates(candidates),
        )
    }

    /// 判断消息是否是一个纯"继续"指令（而非包含"继续"二字的其他指令）。
    ///
    /// 逐字对标 Java `isContinueDirective`（218-228 行）：
    /// 先删除全部继续类词、再删除标点，剩余字符数 >4 → false；
    /// 否则原消息含任一继续类词 → true。
    ///
    /// 已验证边界（Java 同口径）：
    /// - "继续" → 去词后空 → true
    /// - "继续部署" → 去「继续」后剩「部署」(2 字 ≤4) → true
    /// - "继续帮我部署 nginx 到生产环境" → 剩余超长 → false
    fn is_continue_directive(lower_msg: &str) -> bool {
        let mut stripped = lower_msg.to_string();
        for kw in CONTINUE_KEYWORDS {
            stripped = stripped.replace(kw, "");
        }
        stripped.retain(|c| !matches!(c, ' ' | ',' | '.' | '，' | '。' | '！' | '!' | '？' | '?'));
        if stripped.chars().count() > 4 {
            return false;
        }
        CONTINUE_KEYWORDS.iter().any(|kw| lower_msg.contains(kw))
    }

    /// 工具结果是否暗示当前意图走偏（服务/文件/命令不存在类错误）。
    /// 大小写不敏感 contains（对齐 Java `IntentService.looksLikeIntentMismatch` 标记集合）。
    pub fn looks_like_intent_mismatch(text: &str) -> bool {
        let lower = text.to_lowercase();
        INTENT_MISMATCH_MARKERS
            .iter()
            .any(|m| lower.contains(&m.to_lowercase()))
    }
}

/// 提取实体（服务名）。
/// 对齐 Java：服务名表顺序遍历 contains，全部命中写入同一 key（后者覆盖，即最后一个命中胜出）。
fn extract_entities(message: &str) -> HashMap<String, String> {
    let lower = message.to_lowercase();
    let mut entities = HashMap::new();
    for svc in SERVICE_NAMES {
        if lower.contains(svc) {
            entities.insert("service".to_string(), (*svc).to_string());
        }
    }
    entities
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnose_by_keyword_502() {
        let c = RuleIntentClassifier;
        let r = c.classify("nginx 502 了", &[]).expect("应命中规则");
        assert_eq!(r.intent, IntentType::Diagnose);
        assert!((r.confidence - 0.5).abs() < 1e-9, "conf={}", r.confidence);
    }

    #[test]
    fn monitor_by_keyword_and_regex() {
        let c = RuleIntentClassifier;
        let r = c.classify("帮我看下 cpu 使用率", &[]).expect("应命中规则");
        assert_eq!(r.intent, IntentType::Monitor);
        // "cpu"+"使用率" → 0.6，正则 "(?:看|查|check).*(?:状态|情况|使用率)" → 0.8
        assert!(r.confidence >= 0.8, "conf={}", r.confidence);
    }

    #[test]
    fn explain_by_keyword_and_regex() {
        let c = RuleIntentClassifier;
        let r = c.classify("这个命令什么意思", &[]).expect("应命中规则");
        assert_eq!(r.intent, IntentType::Explain);
        assert!((r.confidence - 0.7).abs() < 1e-9, "conf={}", r.confidence);
    }

    #[test]
    fn continue_directives_short_circuit() {
        let c = RuleIntentClassifier;
        for msg in ["继续", "continue", "接着", "接着往下", "请继续"] {
            let r = c.classify(msg, &[]).expect("应短路 CONTINUE");
            assert_eq!(r.intent, IntentType::Continue, "msg={msg}");
            assert!((r.confidence - CONTINUE_CONFIDENCE).abs() < 1e-9);
        }
    }

    #[test]
    fn continue_with_action_still_continue_by_java_logic() {
        // 逐字对标 Java：去「继续」后剩「部署」(2 字 ≤4) → Java 同样判 CONTINUE
        let c = RuleIntentClassifier;
        let r = c.classify("继续部署", &[]).expect("应短路 CONTINUE");
        assert_eq!(r.intent, IntentType::Continue);
    }

    #[test]
    fn continue_with_long_tail_not_continue() {
        let c = RuleIntentClassifier;
        let r = c.classify("继续帮我部署 nginx 到生产环境", &[]);
        match r {
            Some(r) => assert_ne!(r.intent, IntentType::Continue, "超长消息不应判 CONTINUE"),
            None => {} // 规则无命中，交 LLM，同样不是 CONTINUE
        }
    }

    #[test]
    fn compound_when_two_intents_high() {
        let c = RuleIntentClassifier;
        let r = c
            .classify("看下 nginx 502 是不是因为我刚改了 redis 配置", &[])
            .expect("应命中规则");
        assert_eq!(r.intent, IntentType::Compound);
        assert!(
            r.candidate_intents.contains(&IntentType::Diagnose)
                && r.candidate_intents.contains(&IntentType::Configure),
            "candidates={:?}",
            r.candidate_intents
        );
        assert!(!r.candidate_intents.contains(&IntentType::Compound));
    }

    #[test]
    fn no_hit_returns_none() {
        let c = RuleIntentClassifier;
        assert!(c.classify("今天天气怎么样哈哈哈", &[]).is_none());
    }

    #[test]
    fn extract_service_entity() {
        let c = RuleIntentClassifier;
        let r = c.classify("nginx 挂了", &[]).expect("应命中规则");
        assert_eq!(r.entities.get("service").map(String::as_str), Some("nginx"));
    }

    #[test]
    fn context_boost_adds_010() {
        let c = RuleIntentClassifier;
        // "日志" 单关键词 0.5；recent 含 MONITOR → +0.1 = 0.6
        let with_ctx = c.classify("看下日志", &[IntentType::Monitor]).expect("命中");
        let without_ctx = c.classify("看下日志", &[]).expect("命中");
        assert!((with_ctx.confidence - 0.6).abs() < 1e-9, "conf={}", with_ctx.confidence);
        assert!((without_ctx.confidence - 0.5).abs() < 1e-9, "conf={}", without_ctx.confidence);
    }

    #[test]
    fn mismatch_markers() {
        assert!(RuleIntentClassifier::looks_like_intent_mismatch("command not found"));
        assert!(RuleIntentClassifier::looks_like_intent_mismatch("No such file or directory"));
        assert!(RuleIntentClassifier::looks_like_intent_mismatch("permission denied"));
        assert!(!RuleIntentClassifier::looks_like_intent_mismatch("ok"));
        assert!(!RuleIntentClassifier::looks_like_intent_mismatch("PONG"));
    }
}
