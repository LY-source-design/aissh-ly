//! 框架层占位
//!
//! 责任链等设计模式框架已统一在 domain 层:
//! `crate::domain::framework::chain_of_responsibility`
//!
//! infrastructure 依赖 domain,通过 `domain::framework::*` 访问。
