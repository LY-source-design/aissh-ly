//! gateway::dto::response_dto — SFTP 网关响应 DTO
//!
//! 内部传输对象：SftpGateway 返回，RusshFilePort 映射回 domain::ssh::entity::FileEntry。

use serde::{Deserialize, Serialize};

/// 文件条目（与 domain::ssh::entity::FileEntry 字段一一对应）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryDto {
    /// 文件名（不含路径）
    pub name: String,
    /// 规范化绝对路径
    pub path: String,
    /// 是否目录
    pub is_dir: bool,
    /// 文件大小（字节；目录为 0）
    pub size: u64,
    /// 修改时间（Unix 秒；远程未提供时为 None）
    pub modified_at: Option<i64>,
    /// 权限位（原始 mode；远程未提供时为 None）
    pub permissions: Option<u32>,
}

/// 列目录响应
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpListResponse {
    pub connection_id: String,
    /// 规范化后的目录绝对路径
    pub path: String,
    pub entries: Vec<FileEntryDto>,
}

/// 路径规范化响应
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpCanonicalizeResponse {
    pub connection_id: String,
    pub path: String,
}

/// 读取文件内容响应
///
/// 超 max_bytes 截断时 `truncated=true`，`size` 仍为远程文件总大小（未截断前）。
/// 规范化路径由调用方（domain 服务）持有，不在响应中重复回传。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpReadResponse {
    /// 读到的文本内容（二进制内容按 UTF-8 容错解码，非法字节替换为 U+FFFD）
    pub content: String,
    /// 远程文件总大小（未截断前）
    pub size: u64,
    /// 内容是否因超过 max_bytes 被截断
    pub truncated: bool,
}
