//! rules — 里程碑检测规则
//!
//! 按 role 对标不同子串模式做匹配。中文场景下子串匹配等价于锚定正则且零依赖；
//! 英文关键词统一转小写比较，等价于正则的 `(?i)` 大小写不敏感。
//! 如需更复杂模式（边界、捕获组），可平滑替换为 regex crate，只需替换 contains_any 实现。
//!
//! 分类（参考用户语义）：
//! - user 换方法/纠正方向 → StrategyChange（对应 TASK_CHANGE）
//! - user 任务完成       → TaskComplete（对应 TASK_COMPLETE）
//! - user 拒绝/制止      → UserReject（对应 USER_CORRECTION）
//! - tool/assistant 错误  → ToolError（对应 ERROR）
//!
//! 对外导出：
//! - `match_entry`：对单条 entry 做规则匹配，返回 (类型, 触发源)
//! - `is_tool_error_text`：判定文本是否含工具错误关键词（供 tracker 重试成功衰减复用）
//! - `is_positive_feedback`：判定 user 文本是否为正向反馈（供 tracker 正向衰减复用）

use super::model::{MileStoneEntry, MileStoneType, TriggerSource};

/// 用户"换方法/纠正方向"关键词（StrategyChange / TASK_CHANGE）
const USER_CHANGE_PATTERNS: &[&str] = &[
    "不对", "不是这样", "不是这个", "改一下", "改一改", "换个思路", "换种方式",
    "换个方式", "换一个方法", "换个方法", "换思路", "用别的", "重新来", "重新做",
    "换个方向", "换个角度", "重来", "重新开始", "重新想想", "不对劲", "方向不对",
    "错了", "想错了", "做错了", "换条路", "换种思路", "不要这么做", "换个做法",
    "改方向", "重新考虑", "换个办法", "换个思路", "别这样做", "改个方向",
];

/// 用户"任务完成"关键词（TaskComplete / TASK_COMPLETE）
const USER_COMPLETE_PATTERNS: &[&str] = &[
    "完成了", "搞定", "结束", "好了", "任务完成", "搞定了", "可以了", "做好了",
    "已经完成", "完事", "差不多了", "就这样", "做完了", "结案", "收工",
];

/// 用户"拒绝/制止"关键词（UserReject / USER_CORRECTION）
/// 注：单字"别"过于宽泛（会误匹配"别人/区别"），故仅保留"别+动作"复合词
const USER_REJECT_PATTERNS: &[&str] = &[
    "不要", "停", "别这样", "不行", "不可以", "别用", "不要这样", "停一下",
    "停下来", "别这么做", "别继续", "不要继续", "停止", "别再", "不要这么",
    "别这么", "不要这个", "停下",
];

/// 工具/系统错误关键词（ToolError / ERROR，英文统一小写比较）
const TOOL_ERROR_PATTERNS: &[&str] = &[
    "error", "failed", "failure", "exception", "permission denied", "not found",
    "refused", "denied", "失败", "异常", "超时", "timeout", "不存在", "未找到",
    "拒绝访问", "traceback", "panic", "segfault", "崩溃", "无效", "无法",
    "illegal", "invalid", "unauthorized", "forbidden", "abort", "fatal",
    "no such", "not allowed", "rejected",
];

/// 用户正向反馈关键词（用于衰减旧里程碑，非记录新里程碑）
const POSITIVE_PATTERNS: &[&str] = &[
    "对了", "就这样", "很好", "可以了", "正确", "不错", "对的", "没问题",
    "符合预期", "符合要求", "很好了", "就是这样",
];

/// 对单条 entry 做规则匹配，返回 (类型, 触发源)，未命中返回 None
pub fn match_entry(entry: &MileStoneEntry) -> Option<(MileStoneType, TriggerSource)> {
    match entry.role.as_str() {
        "user" => match_user(entry),
        "assistant" => match_assistant(entry),
        "tool" => match_tool(entry),
        _ => None,
    }
}

/// 判定文本是否含工具错误关键词
pub fn is_tool_error_text(text: &str) -> bool {
    contains_any(text, TOOL_ERROR_PATTERNS)
}

/// 判定 user 文本是否为正向反馈
pub fn is_positive_feedback(text: &str) -> bool {
    contains_any(text, POSITIVE_PATTERNS)
}

fn match_user(e: &MileStoneEntry) -> Option<(MileStoneType, TriggerSource)> {
    let msg = e.message.as_deref().unwrap_or("");
    // 优先级：换方法 > 完成 > 拒绝
    // （避免"不要换方法"误判，先识别换方法；避免"完成了"被"不要"截断误判，先看完成）
    if contains_any(msg, USER_CHANGE_PATTERNS) {
        return Some((MileStoneType::StrategyChange, TriggerSource::User));
    }
    if contains_any(msg, USER_COMPLETE_PATTERNS) {
        return Some((MileStoneType::TaskComplete, TriggerSource::User));
    }
    if contains_any(msg, USER_REJECT_PATTERNS) {
        return Some((MileStoneType::UserReject, TriggerSource::User));
    }
    None
}

fn match_tool(e: &MileStoneEntry) -> Option<(MileStoneType, TriggerSource)> {
    let result = e.tool_result.as_deref().unwrap_or("");
    if is_tool_error_text(result) {
        return Some((MileStoneType::ToolError, TriggerSource::System));
    }
    None
}

fn match_assistant(e: &MileStoneEntry) -> Option<(MileStoneType, TriggerSource)> {
    // assistant 透传的 Error 事件（role=assistant 来自 AgentEventKind::Error）
    let msg = e.message.as_deref().unwrap_or("");
    if !msg.is_empty() && is_tool_error_text(msg) {
        return Some((MileStoneType::ToolError, TriggerSource::System));
    }
    None
}

/// 任一子串命中即返回 true（英文统一转小写比较，中文不受影响，等价于正则 `(?i)`）
fn contains_any(text: &str, patterns: &[&str]) -> bool {
    let lower = text.to_lowercase();
    patterns.iter().any(|p| lower.contains(&p.to_lowercase()))
}
