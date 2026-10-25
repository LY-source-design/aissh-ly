//! test_workflows — 三种 Workflow 集成测试
//!
//! 测试 Sequential / Loop / Parallel 工作流的:
//!   1. YAML 加载 → 装配责任链 → AgentRegistry 注册
//!   2. 从 registry 拿到 runner → 真实 API 对话 → 输出非空
//!
//! 手动运行:
//!   cargo test -p domain --test test_workflows -- --ignored
//!   cargo test -p domain --test test_workflows -- --ignored test_sequential

use std::path::PathBuf;
use std::sync::Arc;

use domain::agent::model::valobj::agent_config::AgentConfigWrapper;
use domain::agent::service::armory::factory::ArmoryFactory;
use domain::agent::service::armory::service::ArmoryService;
use tracing_subscriber::EnvFilter;

// ============================================================================
// 辅助函数
// ============================================================================

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .try_init();
}

fn load_yml(name: &str) -> domain::agent::model::valobj::agent_config::AgentConfig {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("infrastructure")
        .join("resources")
        .join(name);
    let content = std::fs::read_to_string(&path).expect(&format!("读取 {} 失败", name));
    let wrapper: AgentConfigWrapper = serde_yaml::from_str(&content).expect(&format!("解析 {} 失败", name));
    wrapper.config
}

async fn assemble(config: domain::agent::model::valobj::agent_config::AgentConfig) -> Arc<ArmoryFactory> {
    let factory = Arc::new(ArmoryFactory::new());
    factory.init_nodes();

    let service = ArmoryService::new(factory.clone());
    service.accept_armory_agents(vec![config]).await.expect("装配失败");

    let registry = factory.agent_registry();
    assert!(!registry.is_empty(), "装配后 AgentRegistry 不应为空");

    factory
}

async fn run_once(factory: &Arc<ArmoryFactory>, agent_id: &str, msg: &str) -> String {
    let vo = factory
        .agent_registry()
        .get(agent_id)
        .unwrap_or_else(|| panic!("Agent 未注册: {}", agent_id));

    tracing::info!("running agent_id={}, msg={}", agent_id, msg);
    vo.runner
        .run("test-user", "test-session", None, msg.to_string())
        .await
        .unwrap_or_else(|e| panic!("run 失败: {}", e))
}

// ============================================================================
// Sequential: 写博客 → 审博客 → 改博客
// ============================================================================

#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_sequential_blog_workflow() {
    init_tracing();
    tracing::info!("============ Sequential Blog Workflow ============");

    let config = load_yml("sequential-blog-workflow.yml");
    let agent_id = config.agent.agent_id.clone();

    let factory = assemble(config).await;
    let output = run_once(&factory, &agent_id, "请写一篇关于 Rust 异步编程的博客").await;

    tracing::info!("=== Sequential 输出总览 ===");
    tracing::info!("{}", output);
    tracing::info!("=== Sequential 输出结束 ({} 字) ===", output.len());

    assert!(!output.is_empty(), "Sequential 输出不应为空");
    assert!(output.len() > 200, "Sequential 输出应大于 200 字(三 agent 串联), 实际 {} 字", output.len());
    tracing::info!("✅ Sequential Blog Workflow 通过");
}

// ============================================================================
// Loop: coder 写代码 → reviewer 审查 → 循环直到 finish
// ============================================================================

#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_loop_code_workflow() {
    init_tracing();
    tracing::info!("============ Loop Code Workflow ============");

    let config = load_yml("loop-code-workflow.yml");
    let agent_id = config.agent.agent_id.clone();

    let factory = assemble(config).await;
    let output = run_once(
        &factory,
        &agent_id,
        "写一个 Rust 函数,计算字符串中每个字符出现的次数,返回 HashMap<char, usize>",
    ).await;

    tracing::info!("=== Loop 输出总览 ===");
    tracing::info!("{}", output);
    tracing::info!("=== Loop 输出结束 ({} 字) ===", output.len());

    assert!(!output.is_empty(), "Loop 输出不应为空");
    tracing::info!("✅ Loop Code Workflow 通过 (循环已自动收敛)");
}

// ============================================================================
// Parallel: writer-1 + writer-2 并行写博客
// ============================================================================

#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_parallel_blog_workflow() {
    init_tracing();
    tracing::info!("============ Parallel Blog Workflow ============");

    let config = load_yml("parallel-blog-workflow.yml");
    let agent_id = config.agent.agent_id.clone();

    let factory = assemble(config).await;
    let output = run_once(&factory, &agent_id, "用 Rust 和 Python 做对比,哪个适合写爬虫").await;

    tracing::info!("=== Parallel 输出总览 ===");
    tracing::info!("{}", output);
    tracing::info!("=== Parallel 输出结束 ({} 字) ===", output.len());

    assert!(!output.is_empty(), "Parallel 输出不应为空");
    assert!(output.contains("[Agent 0]") || output.contains("[Agent 1]"), "Parallel 应拼接两个 writer 的输出");
    tracing::info!("✅ Parallel Blog Workflow 通过");
}
