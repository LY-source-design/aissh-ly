//! model — 里程碑数据结构
//!
//! 承载里程碑检测与记录所需的值对象。MileStoneTracker 在检测一轮会话时
//! 产出 MileStone 并按 sessionId 隔离存储；MileStoneProvider 读取后注入 prompt。

/// 里程碑类型（对应不同检测规则）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MileStoneType {
    /// 用户拒绝当前做法："不要…"
    UserReject,
    /// 用户要求换方法："换一个方法/换种方式"
    StrategyChange,
    /// 工具调用异常
    ToolError,
    /// 用户认定任务完成
    TaskComplete,
}

impl MileStoneType {
    /// 给 prompt 拼接用的中文标签
    pub fn label(&self) -> &'static str {
        match self {
            Self::UserReject => "用户拒绝",
            Self::StrategyChange => "策略变更",
            Self::ToolError => "工具异常",
            Self::TaskComplete => "任务完成",
        }
    }

    /// 持久化编码(快照入库)
    pub fn code(self) -> i32 {
        match self {
            Self::UserReject => 1,
            Self::StrategyChange => 2,
            Self::ToolError => 3,
            Self::TaskComplete => 4,
        }
    }

    /// 从持久化编码还原(未知值按 TaskComplete 兜底)
    pub fn from_code(code: i32) -> Self {
        match code {
            1 => Self::UserReject,
            2 => Self::StrategyChange,
            3 => Self::ToolError,
            _ => Self::TaskComplete,
        }
    }
}

/// 触发源
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerSource {
    /// 用户主动表达
    User,
    /// 系统从事件自动检测
    System,
}

impl TriggerSource {
    /// 持久化编码(快照入库)
    pub fn code(self) -> i32 {
        match self {
            Self::User => 1,
            Self::System => 2,
        }
    }

    /// 从持久化编码还原(未知值按 System 兜底)
    pub fn from_code(code: i32) -> Self {
        match code {
            1 => Self::User,
            _ => Self::System,
        }
    }
}

/// 单条里程碑
#[derive(Debug, Clone)]
pub struct MileStone {
    pub id: u64,
    pub mtype: MileStoneType,
    pub source: TriggerSource,
    /// 一句话摘要，供模型直接读
    pub summary: String,
    /// 命中的原文 / 工具错误信息
    pub evidence: String,
    /// 锚定本轮会话历史位置，便于回溯
    pub anchor_index: usize,
    /// 第几轮对话
    pub turn: usize,
    /// 置信度，初始 0.9
    pub confidence: f64,
    /// 仅 ToolError 类型填充，用于"工具重试成功"衰减关联
    pub tool_name: Option<String>,
}

/// 一轮会话的检测输入（按 role 走不同规则）
///
/// domain 自洽类型，不依赖 agent_runtime::HistoryMessage。
/// AiCallNode 收集本轮 user 消息 + 各 AgentEvent，按 kind 映射 role 后构造此结构传入。
#[derive(Debug, Clone, Default)]
pub struct MileStoneEntry {
    /// 角色：user / assistant / tool
    pub role: String,
    pub message: Option<String>,
    pub tool_name: Option<String>,
    pub tool_args: Option<String>,
    pub tool_result: Option<String>,
}
