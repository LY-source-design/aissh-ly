//! port::file_port — SSH 文件管理端口（对齐 FinalShell 资源管理器）
//!
//! DDD：domain 定义契约，infrastructure 用 russh + russh-sftp 实现（RusshFilePort）。
//! 端口只认 connection_id + 路径，不感知 SFTP/exec 通道细节。

use async_trait::async_trait;

use crate::ssh::entity::{FileContent, FileEntry};

/// SSH 文件管理端口：列目录 / 路径规范化 / 上传 / 下载 / 删除 / 重命名 / 新建目录 / 内容读写
#[async_trait]
pub trait SshFilePort: Send + Sync {
    /// 列目录，返回（规范化绝对路径, 条目列表）
    async fn list_dir(
        &self,
        connection_id: &str,
        path: &str,
    ) -> anyhow::Result<(String, Vec<FileEntry>)>;

    /// 规范化远程路径（解析 `.` / `~` / 相对路径为绝对路径）
    async fn canonicalize(&self, connection_id: &str, path: &str) -> anyhow::Result<String>;

    /// 上传本地文件到远程路径（流式拷贝）
    async fn upload_file(
        &self,
        connection_id: &str,
        local_path: &str,
        remote_path: &str,
    ) -> anyhow::Result<()>;

    /// 上传本地目录到远程路径（递归，内部复用单条 SFTP channel）
    async fn upload_dir(
        &self,
        connection_id: &str,
        local_dir: &str,
        remote_dir: &str,
    ) -> anyhow::Result<()>;

    /// 下载远程文件到本地路径（流式拷贝）
    async fn download_file(
        &self,
        connection_id: &str,
        remote_path: &str,
        local_path: &str,
    ) -> anyhow::Result<()>;

    /// 删除远程文件/目录（recursive=false 时目录非空即失败）
    async fn remove(
        &self,
        connection_id: &str,
        path: &str,
        recursive: bool,
    ) -> anyhow::Result<()>;

    /// 重命名/移动远程文件或目录
    async fn rename(
        &self,
        connection_id: &str,
        old_path: &str,
        new_path: &str,
    ) -> anyhow::Result<()>;

    /// 新建远程目录
    async fn create_dir(&self, connection_id: &str, path: &str) -> anyhow::Result<()>;

    /// 读取远程文件文本内容（超过 max_bytes 截断，truncated 标记）
    async fn read_file(
        &self,
        connection_id: &str,
        path: &str,
        max_bytes: u64,
    ) -> anyhow::Result<FileContent>;

    /// 覆盖写远程文件（不存在则创建；父目录不存在由调用方或实现负责创建）
    async fn write_file(
        &self,
        connection_id: &str,
        path: &str,
        content: &str,
    ) -> anyhow::Result<()>;

    /// 追加写远程文件（不存在则创建；写至末尾）
    async fn append_file(
        &self,
        connection_id: &str,
        path: &str,
        content: &str,
    ) -> anyhow::Result<()>;
}
