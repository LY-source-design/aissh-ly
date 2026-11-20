//! intent/model — 意图枚举 + 分类结果值对象 + 模块级常量
//!
//! 对标 walissh-server（Java）`IntentTypeEnumVO` / `IntentResultVO`。
//! 意图判断子系统的数据契约：分类器产出 IntentResult，Service 做级联裁决，
//! Tracker 维护会话级意图历史与连续失败计数。

use std::collections::HashMap;

// ===== 级联阈值（对齐 Java IntentService / RuleIntentClassifier）=====

/// 规则层采信门槛：规则置信度 ≥ 此值直接采信，不再调 LLM
pub const RULE_HIGH_CONFIDENCE: f64 = 0.8;
/// LLM 采信门槛（正常路径）
pub const LLM_ACCEPT_CONFIDENCE: f64 = 0.5;
/// LLM 兜底采信门槛（连续失败 ≥ FAILURE_FALLBACK_THRESHOLD 路径）
pub const LLM_FALLBACK_CONFIDENCE: f64 = 0.3;
/// 连续失败达到该次数后，后续分类跳过规则层、LLM 兜底（门槛放宽到 0.3）
pub const FAILURE_FALLBACK_THRESHOLD: u32 = 2;
/// 反馈回路触发重分类的置信度门槛：原意图低于此值才考虑重分类
pub const FEEDBACK_RECLASSIFY_THRESHOLD: f64 = 0.7;
/// 复合意图判定门槛：得分 ≥ 此值的意图数 ≥2 判 COMPOUND
pub const COMPOUND_THRESHOLD: f64 = 0.5;
/// 复合意图置信度上限
pub const COMPOUND_MAX_CONFIDENCE: f64 = 0.9;
/// CONTINUE（继续）固定置信度。
/// Java 有任务态 0.95 / 无任务态 0.4；本实现裁剪任务态，按用户口径
/// "continue 目前就判定为继续" 取固定 0.9（≥0.8 规则层采信门槛，一次判定即终态）
pub const CONTINUE_CONFIDENCE: f64 = 0.9;
/// 候选意图递补时的置信度衰减系数（conf * 0.8）
pub const CANDIDATE_DECAY: f64 = 0.8;

// ===== 缓存参数（对齐 Java IntentService LRU）=====

/// 意图缓存最大条数
pub const CACHE_MAX_ENTRIES: usize = 200;
/// 意图缓存 TTL（秒，5 分钟）
pub const CACHE_TTL_SECS: u64 = 5 * 60;

// ===== 会话跟踪参数（对齐 Java ContextTracker）=====

/// 意图历史滑窗大小
pub const WINDOW_SIZE: usize = 10;
/// 会话上下文最大存活数量上限
pub const MAX_SESSIONS: usize = 500;
/// 会话过期时间（秒，30 分钟无活跃则淘汰）
pub const SESSION_TTL_SECS: u64 = 30 * 60;

/// 意图走偏标记：工具结果命中任一标记即认为当前意图大概率选错
/// （如 CONFIGURE 找不到配置文件）。对齐 Java `IntentService.looksLikeIntentMismatch`。
/// 比较时大小写不敏感（两边 to_lowercase）。
pub const INTENT_MISMATCH_MARKERS: &[&str] = &[
    "not found",
    "未找到",
    "不存在",
    "No such",
    "command not found",
    "Permission denied",
    "Connection refused",
];

/// SSH 运维场景意图类型（13 类，对齐 Java `IntentTypeEnumVO`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntentType {
    /// 诊断问题（服务挂了、报错、异常排查）
    Diagnose,
    /// 配置修改（改配置文件、调参数）
    Configure,
    /// 部署操作（部署、发布、回滚）
    Deploy,
    /// 监控查看（看日志、查状态、看资源使用）
    Monitor,
    /// 安全相关（防火墙、权限、证书）
    Security,
    /// 备份恢复（备份数据、恢复数据）
    Backup,
    /// 直接执行（帮我跑某命令）
    Execute,
    /// 复合指令（同时包含多个意图，交主模型拆解）
    Compound,
    /// 解释说明（这个命令什么意思）
    Explain,
    /// 搜索查找（找文件、查进程）
    Search,
    /// 闲聊
    Chat,
    /// 继续上一个任务
    Continue,
    /// 无法判断，全交主模型
    Unknown,
}

impl IntentType {
    /// 中文标签（对齐 Java 枚举 label）
    pub fn label(&self) -> &'static str {
        match self {
            IntentType::Diagnose => "诊断问题",
            IntentType::Configure => "配置修改",
            IntentType::Deploy => "部署操作",
            IntentType::Monitor => "监控查看",
            IntentType::Security => "安全相关",
            IntentType::Backup => "备份恢复",
            IntentType::Execute => "直接执行",
            IntentType::Compound => "复合指令",
            IntentType::Explain => "解释说明",
            IntentType::Search => "搜索查找",
            IntentType::Chat => "闲聊",
            IntentType::Continue => "继续",
            IntentType::Unknown => "未知",
        }
    }

    /// 大写编码（如 "DIAGNOSE"），LLM prompt / JSON 解析用
    pub fn code(&self) -> &'static str {
        match self {
            IntentType::Diagnose => "DIAGNOSE",
            IntentType::Configure => "CONFIGURE",
            IntentType::Deploy => "DEPLOY",
            IntentType::Monitor => "MONITOR",
            IntentType::Security => "SECURITY",
            IntentType::Backup => "BACKUP",
            IntentType::Execute => "EXECUTE",
            IntentType::Compound => "COMPOUND",
            IntentType::Explain => "EXPLAIN",
            IntentType::Search => "SEARCH",
            IntentType::Chat => "CHAT",
            IntentType::Continue => "CONTINUE",
            IntentType::Unknown => "UNKNOWN",
        }
    }

    /// 大小写不敏感地从编码解析（对齐 Java `IntentTypeEnumVO.valueOf(...toUpperCase())`）
    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_uppercase().as_str() {
            "DIAGNOSE" => Some(IntentType::Diagnose),
            "CONFIGURE" => Some(IntentType::Configure),
            "DEPLOY" => Some(IntentType::Deploy),
            "MONITOR" => Some(IntentType::Monitor),
            "SECURITY" => Some(IntentType::Security),
            "BACKUP" => Some(IntentType::Backup),
            "EXECUTE" => Some(IntentType::Execute),
            "COMPOUND" => Some(IntentType::Compound),
            "EXPLAIN" => Some(IntentType::Explain),
            "SEARCH" => Some(IntentType::Search),
            "CHAT" => Some(IntentType::Chat),
            "CONTINUE" => Some(IntentType::Continue),
            "UNKNOWN" => Some(IntentType::Unknown),
            _ => None,
        }
    }
}

/// 意图分类结果（对齐 Java `IntentResultVO`）
#[derive(Debug, Clone)]
pub struct IntentResult {
    /// 主意图
    pub intent: IntentType,
    /// 置信度 [0,1]
    pub confidence: f64,
    /// 实体（如 service/error/config）
    pub entities: HashMap<String, String>,
    /// LLM 原始响应（规则层为 None）
    pub raw_response: Option<String>,
    /// 候选意图（降序，不含主意图）
    pub candidate_intents: Vec<IntentType>,
    /// 是否由反馈回路重分类产生（已重分类不再二次重分类，避免连锁递补）
    pub reclassified: bool,
}

impl IntentResult {
    pub fn new(intent: IntentType, confidence: f64) -> Self {
        Self {
            intent,
            confidence,
            entities: HashMap::new(),
            raw_response: None,
            candidate_intents: Vec::new(),
            reclassified: false,
        }
    }

    pub fn with_entities(mut self, entities: HashMap<String, String>) -> Self {
        self.entities = entities;
        self
    }

    pub fn with_candidates(mut self, candidate_intents: Vec<IntentType>) -> Self {
        self.candidate_intents = candidate_intents;
        self
    }

    pub fn with_raw_response(mut self, raw_response: Option<String>) -> Self {
        self.raw_response = raw_response;
        self
    }

    pub fn reclassified(mut self) -> Self {
        self.reclassified = true;
        self
    }
}
