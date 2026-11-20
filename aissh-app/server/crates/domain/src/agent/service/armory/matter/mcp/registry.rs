//! matter/mcp/registry — McpClientRegistry
//!
//! 持有所有已构建的 RunningService 防 drop。
//! Rust 与 Java 不同:Java 的 McpSyncClient 被 Spring 容器管理生命周期,
//! Rust 需要显式持有 Arc<RunningService> 防止连接被 drop。

use std::sync::Arc;
use std::any::Any;

use parking_lot::RwLock;
use rmcp::service::{RoleClient, RunningService};

/// MCP 客户端注册表 — 持有所有 RunningService 防 drop
pub struct McpClientRegistry {
    clients: RwLock<Vec<Arc<dyn Any + Send + Sync>>>,
}

impl McpClientRegistry {
    pub fn new() -> Self {
        Self {
            clients: RwLock::new(Vec::new()),
        }
    }

    /// 注册一个 RunningService,返回 peer clone 供 rig 使用
    pub fn register<S: rmcp::Service<RoleClient> + 'static>(
        &self,
        service: RunningService<RoleClient, S>,
    ) -> rmcp::service::ServerSink {
        let peer = service.peer().clone();
        self.clients.write().push(Arc::new(service));
        peer
    }

    pub fn len(&self) -> usize {
        self.clients.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for McpClientRegistry {
    fn default() -> Self {
        Self::new()
    }
}
