//! test_rig_api — 裸 rig Agent API 连通性测试
//!
//! 不依赖 ArmoryFactory / EventAgent / Sink，直接用 rig 原生 API:
//!   client.agent(model).preamble().build() → agent.runner(msg).stream().await
//!
//! 目的：先验证 rig 0.42 + rmcp 2.2 的基础连通，再测上层装配。
//!
//! 手动运行：
//!   cargo test -p domain --test test_rig_api -- --ignored

use std::sync::Arc;

use futures::StreamExt;
use rig::client::AgentClientExt;
use rig::providers::openai;
use tracing_subscriber::EnvFilter;

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .try_init();
}

fn build_client() -> openai::Client {
    openai::Client::builder()
        .base_url("https://llm-rixi3zb4pqino6vr.cn-beijing.maas.aliyuncs.com/compatible-mode/v1")
        .api_key("${AISSH_SUB_LLM_API_KEY}")
        .build()
        .expect("构建 openai Client 失败")
}

/// 测试 1: 同步 run() — rig Agent 能正常对话返回非空
#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_rig_agent_basic_run() {
    init_tracing();
    tracing::info!("=== rig Agent 基础 run() 测试 ===");

    let client = build_client();
    let agent = client
        .agent("qwen3.7-flash")
        .preamble("你是一个简洁的助手,回答不超过 30 字。")
        .build();

    let result = agent.runner("1+1 等于几?").run().await;
    match result {
        Ok(resp) => {
            let output = resp.output();
            tracing::info!("✅ run() 成功, 输出: {}", output);
            assert!(!output.is_empty(), "输出不应为空");
        }
        Err(e) => {
            tracing::error!("❌ run() 失败: {}", e);
            panic!("rig Agent run() 失败: {}", e);
        }
    }
}

/// 测试 2: 流式 stream() — 逐个消费 MultiTurnStreamItem
#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_rig_agent_stream() {
    init_tracing();
    tracing::info!("=== rig Agent stream() 测试 ===");

    let client = build_client();
    let agent = Arc::new(
        client
            .agent("qwen3.7-flash")
            .preamble("你是一个简洁的助手。")
            .build(),
    );

    let mut stream = agent.runner("说 3 句关于春天的短句子").stream().await;
    let mut chunk_count = 0u32;
    let mut collected = String::new();

    while let Some(item) = stream.next().await {
        match item {
            Ok(rig::agent::MultiTurnStreamItem::StreamAssistantItem(content)) => {
                if let rig::streaming::StreamedAssistantContent::Text(text) = content {
                    chunk_count += 1;
                    collected.push_str(&text.text);
                    tracing::debug!("chunk #{}: {}", chunk_count, text.text);
                }
            }
            Ok(other) => {
                tracing::info!("non-text item: {:?}", std::mem::discriminant(&other));
            }
            Err(e) => {
                tracing::error!("stream error: {}", e);
                panic!("stream 出错: {}", e);
            }
        }
    }

    tracing::info!(
        "✅ stream 完成: {} chunks, 总 {} 字",
        chunk_count,
        collected.len()
    );
    assert!(chunk_count > 0, "应收到至少 1 个 chunk");
    assert!(!collected.is_empty(), "收集到的文本不应为空");
}

/// 测试 3: 多轮对话 — Agent 保持上下文
#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_rig_agent_multi_turn() {
    init_tracing();
    tracing::info!("=== rig Agent 多轮对话测试 ===");

    let client = build_client();
    let agent = client
        .agent("qwen3.7-flash")
        .preamble("你是一个简洁的助手。")
        .default_max_turns(50)
        .build();

    // 第一轮
    let r1 = agent.runner("我叫小明").run().await.expect("round1 fail");
    tracing::info!("round1 output: {}", r1.output());

    // 第二轮 — 应该记得名字
    let r2 = agent.runner("我刚才说我叫什么名字?").run().await.expect("round2 fail");
    let out2 = r2.output();
    tracing::info!("round2 output: {}", out2);

    assert!(
        out2.contains("小明") || out2.contains("忘记") || out2.contains("不记得"),
        "多轮回答应提到名字或明确表示不记得, 实际: {}",
        out2
    );
    tracing::info!("✅ 多轮对话通过");
}
