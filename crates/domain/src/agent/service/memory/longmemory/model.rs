//! model — 长期记忆值对象与枚举
//!
//! domain 自洽：不依赖任何外部技术，时间戳统一为 unix 秒（由 dao 层 SQL 转换）。

/// 记忆类别（LLM 提取的枚举输出）
///
/// 映射说明：procedure(踩坑/正确流程) → Constraint + Pattern；episode → Fact；
/// inference(推测) → 由 judge 阶段的 UPDATE/DEPRECATED 决策体现，不单列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryCategory {
    /// 客观事实（如服务器 IP、端口）
    Fact,
    /// 用户偏好（如"喜欢 vim"）
    Preference,
    /// 用户画像（如"是 Java 后端运维"）
    Profile,
    /// 历史踩坑形成的约束（如"rm 前必须二次确认"）
    Constraint,
    /// 可复用的正确操作流程
    Pattern,
}

impl MemoryCategory {
    /// 入库字符串（DB `category` 列）
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryCategory::Fact => "fact",
            MemoryCategory::Preference => "preference",
            MemoryCategory::Profile => "profile",
            MemoryCategory::Constraint => "constraint",
            MemoryCategory::Pattern => "pattern",
        }
    }

    /// 入库字符串 → 枚举（未知值归为 Fact）
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "preference" => MemoryCategory::Preference,
            "profile" => MemoryCategory::Profile,
            "constraint" => MemoryCategory::Constraint,
            "pattern" => MemoryCategory::Pattern,
            _ => MemoryCategory::Fact,
        }
    }

    /// 注入上下文时的中文标签
    pub fn label(&self) -> &'static str {
        match self {
            MemoryCategory::Fact => "事实",
            MemoryCategory::Preference => "偏好",
            MemoryCategory::Profile => "画像",
            MemoryCategory::Constraint => "约束",
            MemoryCategory::Pattern => "经验",
        }
    }
}

/// 记忆状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryStatus {
    /// 有效
    Active,
    /// 已废弃（被更新事实替代）
    Deprecated,
}

impl MemoryStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryStatus::Active => "ACTIVE",
            MemoryStatus::Deprecated => "DEPRECATED",
        }
    }

    pub fn parse(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("DEPRECATED") {
            MemoryStatus::Deprecated
        } else {
            MemoryStatus::Active
        }
    }
}

/// 提取任务触发类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerType {
    /// 命中"记住…/以后…"类指令：提取对象为触发消息本身
    Remember,
    /// 命中"完成/搞定"类指令：提取对象为会话 seq 区间
    Complete,
}

impl TriggerType {
    pub fn as_str(&self) -> &'static str {
        match self {
            TriggerType::Remember => "REMEMBER",
            TriggerType::Complete => "COMPLETE",
        }
    }

    pub fn parse(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("REMEMBER") {
            TriggerType::Remember
        } else {
            TriggerType::Complete
        }
    }
}

/// 长期记忆条目（domain 自洽，含召回所需的全部载荷）
#[derive(Debug, Clone, PartialEq)]
pub struct LongMemoryEntry {
    /// 自增主键（未落库时为 0）
    pub id: i64,
    /// 过滤键 `{user_id}:{connection_id}`
    pub flag: String,
    /// 记忆类别
    pub category: MemoryCategory,
    /// 记忆正文
    pub message: String,
    /// 落库前 LLM 打分（0-100）
    pub confidence: f64,
    /// 记忆状态
    pub status: MemoryStatus,
    /// 向量（None = 未向量化，降级只走 BM25）
    pub embedding: Option<Vec<f32>>,
    /// 生成向量所用模型名
    pub embedding_model: String,
    /// jieba 分词结果（BM25 语料）
    pub keywords: Vec<String>,
    /// 创建时间（unix 秒）
    pub created_ts: i64,
    /// 最后一次使用时间（unix 秒）
    pub last_use_ts: i64,
    /// 更新时间（unix 秒）
    pub updated_ts: i64,
}

/// LLM 拆分出的原子记忆（未落库形态）
#[derive(Debug, Clone, PartialEq)]
pub struct AtomicMemory {
    /// 记忆类别
    pub category: MemoryCategory,
    /// 记忆正文
    pub message: String,
    /// 落库前 LLM 打分（0-100）
    pub confidence: f64,
}

/// 写入决策（write_judge 产物）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteDecision {
    /// 新增
    Add,
    /// 合并改写已有条目
    Update,
    /// 重复，丢弃
    None,
    /// 已有条目过时，标记废弃
    Deprecated,
}

/// 更新已有条目的载荷（write_sql 用）
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryUpdate {
    /// 目标条目 id
    pub id: i64,
    /// 合并后的正文
    pub message: String,
    /// 合并后的置信度
    pub confidence: f64,
    /// 重新生成的向量（None = 向量化失败，降级 BM25-only）
    pub embedding: Option<Vec<f32>>,
    /// 生成向量所用模型名
    pub embedding_model: String,
    /// 重新分词结果
    pub keywords: Vec<String>,
}

/// 提取任务（消费者视角）
#[derive(Debug, Clone, PartialEq)]
pub struct LongMemoryTask {
    /// 任务 id
    pub id: i64,
    /// 会话 id
    pub session_id: String,
    /// 过滤键
    pub flag: String,
    /// 触发类型
    pub trigger_type: TriggerType,
    /// REMEMBER：触发消息原文
    pub trigger_message: String,
    /// COMPLETE：提取区间起（不含）
    pub from_seq: i64,
    /// COMPLETE：提取区间止（含）
    pub to_seq: i64,
}

/// 召回结果（含各通道分数 + 重排总分）
#[derive(Debug, Clone, PartialEq)]
pub struct ScoredMemory {
    /// 条目本体
    pub entry: LongMemoryEntry,
    /// BM25 通道得分
    pub bm25_score: Option<f64>,
    /// 语义通道余弦（重排后全量补齐）
    pub similarity: Option<f64>,
    /// 重排总分（0-100）
    pub final_score: f64,
}
