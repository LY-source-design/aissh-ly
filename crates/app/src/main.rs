// app：应用启动入口，负责启动 axum 和配置 infrastructure

use tigger::router;
use tracing::{error, info};

#[tokio::main]
async fn main() {
    // 初始化日志（默认 INFO，可通过 RUST_LOG 环境变量覆盖，如 RUST_LOG=debug,axum=info）
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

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
