//! system_info — 系统信息富化提供者
//!
//! 在消息执行前提前执行 `pwd` + `uname -a`，获取当前目录和服务器型号，
//! 注入消息前缀，让 LLM 感知运行环境。
//!
//! 依赖 SSH：复用 ai agent 执行 SSH 工具的同一 terminal_session_id 通道，
//! 通过 SshTerminalService::execute_command 执行命令，不另建 SSH session。

use std::sync::Arc;

use async_trait::async_trait;

use crate::agent::service::context::provider::{ContextProvider, EnrichContext};
use crate::ssh::SshTerminalService;

/// 系统信息富化提供者
///
/// 通过 SSH 终端执行 pwd / uname -a，将结果作为前缀注入用户消息。
pub struct SystemInfoContextProvider {
    terminal: Arc<SshTerminalService>,
}

impl SystemInfoContextProvider {
    pub fn new(terminal: Arc<SshTerminalService>) -> Self {
        Self { terminal }
    }
}

#[async_trait]
impl ContextProvider for SystemInfoContextProvider {
    /// order=100，优先级高，先于其他 provider 执行
    fn order(&self) -> i32 {
        100
    }

    async fn enrich(&self, message: &str, ctx: &EnrichContext) -> anyhow::Result<String> {
        // 无 terminal_session_id 时无法执行 SSH 命令，直接返回原消息
        let tid = match &ctx.terminal_session_id {
            Some(tid) => tid,
            None => return Ok(message.to_string()),
        };

        // 复用 ai agent 执行 SSH 工具的同一 terminal_session_id 通道
        // 执行 pwd 获取当前目录，失败时返回空字符串
        let cwd = self
            .terminal
            .execute_command(tid, "pwd")
            .await
            .unwrap_or_default();

        // 执行 uname -a 获取服务器型号，失败时返回空字符串
        let os = self
            .terminal
            .execute_command(tid, "uname -a")
            .await
            .unwrap_or_default();

        // 组装前缀 + 原始消息
        let prefix = format!(
            "[当前目录: {}]\n[服务器: {}]\n\n",
            cwd.trim(),
            os.trim()
        );
        Ok(format!("{}{}", prefix, message))
    }
}
