//! 框架层：通用设计模式
//!
//! 责任链框架从 infrastructure 搬到 domain（按用户要求：
//! "framework 应该在 domain"）。
//! 责任链属通用抽象，放在 domain 层供装配链和后续业务复用。

pub mod chain_of_responsibility;
