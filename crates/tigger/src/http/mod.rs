// http：HTTP 路由和 handler

use axum::{routing::get, Router};

/// 创建 HTTP 路由
pub fn router() -> Router {
    Router::new()
        .route("/hello", get(hello))
}

/// Hello 测试接口
async fn hello() -> &'static str {
    "Hello from tigger!"
}
