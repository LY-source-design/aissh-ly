//! adapter::port::ssh::file_port — SSH 文件管理端口的 russh(SFTP) 实现
//!
//! 委托 [`SftpGateway`] 执行真正的 SFTP 操作，本层只做 domain 实体 ↔ gateway DTO
//! 的双向映射，保持 domain 不感知协议细节。

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;

use domain::ssh::entity::{FileContent, FileEntry};
use domain::ssh::port::SshFilePort;

use crate::gateway::SftpGateway;
use crate::gateway::dto::request_dto::{
    SftpAppendRequest, SftpCanonicalizeRequest, SftpDownloadRequest, SftpListRequest,
    SftpMkdirRequest, SftpReadRequest, SftpRemoveRequest, SftpRenameRequest, SftpUploadRequest,
    SftpWriteRequest,
};
use crate::gateway::dto::response_dto::FileEntryDto;

/// SSH 文件管理端口的 russh(SFTP) 实现
pub struct RusshFilePort {
    gateway: Arc<SftpGateway>,
}

impl RusshFilePort {
    pub fn new(gateway: Arc<SftpGateway>) -> Self {
        RusshFilePort { gateway }
    }
}

/// gateway DTO → domain 实体
fn to_file_entry(dto: FileEntryDto) -> FileEntry {
    FileEntry {
        name: dto.name,
        path: dto.path,
        is_dir: dto.is_dir,
        size: dto.size,
        modified_at: dto.modified_at,
        permissions: dto.permissions,
    }
}

#[async_trait]
impl SshFilePort for RusshFilePort {
    async fn list_dir(
        &self,
        connection_id: &str,
        path: &str,
    ) -> Result<(String, Vec<FileEntry>)> {
        let response = self
            .gateway
            .list_dir(&SftpListRequest {
                connection_id: connection_id.to_string(),
                path: path.to_string(),
            })
            .await?;
        let entries = response
            .entries
            .into_iter()
            .map(to_file_entry)
            .collect::<Vec<_>>();
        Ok((response.path, entries))
    }

    async fn canonicalize(&self, connection_id: &str, path: &str) -> Result<String> {
        let response = self
            .gateway
            .canonicalize(&SftpCanonicalizeRequest {
                connection_id: connection_id.to_string(),
                path: path.to_string(),
            })
            .await?;
        Ok(response.path)
    }

    async fn upload_file(
        &self,
        connection_id: &str,
        local_path: &str,
        remote_path: &str,
    ) -> Result<()> {
        self.gateway
            .upload_file(&SftpUploadRequest {
                connection_id: connection_id.to_string(),
                local_path: local_path.to_string(),
                remote_path: remote_path.to_string(),
            })
            .await
    }

    async fn upload_dir(
        &self,
        connection_id: &str,
        local_dir: &str,
        remote_dir: &str,
    ) -> Result<()> {
        self.gateway
            .upload_dir(&SftpUploadRequest {
                connection_id: connection_id.to_string(),
                local_path: local_dir.to_string(),
                remote_path: remote_dir.to_string(),
            })
            .await
    }

    async fn download_file(
        &self,
        connection_id: &str,
        remote_path: &str,
        local_path: &str,
    ) -> Result<()> {
        self.gateway
            .download_file(&SftpDownloadRequest {
                connection_id: connection_id.to_string(),
                remote_path: remote_path.to_string(),
                local_path: local_path.to_string(),
            })
            .await
    }

    async fn remove(&self, connection_id: &str, path: &str, recursive: bool) -> Result<()> {
        self.gateway
            .remove(&SftpRemoveRequest {
                connection_id: connection_id.to_string(),
                path: path.to_string(),
                recursive,
            })
            .await
    }

    async fn rename(&self, connection_id: &str, old_path: &str, new_path: &str) -> Result<()> {
        self.gateway
            .rename(&SftpRenameRequest {
                connection_id: connection_id.to_string(),
                old_path: old_path.to_string(),
                new_path: new_path.to_string(),
            })
            .await
    }

    async fn create_dir(&self, connection_id: &str, path: &str) -> Result<()> {
        self.gateway
            .create_dir(&SftpMkdirRequest {
                connection_id: connection_id.to_string(),
                path: path.to_string(),
            })
            .await
    }

    async fn read_file(
        &self,
        connection_id: &str,
        path: &str,
        max_bytes: u64,
    ) -> Result<FileContent> {
        let response = self
            .gateway
            .read_file(&SftpReadRequest {
                connection_id: connection_id.to_string(),
                path: path.to_string(),
                max_bytes,
            })
            .await?;
        // path 由 domain 服务预先 canonicalize 后传入，原样回填实体
        Ok(FileContent {
            path: path.to_string(),
            content: response.content,
            size: response.size,
            truncated: response.truncated,
        })
    }

    async fn write_file(&self, connection_id: &str, path: &str, content: &str) -> Result<()> {
        self.gateway
            .write_file(&SftpWriteRequest {
                connection_id: connection_id.to_string(),
                remote_path: path.to_string(),
                content: content.to_string(),
            })
            .await
    }

    async fn append_file(&self, connection_id: &str, path: &str, content: &str) -> Result<()> {
        self.gateway
            .append_file(&SftpAppendRequest {
                connection_id: connection_id.to_string(),
                remote_path: path.to_string(),
                content: content.to_string(),
            })
            .await
    }
}
