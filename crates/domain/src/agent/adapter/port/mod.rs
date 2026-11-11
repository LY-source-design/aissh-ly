// adapter::port — gateway 型适配端口（分词 / 向量嵌入）
// DDD：domain 只声明能力契约，具体技术（jieba / rig 等）在 infrastructure 侧。

use async_trait::async_trait;

/// 分词端口 — BM25 召回的查询/文档切词
#[async_trait]
pub trait TokenizerPort: Send + Sync {
    /// 文本 → 词元序列
    async fn tokenize(&self, text: &str) -> anyhow::Result<Vec<String>>;
}

/// 向量嵌入端口 — 语义召回 / 写入判重的向量化
#[async_trait]
pub trait EmbeddingPort: Send + Sync {
    /// 单文本 → 稠密向量
    async fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>>;

    /// 生成向量的模型名（落库 embedding_model，召回时维度/模型校验用）
    fn model_name(&self) -> &str;
}
