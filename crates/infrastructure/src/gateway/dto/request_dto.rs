//! gateway::dto::request_dto — SFTP 网关请求 DTO
//!
//! 内部传输对象：adapter::port::ssh::RusshFilePort 构造后委托 SftpGateway。
//! 均带 connection_id，字段 camelCase 与 tigger 层 HTTP DTO 对齐。

use serde::{Deserialize, Serialize};

/// 列目录请求
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpListRequest {
    pub connection_id: String,
    pub path: String,
}

/// 路径规范化请求
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpCanonicalizeRequest {
    pub connection_id: String,
    pub path: String,
}

/// 上传请求（local_path -> remote_path）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpUploadRequest {
    pub connection_id: String,
    pub local_path: String,
    pub remote_path: String,
}

/// 下载请求（remote_path -> local_path）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpDownloadRequest {
    pub connection_id: String,
    pub remote_path: String,
    pub local_path: String,
}

/// 删除请求
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpRemoveRequest {
    pub connection_id: String,
    pub path: String,
    pub recursive: bool,
}

/// 重命名请求
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpRenameRequest {
    pub connection_id: String,
    pub old_path: String,
    pub new_path: String,
}

/// 新建目录请求
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpMkdirRequest {
    pub connection_id: String,
    pub path: String,
}

/// 读取文件内容请求（限量读：超过 max_bytes 截断）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpReadRequest {
    pub connection_id: String,
    pub path: String,
    pub max_bytes: u64,
}

/// 覆盖写文件内容请求（不存在则创建；父目录由网关按 mkdir -p 语义创建）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpWriteRequest {
    pub connection_id: String,
    pub remote_path: String,
    pub content: String,
}

/// 追加写文件内容请求（不存在则创建；写至末尾）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpAppendRequest {
    pub connection_id: String,
    pub remote_path: String,
    pub content: String,
}
