//! service::file_service — SSH 文件管理领域服务（对齐 FinalShell 资源管理器）
//!
//! 职责：
//! - cwd_cache：connection_id -> 当前工作目录（规范化绝对路径）内存缓存。
//!   SFTP 协议本身无 cwd 概念，必须由上层维护（决策 D3/D5）。
//! - 列目录 / 切换目录 / 上传 / 下载 / 删除 / 重命名 / 新建目录 的业务规则编排。
//! - 底层 SFTP 通道管理委托基础设施层（SshFilePort），
//!   并依赖 SshSessionPort 校验连接状态（对齐 SshTerminalService 范式）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{bail, Result};
use parking_lot::Mutex;

use crate::ssh::entity::{FileContent, FileEntry};
use crate::ssh::port::{SshFilePort, SshSessionPort};

/// SSH 文件管理领域服务
pub struct SshFileService {
    session_port: Arc<dyn SshSessionPort>,
    file_port: Arc<dyn SshFilePort>,
    /// connection_id -> 当前工作目录（规范化绝对路径）
    cwd_cache: Mutex<HashMap<String, String>>,
}

impl SshFileService {
    pub fn new(session_port: Arc<dyn SshSessionPort>, file_port: Arc<dyn SshFilePort>) -> Self {
        SshFileService {
            session_port,
            file_port,
            cwd_cache: Mutex::new(HashMap::new()),
        }
    }

    /// 列目录，返回（规范化绝对路径, 条目列表）
    ///
    /// - path 为空：取 cwd 缓存；缓存也没有 → 先 `canonicalize(".")` 解析主目录并写入缓存，再列目录；
    /// - path 非空：直接委托端口（端口负责规范化），并同步刷新 cwd 缓存。
    pub async fn list_dir(
        &self,
        connection_id: &str,
        path: Option<&str>,
    ) -> Result<(String, Vec<FileEntry>)> {
        tracing::debug!("列目录 connectionId={} path={:?}", connection_id, path);

        self.ensure_connected(connection_id).await?;

        let target = match path {
            Some(p) if !p.trim().is_empty() => p.to_string(),
            _ => self.ensure_cwd(connection_id).await?,
        };

        let (canonical, entries) = self.file_port.list_dir(connection_id, &target).await?;

        // 浏览即当前目录：刷新 cwd 缓存
        self.cwd_cache
            .lock()
            .insert(connection_id.to_string(), canonical.clone());

        tracing::debug!(
            "列目录完成 connectionId={} path={} entries={}",
            connection_id,
            canonical,
            entries.len()
        );
        Ok((canonical, entries))
    }

    /// 切换目录，返回规范化绝对路径
    ///
    /// path 为空 → 返回当前缓存（无缓存则 `canonicalize(".")` 兜底）；
    /// 否则委托 `file_port.canonicalize`，成功后更新缓存并返回。
    pub async fn change_directory(&self, connection_id: &str, path: Option<&str>) -> Result<String> {
        tracing::debug!("切换目录 connectionId={} path={:?}", connection_id, path);

        self.ensure_connected(connection_id).await?;

        let canonical = match path {
            Some(p) if !p.trim().is_empty() => {
                let canonical = self.file_port.canonicalize(connection_id, p).await?;
                self.cwd_cache
                    .lock()
                    .insert(connection_id.to_string(), canonical.clone());
                canonical
            }
            _ => self.ensure_cwd(connection_id).await?,
        };

        tracing::info!(
            "目录切换完成 connectionId={} path={}",
            connection_id,
            canonical
        );
        Ok(canonical)
    }

    /// 上传本地文件到远程路径（remote_path 为空时落到 cwd + 本地文件名）
    pub async fn upload_file(
        &self,
        connection_id: &str,
        local_path: &str,
        remote_path: Option<&str>,
    ) -> Result<()> {
        self.ensure_connected(connection_id).await?;

        let name = file_name_of(local_path)?;
        let remote = self
            .resolve_remote_path(connection_id, remote_path, &name)
            .await?;

        tracing::info!(
            "上传文件 connectionId={} local={} remote={}",
            connection_id,
            local_path,
            remote
        );
        self.file_port
            .upload_file(connection_id, local_path, &remote)
            .await
    }

    /// 上传本地目录到远程路径（递归；remote_dir 为空时落到 cwd + 本地目录名）
    pub async fn upload_dir(
        &self,
        connection_id: &str,
        local_dir: &str,
        remote_dir: Option<&str>,
    ) -> Result<()> {
        self.ensure_connected(connection_id).await?;

        let name = file_name_of(local_dir)?;
        let remote = self
            .resolve_remote_path(connection_id, remote_dir, &name)
            .await?;

        tracing::info!(
            "上传目录 connectionId={} local={} remote={}",
            connection_id,
            local_dir,
            remote
        );
        self.file_port
            .upload_dir(connection_id, local_dir, &remote)
            .await
    }

    /// 下载远程文件到本地路径
    pub async fn download_file(
        &self,
        connection_id: &str,
        remote_path: &str,
        local_path: &str,
    ) -> Result<()> {
        self.ensure_connected(connection_id).await?;

        tracing::info!(
            "下载文件 connectionId={} remote={} local={}",
            connection_id,
            remote_path,
            local_path
        );
        self.file_port
            .download_file(connection_id, remote_path, local_path)
            .await
    }

    /// 删除远程文件/目录（recursive=false 时目录非空即失败）
    pub async fn remove(&self, connection_id: &str, path: &str, recursive: bool) -> Result<()> {
        self.ensure_connected(connection_id).await?;

        tracing::info!(
            "删除 connectionId={} path={} recursive={}",
            connection_id,
            path,
            recursive
        );
        self.file_port.remove(connection_id, path, recursive).await
    }

    /// 重命名/移动远程文件或目录
    pub async fn rename(
        &self,
        connection_id: &str,
        old_path: &str,
        new_path: &str,
    ) -> Result<()> {
        self.ensure_connected(connection_id).await?;

        tracing::info!(
            "重命名 connectionId={} old={} new={}",
            connection_id,
            old_path,
            new_path
        );
        self.file_port
            .rename(connection_id, old_path, new_path)
            .await
    }

    /// 新建远程目录
    pub async fn create_dir(&self, connection_id: &str, path: &str) -> Result<()> {
        self.ensure_connected(connection_id).await?;

        tracing::info!("新建目录 connectionId={} path={}", connection_id, path);
        self.file_port.create_dir(connection_id, path).await
    }

    /// 读取远程文件文本内容（max_bytes 上限截断）
    ///
    /// 目标文件必须已存在（canonicalize 失败即不存在）；成功后以父目录刷新 cwd 缓存。
    pub async fn read_file(
        &self,
        connection_id: &str,
        path: &str,
        max_bytes: u64,
    ) -> Result<FileContent> {
        self.ensure_connected(connection_id).await?;

        let abs = self.to_absolute(connection_id, path).await?;
        let canonical = self.file_port.canonicalize(connection_id, &abs).await?;

        let content = self
            .file_port
            .read_file(connection_id, &canonical, max_bytes)
            .await?;

        self.update_cwd_to_parent(connection_id, &canonical);
        tracing::debug!(
            "读取文件完成 connectionId={} path={} size={} truncated={}",
            connection_id,
            canonical,
            content.size,
            content.truncated
        );
        Ok(content)
    }

    /// 覆盖写远程文件（不存在则创建；父目录由网关按 mkdir -p 语义创建）
    ///
    /// 返回最终写入的规范化绝对路径。
    pub async fn write_file(&self, connection_id: &str, path: &str, content: &str) -> Result<String> {
        self.ensure_connected(connection_id).await?;

        let target = self.resolve_write_target(connection_id, path).await?;
        self.update_cwd_to_parent(connection_id, &target);

        tracing::info!(
            "写入文件 connectionId={} path={} bytes={}",
            connection_id,
            target,
            content.len()
        );
        self.file_port.write_file(connection_id, &target, content).await?;
        Ok(target)
    }

    /// 追加写远程文件（不存在则创建；写至末尾）
    ///
    /// 返回最终写入的规范化绝对路径。
    pub async fn append_file(
        &self,
        connection_id: &str,
        path: &str,
        content: &str,
    ) -> Result<String> {
        self.ensure_connected(connection_id).await?;

        let target = self.resolve_write_target(connection_id, path).await?;
        self.update_cwd_to_parent(connection_id, &target);

        tracing::info!(
            "追加文件 connectionId={} path={} bytes={}",
            connection_id,
            target,
            content.len()
        );
        self.file_port.append_file(connection_id, &target, content).await?;
        Ok(target)
    }

    /// 编辑远程文件：读全文件 → 内存查找替换 → 写回，返回替换次数
    ///
    /// - old_string 匹配 0 次 → 报错「未找到匹配文本」
    /// - 匹配多处且未 replace_all → 报错「匹配多处，请补充上下文或 replaceAll=true」
    pub async fn edit_file(
        &self,
        connection_id: &str,
        path: &str,
        old_string: &str,
        new_string: &str,
        replace_all: bool,
    ) -> Result<usize> {
        self.ensure_connected(connection_id).await?;

        let abs = self.to_absolute(connection_id, path).await?;
        let canonical = self.file_port.canonicalize(connection_id, &abs).await?;

        // 编辑需全文件读入（配置文件为 KB 级，内存替换可接受）
        let file = self
            .file_port
            .read_file(connection_id, &canonical, u64::MAX)
            .await?;
        let (new_content, count) = apply_edit(&file.content, old_string, new_string, replace_all)
            .map_err(|e| anyhow::anyhow!(e.to_user_message()))?;

        if count > 0 {
            self.file_port
                .write_file(connection_id, &canonical, &new_content)
                .await?;
        }
        self.update_cwd_to_parent(connection_id, &canonical);

        tracing::info!(
            "编辑文件 connectionId={} path={} replacements={}",
            connection_id,
            canonical,
            count
        );
        Ok(count)
    }

    /// 读取 cwd 缓存
    pub fn get_cwd(&self, connection_id: &str) -> Option<String> {
        self.cwd_cache.lock().get(connection_id).cloned()
    }

    /// 清理 cwd 缓存（连接断开时调用）
    pub fn remove_cwd(&self, connection_id: &str) {
        self.cwd_cache.lock().remove(connection_id);
    }

    // ========== 内部方法 ==========

    /// 校验 SSH 连接已建立
    ///
    /// 连接不存在时同步清理该连接的 cwd 缓存，避免重连后拿到过期目录。
    async fn ensure_connected(&self, connection_id: &str) -> Result<()> {
        if !self.session_port.is_connected(connection_id).await {
            self.remove_cwd(connection_id);
            bail!("SSH连接未建立，请先连接");
        }
        Ok(())
    }

    /// 取 cwd 缓存；无缓存时 `canonicalize(".")` 解析主目录兜底并写入缓存（决策 D5）
    async fn ensure_cwd(&self, connection_id: &str) -> Result<String> {
        if let Some(cwd) = self.get_cwd(connection_id) {
            return Ok(cwd);
        }
        let cwd = self.file_port.canonicalize(connection_id, ".").await?;
        self.cwd_cache
            .lock()
            .insert(connection_id.to_string(), cwd.clone());
        Ok(cwd)
    }

    /// remote 目标为空时用 cwd 缓存 + 本地文件名兜底
    async fn resolve_remote_path(
        &self,
        connection_id: &str,
        remote_path: Option<&str>,
        name: &str,
    ) -> Result<String> {
        match remote_path {
            Some(p) if !p.trim().is_empty() => Ok(p.to_string()),
            _ => {
                let cwd = self.ensure_cwd(connection_id).await?;
                Ok(format!("{}/{}", cwd.trim_end_matches('/'), name))
            }
        }
    }

    /// 内容操作路径前置解析：相对路径先拼 cwd 缓存转绝对路径
    async fn to_absolute(&self, connection_id: &str, path: &str) -> Result<String> {
        let path = path.trim();
        if path.starts_with('/') {
            return Ok(path.to_string());
        }
        let cwd = self.ensure_cwd(connection_id).await?;
        Ok(format!("{}/{}", cwd.trim_end_matches('/'), path))
    }

    /// 写操作目标路径解析：规范化父目录后拼接末级名称（目标文件可不存在）；
    /// 父目录也不存在（待 mkdir -p 创建）时回落绝对路径原值
    async fn resolve_write_target(&self, connection_id: &str, path: &str) -> Result<String> {
        let abs = self.to_absolute(connection_id, path).await?;
        if let Some(idx) = abs.rfind('/') {
            let (parent, name) = (&abs[..idx], &abs[idx + 1..]);
            if idx > 0 && !name.is_empty() {
                if let Ok(parent_canonical) = self.file_port.canonicalize(connection_id, parent).await
                {
                    return Ok(format!(
                        "{}/{}",
                        parent_canonical.trim_end_matches('/'),
                        name
                    ));
                }
            }
        }
        Ok(abs)
    }

    /// 以目标路径的父目录刷新 cwd 缓存（读/写/编辑文件后，浏览目录语义为父目录）
    fn update_cwd_to_parent(&self, connection_id: &str, target: &str) {
        if let Some(idx) = target.rfind('/') {
            if idx > 0 {
                self.cwd_cache
                    .lock()
                    .insert(connection_id.to_string(), target[..idx].to_string());
            }
        }
    }
}

/// 编辑匹配错误（纯函数，脱离 IO 可单测）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditError {
    /// old_string 在文件中匹配 0 次
    NotFound,
    /// 匹配多处且未开启 replace_all
    Ambiguous {
        /// 匹配到的次数
        count: usize,
    },
}

impl EditError {
    /// 面向模型/用户的错误文案（工具层直接透传为 output）
    pub fn to_user_message(&self) -> String {
        match self {
            EditError::NotFound => "未找到匹配文本：oldString 在文件中不存在".to_string(),
            EditError::Ambiguous { count } => format!(
                "匹配多处（{count} 处），请补充上下文或设置 replaceAll=true"
            ),
        }
    }
}

/// 编辑核心：在 content 中查找替换 old → new，返回（新内容, 替换次数）
///
/// - old 为空 → NotFound（防空转）
/// - 匹配 1 次 → 替换该处
/// - 匹配 >1 次且 replace_all → 全部替换
/// - 匹配 >1 次且未 replace_all → Ambiguous
pub fn apply_edit(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<(String, usize), EditError> {
    if old.is_empty() {
        return Err(EditError::NotFound);
    }
    let count = content.matches(old).count();
    match count {
        0 => Err(EditError::NotFound),
        1 => Ok((content.replacen(old, new, 1), 1)),
        n if replace_all => Ok((content.replace(old, new), n)),
        n => Err(EditError::Ambiguous { count: n }),
    }
}

/// 取本地路径末级名称（上传目标兜底拼接用）
fn file_name_of(local_path: &str) -> Result<String> {
    Path::new(local_path)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("本地路径不合法，无法解析名称: {}", local_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_edit_single_match_replaces_once() {
        let (out, count) = apply_edit("hello world", "hello", "hi", false).unwrap();
        assert_eq!(out, "hi world");
        assert_eq!(count, 1);
    }

    #[test]
    fn apply_edit_not_found_errors() {
        assert_eq!(
            apply_edit("hello", "xyz", "a", false),
            Err(EditError::NotFound)
        );
    }

    #[test]
    fn apply_edit_multiple_without_replace_all_errors() {
        let content = "a\na\na";
        assert_eq!(
            apply_edit(content, "a", "b", false),
            Err(EditError::Ambiguous { count: 3 })
        );
    }

    #[test]
    fn apply_edit_replace_all_replaces_every() {
        let (out, count) = apply_edit("a\na\na", "a", "b", true).unwrap();
        assert_eq!(out, "b\nb\nb");
        assert_eq!(count, 3);
    }

    #[test]
    fn apply_edit_empty_old_string_errors() {
        assert_eq!(
            apply_edit("abc", "", "x", false),
            Err(EditError::NotFound)
        );
    }

    #[test]
    fn edit_error_user_messages() {
        assert!(EditError::NotFound.to_user_message().contains("未找到匹配文本"));
        assert!(EditError::Ambiguous { count: 2 }
            .to_user_message()
            .contains("replaceAll=true"));
    }

    #[test]
    fn apply_edit_overlapping_counts_non_overlapping() {
        // "aaa" 中 "aa" 非重叠匹配 1 次（str::matches 语义）
        let (out, count) = apply_edit("aaa", "aa", "b", true).unwrap();
        assert_eq!(count, 1);
        assert_eq!(out, "ba");
    }
}
