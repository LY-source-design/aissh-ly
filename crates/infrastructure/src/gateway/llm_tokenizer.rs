//! gateway::llm_tokenizer — jieba 中文分词（`TokenizerPort` 实现）
//!
//! `Jieba` 初始化会加载内置词库（数十 MB），启动期构造一次、全程共享；
//! 分词在 `spawn_blocking` 中执行，避免占用 async 工作线程。

use std::sync::Arc;

use async_trait::async_trait;
use jieba_rs::Jieba;

use domain::agent::adapter::port::TokenizerPort;

/// jieba 分词器
pub struct JiebaTokenizer {
    jieba: Arc<Jieba>,
}

impl JiebaTokenizer {
    /// 构造（加载词库，建议在 main 装配期调用一次）
    pub fn new() -> Self {
        Self {
            jieba: Arc::new(Jieba::new()),
        }
    }
}

impl Default for JiebaTokenizer {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TokenizerPort for JiebaTokenizer {
    async fn tokenize(&self, text: &str) -> anyhow::Result<Vec<String>> {
        let jieba = self.jieba.clone();
        let text = text.to_string();
        Ok(tokio::task::spawn_blocking(move || tokenize_text(&jieba, &text)).await?)
    }
}

/// 分词实现（去空白/标点、转小写、去重）
fn tokenize_text(jieba: &Jieba, text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in jieba.cut(text, false) {
        let t = token.trim().to_lowercase();
        if t.is_empty() || !t.chars().any(|c| c.is_alphanumeric()) {
            continue;
        }
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_chinese_and_english() {
        let t = JiebaTokenizer::new();
        let tokens = tokenize_text(&t.jieba, "MySQL 端口是 3307");
        assert!(tokens.contains(&"mysql".to_string()));
        assert!(tokens.contains(&"3307".to_string()));
        assert!(tokens.contains(&"端口".to_string()));
        // 标点/空白被过滤
        assert!(!tokens.iter().any(|s| s.trim().is_empty()));
    }

    #[test]
    fn tokenize_empty() {
        let t = JiebaTokenizer::new();
        assert!(tokenize_text(&t.jieba, "").is_empty());
        assert!(tokenize_text(&t.jieba, "，。 ").is_empty());
    }
}
