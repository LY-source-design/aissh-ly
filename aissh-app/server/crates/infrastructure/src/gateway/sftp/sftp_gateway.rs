//! gateway::sftp::sftp_gateway — 基于 russh-sftp 的远程文件操作网关
//!
//! 职责：复用 RusshSessionPort 中已建立的 SSH 连接，按需新开 sftp subsystem
//! channel，完成列目录 / 路径规范化 / 上传 / 下载 / 删除 / 重命名 / 新建目录。
//!
//! channel 策略：每个公开操作开一条独立 channel，用完即关；递归操作
//! （upload_dir / remove recursive）内部复用同一条 channel 走完整棵目录树。
//!
//! 路径约定：SFTP 线上协议固定使用 POSIX 风格分隔符 `/`，因此远程路径拼接
//! 一律走 [`join_remote`]，不使用 `std::path::Path::join`（Windows 下会产出 `\`）。

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use russh_sftp::client::SftpSession;
use russh_sftp::client::fs::DirEntry;
use russh_sftp::protocol::OpenFlags;
use tokio::io::AsyncReadExt;

use super::super::dto::request_dto::{
    SftpAppendRequest, SftpCanonicalizeRequest, SftpDownloadRequest, SftpListRequest,
    SftpMkdirRequest, SftpReadRequest, SftpRemoveRequest, SftpRenameRequest, SftpUploadRequest,
    SftpWriteRequest,
};
use super::super::dto::response_dto::{
    FileEntryDto, SftpCanonicalizeResponse, SftpListResponse, SftpReadResponse,
};
use crate::adapter::port::ssh::RusshSessionPort;

/// 拼接远程路径（POSIX 分隔符，容忍 base 末尾的 `/`）
fn join_remote(base: &str, name: &str) -> String {
    if base.is_empty() {
        return name.to_string();
    }
    format!("{}/{}", base.trim_end_matches('/'), name)
}

/// 上传流式拷贝的写入模式：不存在则创建、可写、存在则截断
fn write_flags() -> OpenFlags {
    OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::TRUNCATE
}

/// 追加流的写入模式：不存在则创建、可写、写至末尾
fn append_flags() -> OpenFlags {
    OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::APPEND
}

/// SFTP 网关（无状态，仅持有 SSH 会话端口）
pub struct SftpGateway {
    /// 复用 RusshSessionPort 已建立连接（get_handle 为 pub(crate)，同 crate 可直接调）
    session_port: Arc<RusshSessionPort>,
}

impl SftpGateway {
    pub fn new(session_port: Arc<RusshSessionPort>) -> Self {
        SftpGateway { session_port }
    }

    /// 打开 SFTP 子系统会话（每个公开操作一条独立 channel）
    async fn open_sftp(&self, connection_id: &str) -> Result<SftpSession> {
        let handle = self
            .session_port
            .get_handle(connection_id)
            .ok_or_else(|| anyhow::anyhow!("SSH 会话不可用 connectionId={connection_id}"))?;
        if handle.is_closed() {
            bail!("SSH 连接已断开 connectionId={connection_id}");
        }

        let channel = handle
            .channel_open_session()
            .await
            .with_context(|| format!("打开 SSH channel 失败 connectionId={connection_id}"))?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .with_context(|| format!("请求 sftp 子系统失败 connectionId={connection_id}"))?;

        SftpSession::new(channel.into_stream())
            .await
            .with_context(|| format!("初始化 SFTP 会话失败 connectionId={connection_id}"))
    }

    /// 列目录：先规范化路径，再按规范路径读取条目
    pub async fn list_dir(&self, req: &SftpListRequest) -> Result<SftpListResponse> {
        let sftp = self.open_sftp(&req.connection_id).await?;

        let path = sftp
            .canonicalize(req.path.clone())
            .await
            .with_context(|| {
                format!(
                    "规范化远程路径失败 connectionId={} path={}",
                    req.connection_id, req.path
                )
            })?;

        let entries = sftp
            .read_dir(path.clone())
            .await
            .with_context(|| {
                format!(
                    "读取远程目录失败 connectionId={} path={path}",
                    req.connection_id
                )
            })?;
        let entries = entries
            .map(|entry| to_file_entry_dto(&path, entry))
            .collect();

        let _ = sftp.close().await;
        Ok(SftpListResponse {
            connection_id: req.connection_id.clone(),
            path,
            entries,
        })
    }

    /// 规范化远程路径（`.` / `~` / 相对路径 → 绝对路径）
    pub async fn canonicalize(
        &self,
        req: &SftpCanonicalizeRequest,
    ) -> Result<SftpCanonicalizeResponse> {
        let sftp = self.open_sftp(&req.connection_id).await?;
        let path = sftp
            .canonicalize(req.path.clone())
            .await
            .with_context(|| {
                format!(
                    "规范化远程路径失败 connectionId={} path={}",
                    req.connection_id, req.path
                )
            })?;
        let _ = sftp.close().await;
        Ok(SftpCanonicalizeResponse {
            connection_id: req.connection_id.clone(),
            path,
        })
    }

    /// 上传单个文件（流式拷贝，不整体载入内存）
    pub async fn upload_file(&self, req: &SftpUploadRequest) -> Result<()> {
        let sftp = self.open_sftp(&req.connection_id).await?;
        upload_file_via(&sftp, Path::new(&req.local_path), &req.remote_path).await?;
        let _ = sftp.close().await;
        Ok(())
    }

    /// 上传目录（递归；单条 channel 内复用）
    pub async fn upload_dir(&self, req: &SftpUploadRequest) -> Result<()> {
        let sftp = self.open_sftp(&req.connection_id).await?;
        upload_dir_recursive(&sftp, Path::new(&req.local_path), &req.remote_path).await?;
        let _ = sftp.close().await;
        Ok(())
    }

    /// 下载文件到本地路径（流式拷贝；本地父目录不存在则自动创建）
    pub async fn download_file(&self, req: &SftpDownloadRequest) -> Result<()> {
        let sftp = self.open_sftp(&req.connection_id).await?;

        let local = Path::new(&req.local_path);
        if let Some(parent) = local.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await.with_context(|| {
                    format!("创建本地目录失败 local={}", parent.display())
                })?;
            }
        }

        let mut remote = sftp.open(req.remote_path.clone()).await.with_context(|| {
            format!(
                "打开远程文件失败 connectionId={} remote={}",
                req.connection_id, req.remote_path
            )
        })?;
        let mut file = tokio::fs::File::create(local)
            .await
            .with_context(|| format!("创建本地文件失败 local={}", local.display()))?;

        tokio::io::copy(&mut remote, &mut file)
            .await
            .with_context(|| {
                format!(
                    "下载远程文件失败 remote={} local={}",
                    req.remote_path,
                    local.display()
                )
            })?;

        remote.close().await.with_context(|| {
            format!("关闭远程文件失败 remote={}", req.remote_path)
        })?;
        let _ = sftp.close().await;
        Ok(())
    }

    /// 删除文件或目录（目录需 recursive=true 才允许删除）
    pub async fn remove(&self, req: &SftpRemoveRequest) -> Result<()> {
        let sftp = self.open_sftp(&req.connection_id).await?;

        let metadata = sftp.metadata(req.path.clone()).await.with_context(|| {
            format!(
                "读取远程元数据失败 connectionId={} path={}",
                req.connection_id, req.path
            )
        })?;

        if metadata.is_dir() {
            if !req.recursive {
                bail!("目标为目录，需开启递归删除 path={}", req.path);
            }
            remove_recursive(&sftp, &req.path).await?;
        } else {
            sftp.remove_file(req.path.clone())
                .await
                .with_context(|| format!("删除远程文件失败 path={}", req.path))?;
        }

        let _ = sftp.close().await;
        Ok(())
    }

    /// 重命名/移动远程文件或目录
    pub async fn rename(&self, req: &SftpRenameRequest) -> Result<()> {
        let sftp = self.open_sftp(&req.connection_id).await?;
        sftp.rename(req.old_path.clone(), req.new_path.clone())
            .await
            .with_context(|| {
                format!(
                    "重命名远程路径失败 old={} new={}",
                    req.old_path, req.new_path
                )
            })?;
        let _ = sftp.close().await;
        Ok(())
    }

    /// 新建远程目录
    pub async fn create_dir(&self, req: &SftpMkdirRequest) -> Result<()> {
        let sftp = self.open_sftp(&req.connection_id).await?;
        sftp.create_dir(req.path.clone())
            .await
            .with_context(|| format!("创建远程目录失败 path={}", req.path))?;
        let _ = sftp.close().await;
        Ok(())
    }

    /// 读取远程文件文本内容（限量读：最多读 max_bytes 字节，超限截断）
    ///
    /// `size` 取自 metadata（文件总大小，未截断前）；`truncated` 以
    /// `size > 实际读到的字节数` 判定。二进制内容按 UTF-8 容错解码
    /// （非法字节替换为 U+FFFD），由上层技能（不写二进制文件）兜底识别。
    pub async fn read_file(&self, req: &SftpReadRequest) -> Result<SftpReadResponse> {
        let sftp = self.open_sftp(&req.connection_id).await?;

        let metadata = sftp.metadata(req.path.clone()).await.with_context(|| {
            format!(
                "读取远程文件元数据失败 connectionId={} path={}",
                req.connection_id, req.path
            )
        })?;
        let size = metadata.size.unwrap_or(0);

        let mut file = sftp.open(req.path.clone()).await.with_context(|| {
            format!(
                "打开远程文件失败 connectionId={} path={}",
                req.connection_id, req.path
            )
        })?;

        // 限量读：take(max_bytes) 防止大文件整体载入内存
        let mut buf = Vec::new();
        tokio::io::copy(&mut (&mut file).take(req.max_bytes), &mut buf)
            .await
            .with_context(|| {
                format!(
                    "读取远程文件内容失败 connectionId={} path={}",
                    req.connection_id, req.path
                )
            })?;

        file.close().await.with_context(|| {
            format!("关闭远程文件失败 connectionId={} path={}", req.connection_id, req.path)
        })?;
        let _ = sftp.close().await;

        Ok(SftpReadResponse {
            content: String::from_utf8_lossy(&buf).into_owned(),
            size,
            truncated: size > buf.len() as u64,
        })
    }

    /// 覆盖写远程文件内容（不存在则创建；父目录按 mkdir -p 语义创建）
    pub async fn write_file(&self, req: &SftpWriteRequest) -> Result<()> {
        let sftp = self.open_sftp(&req.connection_id).await?;
        ensure_remote_parent_dir(&sftp, &req.remote_path).await?;

        let mut file = sftp
            .open_with_flags(req.remote_path.clone(), write_flags())
            .await
            .with_context(|| {
                format!(
                    "打开远程文件失败 connectionId={} remote={}",
                    req.connection_id, req.remote_path
                )
            })?;
        tokio::io::AsyncWriteExt::write_all(&mut file, req.content.as_bytes())
            .await
            .with_context(|| {
                format!(
                    "写入远程文件失败 connectionId={} remote={}",
                    req.connection_id, req.remote_path
                )
            })?;
        file.close().await.with_context(|| {
            format!(
                "关闭远程文件失败 connectionId={} remote={}",
                req.connection_id, req.remote_path
            )
        })?;
        let _ = sftp.close().await;
        Ok(())
    }

    /// 追加写远程文件内容（不存在则创建；写至末尾；父目录按 mkdir -p 语义创建）
    pub async fn append_file(&self, req: &SftpAppendRequest) -> Result<()> {
        let sftp = self.open_sftp(&req.connection_id).await?;
        ensure_remote_parent_dir(&sftp, &req.remote_path).await?;

        let mut file = sftp
            .open_with_flags(req.remote_path.clone(), append_flags())
            .await
            .with_context(|| {
                format!(
                    "打开远程文件失败 connectionId={} remote={}",
                    req.connection_id, req.remote_path
                )
            })?;
        tokio::io::AsyncWriteExt::write_all(&mut file, req.content.as_bytes())
            .await
            .with_context(|| {
                format!(
                    "追加远程文件失败 connectionId={} remote={}",
                    req.connection_id, req.remote_path
                )
            })?;
        file.close().await.with_context(|| {
            format!(
                "关闭远程文件失败 connectionId={} remote={}",
                req.connection_id, req.remote_path
            )
        })?;
        let _ = sftp.close().await;
        Ok(())
    }
}

/// 确保远程父目录存在（mkdir -p 语义：逐段创建，段已存在则忽略错误）
///
/// 绝对路径保留前导 `/`逐段创建（`/a/b/c.txt` → 依次创建 `/a`、`/a/b`）；
/// 相对路径按 SFTP 会话默认目录（用户主目录）逐段创建；
/// 无父目录（裸文件名）或父目录为根时不创建。
async fn ensure_remote_parent_dir(sftp: &SftpSession, remote_path: &str) -> Result<()> {
    let Some(idx) = remote_path.rfind('/') else {
        return Ok(());
    };
    let parent = &remote_path[..idx];
    let absolute = parent.starts_with('/');

    let mut current = String::new();
    for segment in parent.split('/') {
        if segment.is_empty() {
            // 跳过前导 `/` 与连续 `//` 产生的空段
            continue;
        }
        current = if current.is_empty() && absolute {
            // 首段：绝对路径需带回前导斜杠（join_remote 会 trim 掉 base 末尾的 `/`）
            format!("/{segment}")
        } else {
            join_remote(&current, segment)
        };
        create_dir_ignore_exists(sftp, &current).await?;
    }
    Ok(())
}

/// DirEntry → 传输 DTO（路径基于已规范化的目录拼接）
fn to_file_entry_dto(base: &str, entry: DirEntry) -> FileEntryDto {
    let name = entry.file_name();
    let metadata = entry.metadata();
    FileEntryDto {
        path: join_remote(base, &name),
        name,
        is_dir: metadata.is_dir(),
        size: metadata.size.unwrap_or(0),
        modified_at: metadata.mtime.map(|t| t as i64),
        permissions: metadata.permissions,
    }
}

/// 流式上传单个文件（单条 channel 内复用）
async fn upload_file_via(sftp: &SftpSession, local: &Path, remote: &str) -> Result<()> {
    let mut source = tokio::fs::File::open(local)
        .await
        .with_context(|| format!("打开本地文件失败 local={}", local.display()))?;
    let mut target = sftp
        .open_with_flags(remote, write_flags())
        .await
        .with_context(|| format!("打开远程文件失败 remote={remote}"))?;

    tokio::io::copy(&mut source, &mut target)
        .await
        .with_context(|| {
            format!(
                "上传文件失败 local={} remote={remote}",
                local.display()
            )
        })?;

    target
        .close()
        .await
        .with_context(|| format!("关闭远程文件失败 remote={remote}"))?;
    Ok(())
}

/// 创建远程目录；已存在时忽略（目录合并语义）
async fn create_dir_ignore_exists(sftp: &SftpSession, remote: &str) -> Result<()> {
    if let Err(err) = sftp.create_dir(remote).await {
        // 服务端以失败应答表示目录已存在，此时按成功处理
        if sftp.try_exists(remote).await.unwrap_or(false) {
            return Ok(());
        }
        return Err(anyhow::anyhow!("创建远程目录失败 remote={remote}: {err}"));
    }
    Ok(())
}

/// 递归上传目录（单条 channel 内复用）
async fn upload_dir_recursive(sftp: &SftpSession, local: &Path, remote: &str) -> Result<()> {
    create_dir_ignore_exists(sftp, remote).await?;

    let mut entries = tokio::fs::read_dir(local)
        .await
        .with_context(|| format!("读取本地目录失败 local={}", local.display()))?;
    while let Some(entry) = entries
        .next_entry()
        .await
        .with_context(|| format!("遍历本地目录失败 local={}", local.display()))?
    {
        let file_type = entry.file_type().await.with_context(|| {
            format!("读取本地条目类型失败 local={}", entry.path().display())
        })?;
        let name = entry.file_name().to_string_lossy().to_string();
        let child_remote = join_remote(remote, &name);
        let child_local = entry.path();

        if file_type.is_dir() {
            Box::pin(upload_dir_recursive(sftp, &child_local, &child_remote)).await?;
        } else {
            upload_file_via(sftp, &child_local, &child_remote).await?;
        }
    }
    Ok(())
}

/// 递归删除目录（自底向上：先删子项，最后删目录本身）
async fn remove_recursive(sftp: &SftpSession, path: &str) -> Result<()> {
    let entries = sftp
        .read_dir(path.to_string())
        .await
        .with_context(|| format!("读取远程目录失败 remote={path}"))?;

    for entry in entries {
        let child = join_remote(path, &entry.file_name());
        if entry.metadata().is_dir() {
            Box::pin(remove_recursive(sftp, &child)).await?;
        } else {
            sftp.remove_file(child.clone())
                .await
                .with_context(|| format!("删除远程文件失败 remote={child}"))?;
        }
    }

    sftp.remove_dir(path.to_string())
        .await
        .with_context(|| format!("删除远程目录失败 remote={path}"))?;
    Ok(())
}
