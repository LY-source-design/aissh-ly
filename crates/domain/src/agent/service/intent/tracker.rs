//! intent/tracker — 意图上下文跟踪器（会话级单例）
//!
//! 对标 walissh-server（Java）`ContextTracker`（去掉任务态）：
//! 按 sessionId 维护意图历史滑窗（10 条）与连续失败计数，
//! TTL(30min) + 超限(500)惰性淘汰。
//!
//! 结构仿 `MileStoneTracker`（parking_lot::Mutex<HashMap<String, _>>）。

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::model::{MAX_SESSIONS, SESSION_TTL_SECS, WINDOW_SIZE};
use super::model::IntentType;

/// 单会话意图上下文
#[derive(Debug, Clone)]
struct SessionIntentContext {
    /// 意图历史滑窗（时间正序，满 WINDOW_SIZE 弹最旧）
    intent_history: VecDeque<IntentType>,
    /// 连续失败计数（反馈失败累计，≥2 触发 LLM 兜底）
    consecutive_failures: u32,
    /// 轮次计数
    turn_count: u64,
    /// 最近活跃时间（TTL 淘汰依据）
    last_active: Instant,
}

impl SessionIntentContext {
    fn new() -> Self {
        Self {
            intent_history: VecDeque::new(),
            consecutive_failures: 0,
            turn_count: 0,
            last_active: Instant::now(),
        }
    }
}

/// 意图上下文跟踪器
///
/// 跨轮、跨会话的有状态单例。IntentService 分类后调 `update_context` 写入；
/// 规则层上下文加权、LLM 上下文描述、IntentContextProvider 读取最近意图。
/// 三者共享同一 Arc 实例。
pub struct IntentContextTracker {
    /// sessionId -> 会话意图上下文
    sessions: Mutex<HashMap<String, SessionIntentContext>>,
}

impl Default for IntentContextTracker {
    fn default() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }
}

impl IntentContextTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 惰性清理过期会话，并在超出上限时淘汰最久未活跃的会话。
    /// 对齐 Java `evictExpired`：先按 TTL 移除，再按 lastActive 升序淘汰到 500。
    fn evict_expired(&self) {
        let now = Instant::now();
        let ttl = Duration::from_secs(SESSION_TTL_SECS);
        let mut guard = self.sessions.lock();
        guard.retain(|_, ctx| now.duration_since(ctx.last_active) < ttl);
        if guard.len() > MAX_SESSIONS {
            let mut entries: Vec<(&String, Instant)> = guard
                .iter()
                .map(|(k, v)| (k, v.last_active))
                .collect();
            entries.sort_by_key(|(_, t)| *t);
            let remove_count = guard.len() - MAX_SESSIONS;
            // 先取出待淘汰 key 的所有权副本，再可变借用删除（entries 持 & 借用不能与 remove 并存）
            let stale: Vec<String> = entries
                .into_iter()
                .take(remove_count)
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale {
                guard.remove(&k);
            }
        }
    }

    /// 获取（或惰性创建）会话上下文（内部持锁克隆返回）。
    fn get_or_create(&self, session_id: &str) -> SessionIntentContext {
        self.evict_expired();
        let mut guard = self.sessions.lock();
        let ctx = guard
            .entry(session_id.to_string())
            .or_insert_with(SessionIntentContext::new);
        ctx.last_active = Instant::now();
        ctx.clone()
    }

    /// 更新会话上下文：记录意图历史（滑窗 10）、递增轮次、刷新活跃时间。
    /// 每次分类/重分类后调用（对齐 Java `updateContext`）。
    pub fn update_context(&self, session_id: &str, intent: IntentType) {
        let mut guard = self.sessions.lock();
        let ctx = guard
            .entry(session_id.to_string())
            .or_insert_with(SessionIntentContext::new);
        ctx.intent_history.push_back(intent);
        while ctx.intent_history.len() > WINDOW_SIZE {
            ctx.intent_history.pop_front();
        }
        ctx.turn_count += 1;
        ctx.last_active = Instant::now();
    }

    /// 记录一次反馈结果：成功重置失败计数，失败递增（对齐 Java `recordFeedback`）。
    pub fn record_feedback(&self, session_id: &str, success: bool) {
        let mut ctx = self.get_or_create(session_id);
        if success {
            ctx.consecutive_failures = 0;
        } else {
            ctx.consecutive_failures += 1;
        }
        ctx.last_active = Instant::now();
        self.sessions.lock().insert(session_id.to_string(), ctx);
    }

    /// 获取连续失败次数，未初始化返回 0（对齐 Java `getConsecutiveFailures`）。
    pub fn get_consecutive_failures(&self, session_id: &str) -> u32 {
        self.sessions
            .lock()
            .get(session_id)
            .map(|ctx| ctx.consecutive_failures)
            .unwrap_or(0)
    }

    /// 取最近 n 条意图，**时间正序**（分类器上下文加权 / LLM 上下文描述用）。
    pub fn recent_intents(&self, session_id: &str, n: usize) -> Vec<IntentType> {
        let guard = self.sessions.lock();
        match guard.get(session_id) {
            Some(ctx) => {
                let len = ctx.intent_history.len();
                let skip = len.saturating_sub(n);
                ctx.intent_history.iter().skip(skip).copied().collect()
            }
            None => Vec::new(),
        }
    }

    /// 最近一条意图（IntentContextProvider 注入 `[用户意图]` 用）。
    pub fn last_intent(&self, session_id: &str) -> Option<IntentType> {
        self.recent_intents(session_id, 1).last().copied()
    }

    /// 当前轮次计数（测试/观测用）。
    pub fn turn_count(&self, session_id: &str) -> u64 {
        self.sessions
            .lock()
            .get(session_id)
            .map(|ctx| ctx.turn_count)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliding_window_evicts_oldest() {
        let t = IntentContextTracker::new();
        for i in 0..12 {
            let intent = if i % 2 == 0 {
                IntentType::Diagnose
            } else {
                IntentType::Monitor
            };
            t.update_context("s1", intent);
        }
        let recent = t.recent_intents("s1", 100);
        assert_eq!(recent.len(), WINDOW_SIZE, "滑窗封顶 10 条");
        assert_eq!(t.turn_count("s1"), 12, "轮次不丢");
        // 第 3 条起（index 2，即第 3 次写入）应仍在窗口内
        assert_eq!(recent[0], IntentType::Diagnose, "最旧两条(i=0,1)已被淘汰");
    }

    #[test]
    fn failure_counter_increment_and_reset() {
        let t = IntentContextTracker::new();
        assert_eq!(t.get_consecutive_failures("s1"), 0);
        t.record_feedback("s1", false);
        t.record_feedback("s1", false);
        assert_eq!(t.get_consecutive_failures("s1"), 2);
        t.record_feedback("s1", true);
        assert_eq!(t.get_consecutive_failures("s1"), 0);
    }

    #[test]
    fn recent_intents_in_chronological_order() {
        let t = IntentContextTracker::new();
        t.update_context("s1", IntentType::Diagnose);
        t.update_context("s1", IntentType::Configure);
        t.update_context("s1", IntentType::Monitor);
        assert_eq!(
            t.recent_intents("s1", 3),
            vec![
                IntentType::Diagnose,
                IntentType::Configure,
                IntentType::Monitor
            ]
        );
        // n 截断取尾部
        assert_eq!(
            t.recent_intents("s1", 2),
            vec![IntentType::Configure, IntentType::Monitor]
        );
        assert_eq!(t.last_intent("s1"), Some(IntentType::Monitor));
        assert_eq!(t.last_intent("no-such-session"), None);
    }

    #[test]
    fn evict_expired_by_max_sessions() {
        let t = IntentContextTracker::new();
        // 直接塞 505 个会话（绕过 TTL，用 lastActive 淘汰验证上限逻辑）
        {
            let mut guard = t.sessions.lock();
            for i in 0..(MAX_SESSIONS + 5) {
                guard.insert(format!("s{i}"), SessionIntentContext::new());
            }
        }
        // 直接触发清理（tests 与实现同模块，可调私有 evict_expired；
        // 若经 get_or_create 间接触发，插入的 "trigger" 会使计数为 501）
        t.evict_expired();
        assert_eq!(t.sessions.lock().len(), MAX_SESSIONS, "超限淘汰到 500");
    }
}
