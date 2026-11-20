//! armory/matter — MCP 工具工厂 + 技能（对应 Java armory/matter 包）
//!
//! 对应 Java 端:
//!   matter/mcp/client/{factory,impl}  → 本模块 mcp/
//!   matter/mcp/server/                 → 后续独立任务（MCP 服务端暴露）
//!   matter/skills/                     → 本模块 skills/（Skills 技能书,渐进披露）

pub mod mcp;
pub mod skills;
pub mod sub_agent;
