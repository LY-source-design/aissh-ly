// app：应用启动入口，负责启动 axum 和配置 infrastructure

use std::path::PathBuf;

use domain::agent::{AgentConfigRepository, AgentConfigService};
use infrastructure::adapter::repository::config_yml::YamlAgentConfigRepository;
use tigger::router;
use tracing::{error, info};

/// 启动时从 yml 加载 agent 配置，构造 AgentConfigService
fn load_agent_configs() -> Result<AgentConfigService, Box<dyn std::error::Error + Send + Sync>> {
    let manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("infrastructure")
        .join("resources")
        .join("agent_config")
        .join("agents.yml");

    let repo = YamlAgentConfigRepository::new(manifest_path);
    let configs = repo.load_all()?;

    Ok(AgentConfigService::new(configs))
}

#[tokio::main]
async fn main() {
    // 初始化日志（默认 INFO，可通过 RUST_LOG 环境变量覆盖，如 RUST_LOG=debug,axum=info）
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    // 启动时加载 agent 配置
    let agent_config_service = match load_agent_configs() {
        Ok(svc) => svc,
        Err(e) => {
            error!("❌ 加载 agent 配置失败: {}", e);
            return;
        }
    };

    // TODO: agent_config_service 后续通过 axum::State 或构造函数传给 tigger/domain service

    let _ = agent_config_service; // 暂时持有，后续注入

    let app = router();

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
