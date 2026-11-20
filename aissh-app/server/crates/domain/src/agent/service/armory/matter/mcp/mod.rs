//! matter/mcp — MCP 客户端工厂 + 三种传输实现
//!
//! 对应 Java 端 matter/mcp/client/:
//!   TooMcpCreateService.java          → client.rs (ToolMcpCreateService trait)
//!   factory/DefaultMcpClientFactory   → factory.rs (McpClientFactory)
//!   impl/LocalToolMcpCreateService    → local.rs
//!   impl/SSEToolMcpCreateService      → sse.rs
//!   impl/StdioToolMcpCreateService    → stdio.rs
//!
//! 关键简化: rig 0.42 已内置 rmcp_tools() 方法,直接传 Vec<rmcp::model::Tool>
//! + Peer<RoleClient> 即可,无需自己写 MCP→rig 适配层。

pub mod client;
pub mod factory;
pub mod local;
pub mod registry;
pub mod server;
pub mod sse;
pub mod sse_legacy;
pub mod stdio;

pub use client::ToolMcpCreateService;
pub use factory::McpClientFactory;
pub use local::LocalToolRegistry;
pub use registry::McpClientRegistry;
