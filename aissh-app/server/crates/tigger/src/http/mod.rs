// http：HTTP 路由和 handler

pub mod agent_controller;
pub mod dto;
pub mod ssh_controller;
pub mod ui_tool_socket;

use axum::Router;
use tower_http::cors::CorsLayer;
use agent_controller::AppState;
use agent_controller::agent_routes;
use ssh_controller::ssh_routes;
use ui_tool_socket::ui_tool_routes;

/// 创建完整 HTTP 路由（各 *_routes 已自带 /api/v1 前缀）
///
/// 注入 CorsLayer::very_permissive，对齐 Java 侧 @CrossOrigin(origins = "*")，
/// 允许 Tauri dev webview（origin http://localhost:1420）跨域访问 http://localhost:8080
pub fn router(state: AppState) -> Router {
    Router::new()
        .merge(agent_routes())
        .merge(ssh_routes())
        .merge(ui_tool_routes())
        .layer(CorsLayer::very_permissive())
        .with_state(state)
}
