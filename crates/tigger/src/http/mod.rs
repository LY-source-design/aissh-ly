// http：HTTP 路由和 handler

pub mod agent_controller;
pub mod dto;

use axum::Router;
use agent_controller::{AppState, agent_routes};

/// 创建完整 HTTP 路由（agent_routes 已自带 /api/v1 前缀）
pub fn router(state: AppState) -> Router {
    Router::new()
        .merge(agent_routes())
        .with_state(state)
}
