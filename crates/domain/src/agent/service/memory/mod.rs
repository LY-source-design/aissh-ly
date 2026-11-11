//! memory — 记忆模块
//!
//! 分层承载"跨请求 / 跨重启"的记忆能力:
//! - [sessionmemory](sessionmemory):会话记忆(原 context/memory 迁移而来),
//!   含 `SessionMemoryMessage` 值对象、`SessionMemoryRepository` 端口、`SessionMeta`;
//! - [longmemory](longmemory):长期记忆(事实型知识库,见 `plan-long-term-memory-module.md`),
//!   含 `LongMemory` / `MemoryRecallTrace` 值对象、`LongMemoryRepository` 端口。

pub mod longmemory;
pub mod sessionmemory;
