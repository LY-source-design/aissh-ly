//! milestone — 里程碑富化提供者
//!
//! 在消息富化阶段，从 MileStoneTracker 读取当前会话的里程碑清单，
//! 拼接为结构化前缀注入 prompt，让 LLM 感知历史里程碑与置信度，
//! 据此避免重复犯错、尊重用户的方向切换/拒绝意图。
//!
//! order=50，低于 SystemInfoContextProvider(100)，里程碑在系统信息之后注入。
//!
//! 里程碑加载机制：enrich 时若该 session 内存为空（null 或空列表），
//! 先从 SessionMemoryRepository 加载快照回填 tracker 内存，再读取做后续拼接。
//! RootNode 在请求入口已做同样回填（幂等），此处为兜底（如富化早于 RootNode 的新会话）。

use std::sync::Arc;

use async_trait::async_trait;

use crate::agent::service::context::provider::{ContextProvider, EnrichContext};
use crate::agent::service::context::tracker::MileStoneTracker;
use crate::agent::service::context::SessionMemoryRepository;

/// 里程碑富化提供者
///
/// 持有共享的 MileStoneTracker 单例引用，enrich 时按 session_id 读取里程碑。
/// 与 AiCallNode 共享同一 Arc<MileStoneTracker> 实例（provider 读、AiCallNode 写）。
/// 另持 SessionMemoryRepository 用于内存缺失时从快照回填。
pub struct MileStoneProvider {
    tracker: Arc<MileStoneTracker>,
    repo: Arc<dyn SessionMemoryRepository>,
}

impl MileStoneProvider {
    pub fn new(tracker: Arc<MileStoneTracker>, repo: Arc<dyn SessionMemoryRepository>) -> Self {
        Self { tracker, repo }
    }
}

#[async_trait]
impl ContextProvider for MileStoneProvider {
    /// order=50，低于 SystemInfoContextProvider(100)
    fn order(&self) -> i32 {
        50
    }

    async fn enrich(&self, message: &str, ctx: &EnrichContext) -> anyhow::Result<String> {
        let mut stones = self.tracker.get_milestones(&ctx.session_id);
        // 内存为空时从快照回填，再做后续操作（需求3）
        if stones.is_empty() {
            match self.repo.load_milestones(&ctx.session_id).await {
                Ok(loaded) if !loaded.is_empty() => {
                    self.tracker.load_from_snapshot(&ctx.session_id, loaded);
                    stones = self.tracker.get_milestones(&ctx.session_id);
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(
                        "[MileStoneProvider] 加载里程碑快照失败,session_id={}: {}",
                        ctx.session_id,
                        e
                    );
                }
            }
        }
        if stones.is_empty() {
            return Ok(message.to_string());
        }

        let mut buf = String::from(
            "\n[历史里程碑 — 模型应参考，避免重复犯错/尊重用户方向切换；置信度越高越需重视，低置信度可弱化参考]\n",
        );
        for (i, m) in stones.iter().enumerate() {
            buf.push_str(&format!(
                "{}. [{}|置信度{:.2}] {} | 证据: {}\n",
                i + 1,
                m.mtype.label(),
                m.confidence,
                m.summary,
                if m.evidence.is_empty() {
                    "无"
                } else {
                    &m.evidence
                },
            ));
        }
        buf.push('\n');
        Ok(format!("{}{}", buf, message))
    }
}
