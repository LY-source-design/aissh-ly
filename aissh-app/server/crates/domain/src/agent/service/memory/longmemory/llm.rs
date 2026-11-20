//! llm — 长期记忆专用 LLM（提取 + 判重）
//!
//! 仿 [intent/llm.rs](../intent/llm.rs) 的 `LLMIntentClassifier`：
//! 独立无工具 rig Agent（preamble + temperature=0.1 + `default_max_turns(1)`），
//! 正则提取首个 `[...]`/`{...}` JSON，任何失败降级为空结果并 warn。

use std::sync::Arc;

use regex::Regex;
use rig::client::AgentClientExt;
use rig::completion::Prompt;
use rig::providers::openai;
use serde::Deserialize;

use super::model::{AtomicMemory, LongMemoryEntry, MemoryCategory, WriteDecision};
use crate::agent::model::valobj::agent_config::AiApi;

/// 提取 prompt：把会话消息拆成原子记忆
const EXTRACT_PROMPT: &str = r#"你是长期记忆提取器。给定编号的会话消息列表，抽取值得跨会话长期记住的原子记忆。

## 记忆类别（只能选其一）
- fact: 客观事实（如服务器 IP、端口号、目录路径、服务版本）
- preference: 用户偏好（如"喜欢用 vim"、"习惯用 systemd"）
- profile: 用户画像（如"是 Java 后端运维"、"负责电商业务"）
- constraint: 历史踩坑形成的约束（如"rm -rf 前必须二次确认"、"改配置前先备份"）
- pattern: 可复用的正确操作流程（如"部署 nginx 的标准步骤"）

## 规则
1. 只提取值得跨会话记住的内容，宁缺毋滥；没有则返回 []
2. 每条消息拆分为独立的原子记忆，不要合并多个事实
3. message 用完整陈述句（第三人称，明确主语），不要照抄原始对话
4. confidence 为 0-100 的整数，表示该记忆的可靠程度
5. 一次性命令输出、临时状态、闲聊内容不要提取

## 输出格式（仅返回 JSON 数组，无其他内容）
[{"category":"fact","message":"用户的服务器 IP 为 220.224.14.12","confidence":90}]

## 会话消息
{{MESSAGES}}

输出（仅返回 JSON）:
"#;

/// 判重 prompt：对每个原子记忆给出写入决策
const JUDGE_PROMPT: &str = r#"你是长期记忆写入决策器。对每个待写入的原子记忆，结合语义召回的历史记忆，决定如何处理。

## 决策类型
- ADD: 新记忆，与历史无重复
- UPDATE: 与某条历史记忆语义相同但内容更准确/更完整，合并改写该条（target_id 必填）
- NONE: 与历史记忆完全重复，丢弃
- DEPRECATED: 某条历史记忆已过时（被新事实替代），标记该条废弃（target_id 必填）

## 规则
1. 优先复用已有记忆：能 UPDATE 就不要 ADD，避免存多份重复事实
2. UPDATE 的 message 给出合并后的完整陈述句，不是简单覆盖
3. 新事实与旧事实冲突时（如服务器 IP 变更），对旧条 DEPRECATED，同时对新事实 ADD
4. confidence 为 0-100；低于 60 的记忆将被丢弃，请谨慎给分
5. 无法判断时返回 NONE

## 示例
历史记忆: [{"id":12,"message":"我的服务器在 220.224.14.12","confidence":90}]
原子记忆: [{"index":1,"message":"我的服务器迁移到了 220.224.14.14","confidence":85}]
输出: [{"index":1,"decision":"DEPRECATED","target_id":12},{"index":1,"decision":"ADD","message":"用户的服务器 IP 为 220.224.14.14","confidence":85}]

## 历史记忆（每个原子记忆后附其语义召回结果）
{{RECALLS}}

## 待写入的原子记忆
{{ATOMICS}}

## 输出格式（仅返回 JSON 数组，可对同一 index 给出多条决策）
[{"index":1,"decision":"ADD","message":"...","confidence":85}]

输出（仅返回 JSON）:
"#;

/// 提取结果原始 JSON 项
#[derive(Debug, Deserialize)]
struct RawAtomic {
    category: String,
    message: String,
    #[serde(default)]
    confidence: Option<f64>,
}

/// 判重结果原始 JSON 项
#[derive(Debug, Deserialize)]
struct RawJudge {
    index: i64,
    decision: String,
    #[serde(default)]
    target_id: Option<i64>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    confidence: Option<f64>,
}

/// 单条判重决策
#[derive(Debug, Clone, PartialEq)]
pub struct JudgeItem {
    /// 对应的原子记忆下标（0-based）
    pub index: usize,
    /// 写入决策
    pub decision: WriteDecision,
    /// UPDATE / DEPRECATED 的目标条目 id
    pub target_id: Option<i64>,
    /// ADD / UPDATE 的最终正文
    pub message: Option<String>,
    /// ADD / UPDATE 的最终置信度
    pub confidence: Option<f64>,
}

/// 长期记忆 LLM（提取 + 判重）
pub struct LongMemoryLlm {
    client: Arc<openai::CompletionsClient>,
    model: String,
}

impl LongMemoryLlm {
    pub fn new(client: Arc<openai::CompletionsClient>, model: impl Into<String>) -> Self {
        Self {
            client,
            model: model.into(),
        }
    }

    /// 从 Agent 配置的 AiApi 构建（与主链路同源配置）
    pub fn from_ai_api(ai_api: &AiApi, model: impl Into<String>) -> Self {
        if ai_api.completions_path != "/v1/chat/completions" {
            tracing::warn!(
                "[LongMemoryLlm] rig CompletionsClient 不支持自定义 completions-path: {}, 将使用 /chat/completions",
                ai_api.completions_path
            );
        }
        let client = openai::Client::builder()
            .base_url(&ai_api.base_url)
            .api_key(&ai_api.api_key)
            .build()
            .expect("构建 openai Client 失败")
            .completions_api();
        Self::new(Arc::new(client), model)
    }

    /// 从会话消息中提取原子记忆（失败返回空列表）
    pub async fn extract(&self, messages: &[String]) -> Vec<AtomicMemory> {
        if messages.is_empty() {
            return Vec::new();
        }
        let numbered = messages
            .iter()
            .enumerate()
            .map(|(i, m)| format!("index_{:02}: {}", i + 1, m))
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = EXTRACT_PROMPT.replace("{{MESSAGES}}", &numbered);

        let agent = self
            .client
            .agent(&self.model)
            .preamble(&prompt)
            .temperature(0.1)
            .default_max_turns(1)
            .build();

        match agent.prompt("请按上述规则提取原子记忆，仅返回 JSON 数组。").await {
            Ok(text) => Self::parse_atomics(&text),
            Err(e) => {
                tracing::warn!("[LongMemoryLlm] 提取调用失败: {}", e);
                Vec::new()
            }
        }
    }

    /// 对原子记忆给出写入决策（失败返回空列表）
    pub async fn judge(
        &self,
        atomics: &[AtomicMemory],
        recalls: &[Vec<LongMemoryEntry>],
    ) -> Vec<JudgeItem> {
        if atomics.is_empty() {
            return Vec::new();
        }
        let atomics_json = atomics
            .iter()
            .enumerate()
            .map(|(i, a)| {
                serde_json::json!({
                    "index": i + 1,
                    "category": a.category.as_str(),
                    "message": a.message,
                    "confidence": a.confidence,
                })
            })
            .collect::<Vec<_>>();
        let recalls_json = recalls
            .iter()
            .enumerate()
            .map(|(i, list)| {
                let items = list
                    .iter()
                    .map(|e| {
                        serde_json::json!({
                            "id": e.id,
                            "message": e.message,
                            "confidence": e.confidence,
                        })
                    })
                    .collect::<Vec<_>>();
                serde_json::json!({ "index": i + 1, "recalls": items })
            })
            .collect::<Vec<_>>();

        let prompt = JUDGE_PROMPT
            .replace("{{RECALLS}}", &serde_json::to_string(&recalls_json).unwrap_or_default())
            .replace("{{ATOMICS}}", &serde_json::to_string(&atomics_json).unwrap_or_default());

        let agent = self
            .client
            .agent(&self.model)
            .preamble(&prompt)
            .temperature(0.1)
            .default_max_turns(1)
            .build();

        match agent.prompt("请按上述规则给出写入决策，仅返回 JSON 数组。").await {
            Ok(text) => Self::parse_judges(&text, atomics.len()),
            Err(e) => {
                tracing::warn!("[LongMemoryLlm] 判重调用失败: {}", e);
                Vec::new()
            }
        }
    }

    /// 解析提取结果（1-based index 由 prompt 约定，内部转 0-based 不适用，仅解原样）
    fn parse_atomics(text: &str) -> Vec<AtomicMemory> {
        let Some(json) = extract_json(text) else {
            tracing::warn!("[LongMemoryLlm] 提取结果未匹配到 JSON 数组");
            return Vec::new();
        };
        let Ok(items) = serde_json::from_str::<Vec<RawAtomic>>(&json) else {
            tracing::warn!("[LongMemoryLlm] 提取结果 JSON 解析失败: {}", json);
            return Vec::new();
        };
        items
            .into_iter()
            .filter(|a| !a.message.trim().is_empty())
            .map(|a| AtomicMemory {
                category: MemoryCategory::parse(&a.category),
                message: a.message.trim().to_string(),
                confidence: a.confidence.unwrap_or(60.0).clamp(0.0, 100.0),
            })
            .collect()
    }

    /// 解析判重结果，index 由 1-based 转 0-based，越界项丢弃
    fn parse_judges(text: &str, atomics_len: usize) -> Vec<JudgeItem> {
        let Some(json) = extract_json(text) else {
            tracing::warn!("[LongMemoryLlm] 判重结果未匹配到 JSON 数组");
            return Vec::new();
        };
        let Ok(items) = serde_json::from_str::<Vec<RawJudge>>(&json) else {
            tracing::warn!("[LongMemoryLlm] 判重结果 JSON 解析失败: {}", json);
            return Vec::new();
        };
        items
            .into_iter()
            .filter_map(|j| {
                if j.index <= 0 || (j.index as usize) > atomics_len {
                    return None;
                }
                let decision = match j.decision.to_ascii_uppercase().as_str() {
                    "ADD" => WriteDecision::Add,
                    "UPDATE" => WriteDecision::Update,
                    "DEPRECATED" => WriteDecision::Deprecated,
                    _ => WriteDecision::None,
                };
                Some(JudgeItem {
                    index: (j.index as usize) - 1,
                    decision,
                    target_id: j.target_id,
                    message: j.message.map(|m| m.trim().to_string()),
                    confidence: j.confidence.map(|c| c.clamp(0.0, 100.0)),
                })
            })
            .collect()
    }
}

/// 从 LLM 原始文本中提取首个 JSON 数组（兼容外层包裹噪声）
fn extract_json(text: &str) -> Option<String> {
    let re = Regex::new(r"(?s)(\[.*\]|\{.*\})").ok()?;
    re.find(text).map(|m| m.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_atomics_valid() {
        let items = LongMemoryLlm::parse_atomics(
            r#"[{"category":"fact","message":"服务器 IP 为 1.2.3.4","confidence":90}]"#,
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].category, MemoryCategory::Fact);
        assert_eq!(items[0].confidence, 90.0);
    }

    #[test]
    fn parse_atomics_with_noise_and_empty() {
        let items = LongMemoryLlm::parse_atomics("好的：\n[]\n以上");
        assert!(items.is_empty());
        let items = LongMemoryLlm::parse_atomics("无法提取");
        assert!(items.is_empty());
    }

    #[test]
    fn parse_judges_index_and_decision() {
        let items = LongMemoryLlm::parse_judges(
            r#"[{"index":1,"decision":"ADD","message":"x","confidence":80},{"index":3,"decision":"NONE"}]"#,
            2,
        );
        // index=3 越界被丢弃
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].index, 0);
        assert_eq!(items[0].decision, WriteDecision::Add);
    }
}
