//! trigger — 触发判断 + flag 解析 + 任务入队
//!
//! 每轮结束时（SessionHandleNode 收尾 task 内、`append_messages` 成功后）调用。
//! 规则用正则而非 LLM：成本为零，误触发由 extract LLM 的"宁缺毋滥"兜底。
//! 所有失败仅 warn，绝不影响对话主链路。

use std::sync::Arc;
use std::sync::OnceLock;

use regex::Regex;

use crate::agent::adapter::repository::LongMemoryRepository;
use crate::agent::service::context::SessionMemoryRepository;
use crate::ssh::SshTerminalService;

use super::LongMemoryPipeline;

/// "记住 / 以后…" 类指令
pub const REMEMBER_PATTERN: &str = r"(请)?记住|以后(请|要|记得|别|不要)|下次(要|记得|别)|别再";
/// "完成 / 搞定" 类指令
pub const COMPLETE_PATTERN: &str = r"完成|搞定|弄好|办妥|做好了|搞定了|任务完成|顺利完成|done";

fn remember_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(REMEMBER_PATTERN).expect("REMEMBER_PATTERN 非法"))
}

fn complete_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(COMPLETE_PATTERN).expect("COMPLETE_PATTERN 非法"))
}

/// 是否命中"记住"类指令
pub fn is_remember(text: &str) -> bool {
    remember_re().is_match(text)
}

/// 是否命中"完成"类指令
pub fn is_complete(text: &str) -> bool {
    complete_re().is_match(text)
}

/// 触发评估器
pub struct TriggerEvaluator {
    repo: Arc<dyn LongMemoryRepository>,
    session_repo: Arc<dyn SessionMemoryRepository>,
    pipeline: LongMemoryPipeline,
    terminal: Option<Arc<SshTerminalService>>,
}

impl TriggerEvaluator {
    pub fn new(
        repo: Arc<dyn LongMemoryRepository>,
        session_repo: Arc<dyn SessionMemoryRepository>,
        pipeline: LongMemoryPipeline,
        terminal: Option<Arc<SshTerminalService>>,
    ) -> Self {
        Self {
            repo,
            session_repo,
            pipeline,
            terminal,
        }
    }

    /// 评估一条用户消息，必要时入队提取任务并派发
    pub async fn evaluate(
        &self,
        user_msg: &str,
        session_id: &str,
        user_id: &str,
        terminal_session_id: Option<&str>,
    ) {
        let flag =
            super::resolve_flag(user_id, terminal_session_id, self.terminal.as_ref()).await;

        if is_remember(user_msg) {
            match self.repo.enqueue_remember(&flag, user_msg).await {
                Ok(task_id) => {
                    tracing::info!("[LongMemoryTrigger] REMEMBER 入队 task={task_id} flag={flag}");
                    self.pipeline.dispatch(task_id);
                }
                Err(e) => tracing::warn!("[LongMemoryTrigger] REMEMBER 入队失败: {e}"),
            }
        }

        if is_complete(user_msg) {
            let to_seq = match self.session_repo.load_max_seq(session_id).await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("[LongMemoryTrigger] 读取 max seq 失败: {e}");
                    return;
                }
            };
            match self.repo.enqueue_complete(session_id, &flag, to_seq).await {
                Ok(task_id) => {
                    tracing::info!(
                        "[LongMemoryTrigger] COMPLETE 入队 task={task_id} session={session_id} to_seq={to_seq}"
                    );
                    self.pipeline.dispatch(task_id);
                }
                Err(e) => tracing::warn!("[LongMemoryTrigger] COMPLETE 入队失败: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_pattern_matches() {
        assert!(is_remember("请记住我的服务器密码"));
        assert!(is_remember("以后请用 vim 打开配置"));
        assert!(is_remember("下次记得先备份"));
        assert!(is_remember("别再动 /data 目录"));
        assert!(!is_remember("看下 nginx 状态"));
    }

    #[test]
    fn complete_pattern_matches() {
        assert!(is_complete("部署完成了"));
        assert!(is_complete("搞定了"));
        assert!(is_complete("任务完成"));
        assert!(!is_complete("帮我查下日志"));
    }
}
