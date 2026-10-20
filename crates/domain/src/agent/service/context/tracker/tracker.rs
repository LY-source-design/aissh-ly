//! tracker — MileStoneTracker 主体
//!
//! 按 sessionId 隔离存储里程碑，每会话固定 5 条（FIFO 淘汰），
//! 维护置信度（初始 0.9，随对话轮次与事件衰减）。
//!
//! 主入口 `detect_and_record_milestone`：接收一轮会话的 entry list，
//! 按 role 匹配规则，命中则构造 MileStone 入队并触发衰减。
//!
//! 置信度降低触发点：
//! - 时间衰减：每轮对话（detect 调用）所有现存里程碑 -0.05
//! - 工具重试成功：ToolError 里程碑对应工具后续调用成功 -0.20
//! - 同类替代：新增同类里程碑时旧同类 -0.10
//! - 用户正向反馈：本轮 user 命中正向词，相关里程碑 -0.15
//! - 提前淘汰：confidence < 0.1 直接移除（不等挤占 5 条名额）

use std::collections::{HashMap, VecDeque};

use parking_lot::Mutex;

use super::model::{MileStone, MileStoneEntry, MileStoneType};
use super::rules::{is_positive_feedback, is_tool_error_text, match_entry};

/// 每会话保留的最大里程碑数
const MAX_PER_SESSION: usize = 5;
/// 初始置信度
const INITIAL_CONFIDENCE: f64 = 0.9;
/// 每轮时间衰减
const DECAY_PER_TURN: f64 = 0.05;
/// 工具重试成功衰减
const DECAY_TOOL_RETRY_OK: f64 = 0.20;
/// 同类替代衰减
const DECAY_SAME_TYPE: f64 = 0.10;
/// 用户正向反馈衰减
const DECAY_POSITIVE: f64 = 0.15;
/// 提前淘汰阈值
const EVICT_THRESHOLD: f64 = 0.1;

/// 里程碑跟踪器
///
/// 跨轮、跨会话的有状态单例。AiCallNode 每轮调 `detect_and_record_milestone` 写入；
/// MileStoneProvider 每轮调 `get_milestones` 读取注入 prompt。两者共享同一 Arc 实例。
pub struct MileStoneTracker {
    /// sessionId -> 里程碑队列（固定 5 条，FIFO 淘汰）
    sessions: Mutex<HashMap<String, VecDeque<MileStone>>>,
    /// 自增 id
    seq: Mutex<u64>,
    /// sessionId -> 当前轮次
    turns: Mutex<HashMap<String, usize>>,
}

impl Default for MileStoneTracker {
    fn default() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            seq: Mutex::new(0),
            turns: Mutex::new(HashMap::new()),
        }
    }
}

impl MileStoneTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 主入口：检测本轮 list 并记录里程碑
    ///
    /// 参数：
    /// - `session_id`：会话隔离 key
    /// - `entries`：本轮会话的检测输入（user 消息 + 各 AgentEvent 按 role 映射聚合）
    ///
    /// 返回本轮新增的里程碑（供调用方观察，不影响主流程）
    pub fn detect_and_record_milestone(
        &self,
        session_id: &str,
        entries: &[MileStoneEntry],
    ) -> Vec<MileStone> {
        let mut new_stones = Vec::new();
        let mut guard = self.sessions.lock();
        let queue = guard.entry(session_id.to_string()).or_default();

        // ===== 1) 轮次 +1；对本会话所有现存里程碑做时间衰减 =====
        let turn = {
            let mut t = self.turns.lock();
            let v = t.entry(session_id.to_string()).or_insert(0);
            *v += 1;
            *v
        };
        for m in queue.iter_mut() {
            m.confidence -= DECAY_PER_TURN;
        }

        // ===== 2) 收集本轮 tool 成功结果（用于 ToolError 重试成功衰减）=====
        let success_tools: Vec<String> = entries
            .iter()
            .filter_map(|e| {
                if e.role == "tool" {
                    let r = e.tool_result.as_deref().unwrap_or("");
                    if !r.is_empty() && !is_tool_error_text(r) {
                        e.tool_name.clone()
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .collect();

        // ===== 3) 本轮 user 正向反馈标志 =====
        let positive = entries
            .iter()
            .any(|e| e.role == "user" && is_positive_feedback(e.message.as_deref().unwrap_or("")));

        for m in queue.iter_mut() {
            if m.mtype == MileStoneType::ToolError {
                if let Some(name) = &m.tool_name {
                    if success_tools.iter().any(|s| s == name) {
                        m.confidence -= DECAY_TOOL_RETRY_OK;
                    }
                }
            }
            if positive {
                m.confidence -= DECAY_POSITIVE;
            }
        }

        // ===== 4) 遍历 entries 匹配规则，构造 MileStone 入队 =====
        for (idx, entry) in entries.iter().enumerate() {
            if let Some((mtype, source)) = match_entry(entry) {
                let id = {
                    let mut s = self.seq.lock();
                    *s += 1;
                    *s
                };
                let summary = build_summary(mtype, entry);
                let evidence = build_evidence(entry);
                let tool_name = if mtype == MileStoneType::ToolError {
                    entry.tool_name.clone()
                } else {
                    None
                };
                let stone = MileStone {
                    id,
                    mtype,
                    source,
                    summary,
                    evidence,
                    anchor_index: idx,
                    turn,
                    confidence: INITIAL_CONFIDENCE,
                    tool_name,
                };
                new_stones.push(stone.clone());

                // 同类替代衰减：新增同类时旧同类降
                for old in queue.iter_mut() {
                    if old.mtype == mtype && old.id != stone.id {
                        old.confidence -= DECAY_SAME_TYPE;
                    }
                }
                queue.push_back(stone);
            }
        }

        // ===== 5) FIFO 淘汰到 MAX_PER_SESSION =====
        while queue.len() > MAX_PER_SESSION {
            queue.pop_front();
        }

        // ===== 6) 提前淘汰：confidence < 阈值的移除 =====
        queue.retain(|m| m.confidence > EVICT_THRESHOLD);

        new_stones
    }

    /// 供 MileStoneProvider 读取（注入 prompt）
    ///
    /// 返回该会话全部里程碑，已按置信度降序
    pub fn get_milestones(&self, session_id: &str) -> Vec<MileStone> {
        let guard = self.sessions.lock();
        match guard.get(session_id) {
            Some(q) => {
                let mut v: Vec<MileStone> = q.iter().cloned().collect();
                v.sort_by(|a, b| {
                    b.confidence
                        .partial_cmp(&a.confidence)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                v
            }
            None => Vec::new(),
        }
    }

    /// 从快照回填内存（冷启动/内存缺失时由 RootNode 或 MileStoneProvider 调用）
    ///
    /// 仅当该 session 内存为空（无 key 或队列为空）时才回填，避免覆盖运行期已衰减的内存状态。
    /// 同时恢复 turn 为快照里最大 turn，保证后续衰减连续。
    /// 幂等：内存非空时直接返回不动。
    pub fn load_from_snapshot(&self, session_id: &str, stones: Vec<MileStone>) {
        if stones.is_empty() {
            return;
        }
        let mut g = self.sessions.lock();
        let non_empty = g
            .get(session_id)
            .map(|q| !q.is_empty())
            .unwrap_or(false);
        if non_empty {
            return;
        }
        let max_turn = stones.iter().map(|s| s.turn).max().unwrap_or(0);
        let q: VecDeque<MileStone> = stones.into_iter().collect();
        g.insert(session_id.to_string(), q);
        self.turns.lock().insert(session_id.to_string(), max_turn);
    }
}

/// 构造一句话摘要
fn build_summary(mtype: MileStoneType, entry: &MileStoneEntry) -> String {
    match mtype {
        MileStoneType::UserReject => "用户拒绝当前做法，需改变方向".into(),
        MileStoneType::StrategyChange => "用户要求更换方法/思路".into(),
        MileStoneType::ToolError => format!(
            "工具 {} 调用异常",
            entry.tool_name.as_deref().unwrap_or("未知")
        ),
        MileStoneType::TaskComplete => "用户认定任务完成".into(),
    }
}

/// 构造证据片段（命中原文 / 工具错误信息）
fn build_evidence(entry: &MileStoneEntry) -> String {
    if let Some(r) = entry.tool_result.as_deref() {
        if !r.is_empty() {
            return truncate(r, 200);
        }
    }
    if let Some(m) = entry.message.as_deref() {
        if !m.is_empty() {
            return truncate(m, 200);
        }
    }
    String::new()
}

/// 截断到 max 字符，超出加省略号
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}
