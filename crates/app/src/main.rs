// app：应用启动入口
// 完整装配链路：加载配置 → ArmoryFactory → init_nodes → async accept_armory_agents
// （含 MCP 工具初始化）→ 注册到 AgentRegistry → axum serve

use std::path::PathBuf;
use std::sync::Arc;

use domain::agent::service::armory::{ArmoryFactory, ArmoryService};
use domain::agent::AgentConfigRepository;
use infrastructure::adapter::repository::config_yml::YamlAgentConfigRepository;
use tigger::{AppState, router};
use tracing::{error, info};

/// 启动时从 yml 加载 agent 配置
fn load_agent_configs() -> Result<Vec<domain::agent::model::valobj::agent_config::AgentConfig>, Box<dyn std::error::Error + Send + Sync>> {
    let manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("infrastructure")
        .join("resources")
        .join("agent_config")
        .join("agents.yml");

    let repo = YamlAgentConfigRepository::new(manifest_path);
    let config_map = repo.load_all()?;

    // HashMap → Vec（取 value）
    Ok(config_map.into_values().collect())
}

#[tokio::main]
async fn main() {
    // 初始化日志（默认 INFO，可通过 RUST_LOG 环境变量覆盖）
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    // === Step 1: 加载 agent 配置 ===
    let configs = match load_agent_configs() {
        Ok(c) => c,
        Err(e) => {
            error!("❌ 加载 agent 配置失败: {}", e);
            return;
        }
    };
    info!("📂 加载了 {} 个 agent 配置", configs.len());

    // === Step 2: 创建 ArmoryFactory + 初始化责任链节点 ===
    let factory = Arc::new(ArmoryFactory::new());
    factory.init_nodes();
    info!("🔧 ArmoryFactory 初始化完成");

    // === Step 3: async 装配所有 agent（含 MCP 工具初始化）===
    // accept_armory_agents 内部会先 async 连接 MCP 服务器（Streamable HTTP / Legacy SSE / Stdio）,
    // 再启动同步责任链完成 Agent 构建
    let service = ArmoryService::new(factory.clone());
    if let Err(e) = service.accept_armory_agents(configs).await {
        error!("❌ Agent 装配失败: {}", e);
        return;
    }
    info!(
        "✅ Agent 装配完成,共注册 {} 个 agent,{} 个 MCP RunningService",
        factory.agent_registry().len(),
        factory.mcp_registry().len()
    );

    // === Step 4: 构建 AppState + 启动 axum ===
    let state = AppState {
        registry: factory.agent_registry().clone(),
        _factory: factory.clone(), // 持有 ArmoryFactory 生命周期 = App 生命周期
    };

    let app = router(state);

    let listener = match tokio::net::TcpListener::bind("0.0.0.0:3000").await {
        Ok(l) => l,
        Err(e) => {
            error!(err = %e, "Failed to bind port 3000");
            return;
        }
    };

    info!("🚀 Server running at http://localhost:3000");

    if let Err(e) = axum::serve(listener, app).await {
        error!(err = %e, "Server exited with error");
    }
}
