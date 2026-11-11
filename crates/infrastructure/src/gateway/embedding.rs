//! gateway::embedding — OpenAI 兼容 `/embeddings` 向量化（`EmbeddingPort` 实现）
//!
//! 复用主链路同一套 `AiApi` 配置（base_url + api_key），经 rig 的 OpenAI Embeddings 能力调用。
//! 任意失败（网络/配额/维度异常）返回 Err，由上层降级为 BM25-only 召回。

use std::sync::Arc;

use async_trait::async_trait;
use rig::client::EmbeddingsClient;
use rig::embeddings::EmbeddingModel as _;
use rig::providers::openai;

use domain::agent::adapter::port::EmbeddingPort;
use domain::agent::model::valobj::agent_config::AiApi;

/// rig 向量化网关
pub struct EmbeddingGateway {
    client: Arc<openai::Client>,
    model: String,
}

impl EmbeddingGateway {
    /// 构造（base_url 应指向 OpenAI 兼容根，如 `http://host/v1`）
    pub fn new(ai_api: &AiApi, model: impl Into<String>) -> anyhow::Result<Self> {
        let client = openai::Client::builder()
            .base_url(&ai_api.base_url)
            .api_key(&ai_api.api_key)
            .build()?;
        Ok(Self {
            client: Arc::new(client),
            model: model.into(),
        })
    }
}

#[async_trait]
impl EmbeddingPort for EmbeddingGateway {
    async fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let model = self.client.embedding_model(&self.model);
        let embedding = model
            .embed_text(text)
            .await
            .map_err(|e| anyhow::anyhow!("embedding 调用失败: {e}"))?;
        Ok(embedding.vec.into_iter().map(|v| v as f32).collect())
    }

    fn model_name(&self) -> &str {
        &self.model
    }
}
