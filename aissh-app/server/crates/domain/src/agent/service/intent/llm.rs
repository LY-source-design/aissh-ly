//! intent/llm — LLM 意图分类器（第 2 层，100~500ms）
//!
//! 对标 walissh-server（Java）`LLMIntentClassifier`：
//! 复用 Agent 装配链路的 openai 配置构建独立无工具 ChatModel（temperature=0.1），
//! 中文 SSH 运维意图识别 prompt（13 类意图清单 + 5 个 few-shot），
//! 解析首个 {...} JSON；任何失败降级 UNKNOWN(conf=0)。
//!
//! 与 Java 的差异（裁剪）：上下文描述只含「最近意图」，去掉「进行中任务/当前步骤」。

use std::collections::HashMap;
use std::sync::Arc;

use regex::Regex;
use rig::client::AgentClientExt;
use rig::completion::Prompt;
use rig::providers::openai;
use serde::Deserialize;

use super::model::{IntentResult, IntentType};
use crate::agent::model::valobj::agent_config::AiApi;

/// LLM 意图分类 Prompt 模板（对标 Java `CLASSIFY_PROMPT_TEMPLATE`）。
/// 占位符 {{CONTEXT}} / {{MESSAGE}} 运行期替换。
const CLASSIFY_PROMPT: &str = r#"你是一个 SSH 运维场景的意图识别系统。分析用户输入，返回 JSON 格式的意图分类结果。

## 意图类型
- DIAGNOSE: 诊断问题（服务挂了、报错、异常排查）
- CONFIGURE: 配置修改（改配置文件、调参数）
- DEPLOY: 部署操作（部署、发布、回滚）
- MONITOR: 监控查看（看日志、查状态、看资源使用）
- SECURITY: 安全相关（防火墙、权限、证书）
- BACKUP: 备份恢复（备份数据、恢复数据）
- EXECUTE: 直接执行（帮我跑某命令）
- COMPOUND: 复合指令（同时包含多个意图，如"看下502是不是因为改了配置"）
- EXPLAIN: 解释说明（这个命令什么意思）
- SEARCH: 搜索查找（找文件、查进程）
- CHAT: 闲聊
- CONTINUE: 继续上一个任务
- UNKNOWN: 无法判断，无法判断时请返回 UNKNOWN 并将 confidence 设为 0

## 输出格式（仅返回 JSON，无其他内容）
{"intent":"类型","confidence":0.0-1.0,"entities":{"key":"value"},"candidates":["次选意图1","次选意图2"]}
当输入明显跨多个意图时 intent 返回 COMPOUND，candidates 列出涉及的具体意图（按可能性排序）。

## 示例
输入: "nginx 502了，帮我看看"
输出: {"intent":"DIAGNOSE","confidence":0.95,"entities":{"service":"nginx","error":"502"},"candidates":["MONITOR"]}

输入: "帮我改下 redis 的 maxmemory 配置"
输出: {"intent":"CONFIGURE","confidence":0.9,"entities":{"service":"redis","config":"maxmemory"},"candidates":[]}

输入: "看下服务器磁盘使用情况"
输出: {"intent":"MONITOR","confidence":0.9,"entities":{"resource":"disk"},"candidates":[]}

输入: "这个命令 awk '{print $1}' access.log 是什么意思"
输出: {"intent":"EXPLAIN","confidence":0.95,"entities":{"command":"awk"},"candidates":[]}

输入: "看下 nginx 502 是不是因为我刚改了 redis 配置导致连接池打满"
输出: {"intent":"COMPOUND","confidence":0.85,"entities":{"service":"nginx","error":"502"},"candidates":["DIAGNOSE","MONITOR","CONFIGURE"]}

## 对话上下文（最近意图历史）
{{CONTEXT}}

## 待分类的用户输入
"{{MESSAGE}}"

输出（仅返回 JSON）:
"#;

/// LLM 原始响应的 JSON 结构（candidates 为字符串列表，对齐 Java few-shot 示例）
#[derive(Debug, Deserialize)]
struct RawResponse {
    intent: String,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    entities: Option<HashMap<String, String>>,
    #[serde(default)]
    candidates: Option<Vec<String>>,
}

/// LLM 意图分类器。
///
/// 独立 rig Agent（无工具回调、default_max_turns=1），与主 Agent 的 ChatModel 隔离，
/// 避免意图识别意外触发工具执行。
pub struct LLMIntentClassifier {
    client: Arc<openai::CompletionsClient>,
    model: String,
}

impl LLMIntentClassifier {
    pub fn new(client: Arc<openai::CompletionsClient>, model: impl Into<String>) -> Self {
        Self {
            client,
            model: model.into(),
        }
    }

    /// 从 Agent 配置的 AiApi 构建（复用装配链路同源配置，避免 app 层直接依赖 rig）。
    /// 对标 Java `configure(OpenAiApi, modelName)`。
    pub fn from_ai_api(ai_api: &AiApi, model: impl Into<String>) -> Self {
        // rig 的 CompletionsClient 固定使用 /chat/completions，不支持自定义路径
        if ai_api.completions_path != "/v1/chat/completions" {
            tracing::warn!(
                "[LLMIntentClassifier] rig CompletionsClient 不支持自定义 completions-path: {}, 将使用 /chat/completions",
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

    /// LLM 分类：组装上下文（最近意图）→ 渲染 prompt → 调用 → 解析。
    /// chatModel 未注入或调用异常都降级 UNKNOWN，保证不阻塞主流程。
    pub async fn classify(&self, message: &str, recent_intents: &[IntentType]) -> IntentResult {
        // 上下文描述：最近意图（全窗口，对齐 Java getRecentIntents() 不做截断）；为空则"无"
        let context_desc = if recent_intents.is_empty() {
            "无".to_string()
        } else {
            format!(
                "最近意图: {}",
                recent_intents
                    .iter()
                    .map(|t| t.code())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let prompt = CLASSIFY_PROMPT
            .replace("{{CONTEXT}}", &context_desc)
            .replace("{{MESSAGE}}", message);

        // 独立无工具 Agent：preamble + temperature=0.1 + 单轮，仿 PlannerAgentBuilder 先例
        let agent = self
            .client
            .agent(&self.model)
            .preamble(&prompt)
            .temperature(0.1)
            .default_max_turns(1)
            .build();

        match agent.prompt(message).await {
            Ok(text) => Self::parse_response(&text),
            Err(e) => {
                tracing::warn!("[LLMIntentClassifier] 调用失败,降级 UNKNOWN: {}", e);
                IntentResult::new(IntentType::Unknown, 0.0)
            }
        }
    }

    /// 从 LLM 原始文本中提取首个 JSON 对象并解析；任一环节失败均降级 UNKNOWN。
    ///
    /// 口径对标 Java `parseResponse`（275-316 行）：
    /// - 正则提取首个 `{...}`（DOTALL 贪婪，与 Java `(?s).*?(\{.*}).*` 等价）
    /// - intent 经 from_code 大小写不敏感解析，失败 → UNKNOWN
    /// - confidence 缺省 **0.5**（Java `: 0.5`），clamp 到 [0,1]
    /// - candidates 为字符串列表：过滤无效意图、顺序去重
    /// - 解析成功/失败均记录 raw_response
    fn parse_response(text: &str) -> IntentResult {
        let re = match Regex::new(r"(?s)\{.*\}") {
            Ok(re) => re,
            Err(_) => {
                return IntentResult::new(IntentType::Unknown, 0.0)
                    .with_raw_response(Some(text.to_string()))
            }
        };
        let Some(json) = re.find(text).map(|m| m.as_str()) else {
            return IntentResult::new(IntentType::Unknown, 0.0)
                .with_raw_response(Some(text.to_string()));
        };
        let Ok(parsed) = serde_json::from_str::<RawResponse>(json) else {
            return IntentResult::new(IntentType::Unknown, 0.0)
                .with_raw_response(Some(text.to_string()));
        };

        let intent = IntentType::from_code(&parsed.intent).unwrap_or(IntentType::Unknown);
        let confidence = parsed.confidence.unwrap_or(0.5).clamp(0.0, 1.0);
        let entities = parsed.entities.unwrap_or_default();
        let candidates: Vec<IntentType> = parsed
            .candidates
            .unwrap_or_default()
            .iter()
            .filter_map(|c| IntentType::from_code(c))
            .fold(Vec::new(), |mut acc, t| {
                if !acc.contains(&t) {
                    acc.push(t);
                }
                acc
            });

        IntentResult::new(intent, confidence)
            .with_entities(entities)
            .with_candidates(candidates)
            .with_raw_response(Some(text.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_json() {
        let r = LLMIntentClassifier::parse_response(
            r#"{"intent":"DIAGNOSE","confidence":0.95,"entities":{"service":"nginx"},"candidates":["MONITOR"]}"#,
        );
        assert_eq!(r.intent, IntentType::Diagnose);
        assert!((r.confidence - 0.95).abs() < 1e-9);
        assert_eq!(r.entities.get("service").map(String::as_str), Some("nginx"));
        assert_eq!(r.candidate_intents, vec![IntentType::Monitor]);
        assert!(r.raw_response.is_some());
    }

    #[test]
    fn parse_json_with_surrounding_noise() {
        let r = LLMIntentClassifier::parse_response(
            "好的，结果如下：\n{\"intent\": \"CONFIGURE\", \"confidence\": 0.9, \"candidates\": []}\n以上。",
        );
        assert_eq!(r.intent, IntentType::Configure);
        assert!((r.confidence - 0.9).abs() < 1e-9);
    }

    #[test]
    fn parse_invalid_json_degrades_to_unknown() {
        let r = LLMIntentClassifier::parse_response("I think this is a monitoring task...");
        assert_eq!(r.intent, IntentType::Unknown);
        assert_eq!(r.confidence, 0.0);
    }

    #[test]
    fn parse_case_insensitive_and_unknown_intent() {
        let r = LLMIntentClassifier::parse_response(r#"{"intent":"diagnose","confidence":0.6}"#);
        assert_eq!(r.intent, IntentType::Diagnose);
        let r = LLMIntentClassifier::parse_response(r#"{"intent":"WHATEVER","confidence":0.6}"#);
        assert_eq!(r.intent, IntentType::Unknown);
        // intent 无效但 confidence 仍按缺省/解析值保留
        assert!((r.confidence - 0.6).abs() < 1e-9);
    }

    #[test]
    fn parse_confidence_default_and_clamp() {
        // 缺省 confidence → 0.5（对齐 Java）
        let r = LLMIntentClassifier::parse_response(r#"{"intent":"CHAT"}"#);
        assert!((r.confidence - 0.5).abs() < 1e-9);
        // 超范围 clamp
        let r = LLMIntentClassifier::parse_response(r#"{"intent":"CHAT","confidence":1.7}"#);
        assert!((r.confidence - 1.0).abs() < 1e-9);
    }

    #[test]
    fn parse_candidates_dedup_and_filter_invalid() {
        let r = LLMIntentClassifier::parse_response(
            r#"{"intent":"COMPOUND","confidence":0.85,"candidates":["DIAGNOSE","MONITOR","DIAGNOSE","BOGUS"]}"#,
        );
        assert_eq!(
            r.candidate_intents,
            vec![IntentType::Diagnose, IntentType::Monitor],
            "无效值剔除 + 顺序去重"
        );
    }

    #[test]
    fn parse_compound_few_shot_shape() {
        let r = LLMIntentClassifier::parse_response(
            r#"{"intent":"COMPOUND","confidence":0.85,"entities":{"service":"nginx","error":"502"},"candidates":["DIAGNOSE","MONITOR","CONFIGURE"]}"#,
        );
        assert_eq!(r.intent, IntentType::Compound);
        assert_eq!(
            r.candidate_intents,
            vec![IntentType::Diagnose, IntentType::Monitor, IntentType::Configure]
        );
    }
}
