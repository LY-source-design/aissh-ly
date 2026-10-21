//! matter/mcp/server — 本地 MCP 工具(进程内 DynamicTool)实现
//!
//! 对应 Java 端 matter/mcp/server/:
//!   SshExecuteMcpService.java → ssh_tool.rs
//!   方案选择(前端交互)     → choose_tool.rs
//!
//! 这些工具以 local 类型 MCP 在 yml 中声明(name 为注册键),
//! app 启动阶段注册到 LocalToolRegistry,装配期由 init_local_tools()
//! 收集为 DynamicTool,经 .dynamic_tools() 注入 rig Agent。

pub mod ssh_tool;
pub mod choose_tool;

pub use ssh_tool::{build_ssh_execute_tool, build_ssh_execute_tool_v2};
pub use choose_tool::build_choose_tool;
