//! server — 资源目录解析 + 后端装配（纯 IPC：无 bind/serve）
//!
//! 资源策略：
//!   - 单 exe 自包含：默认资源编译期内嵌（`include_dir!`），首启播种到磁盘
//!   - 每次启动都从磁盘目录读取，用户可直接编辑 yml / 技能目录，重启生效
//!   - 已存在的资源目录不会被覆盖（仅首次播种）

pub mod assemble;
pub mod ipc_channel;

use std::path::{Path, PathBuf};

use include_dir::{Dir, include_dir};
use tracing::{info, warn};

/// 编译期嵌入的默认资源（首启播种用；不随每次启动覆盖磁盘）
static RESOURCES: Dir = include_dir!("$CARGO_MANIFEST_DIR/../server/crates/infrastructure/resources");

/// 解析资源根目录（每次启动重新解析，不缓存）
///
/// 优先级：
///   1. `AISSH_RESOURCES_DIR` 环境变量
///   2. debug 构建：源码树 `server/crates/infrastructure/resources`（开发期改完重启即生效）
///   3. exe 同级 `resources/`（便携式，用户可自建）
///   4. `app_data_dir/resources`：不存在时播种一次
///      （优先用 exe 同级 `aissh-resources.zip`，否则解压内嵌资源）；
///      已存在则原样使用，不覆盖用户修改
pub fn prepare_resources(app_data_dir: &Path) -> Result<PathBuf, String> {
    if let Ok(dir) = std::env::var("AISSH_RESOURCES_DIR") {
        let dir = PathBuf::from(dir);
        if dir.is_dir() {
            info!("📂 资源目录(环境变量): {}", dir.display());
            return Ok(dir);
        }
        warn!(
            "AISSH_RESOURCES_DIR 指向的目录不存在，忽略: {}",
            dir.display()
        );
    }

    // 开发期直接读源码树，避免改完资源还要重启解压
    if cfg!(debug_assertions) {
        let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("server")
            .join("crates")
            .join("infrastructure")
            .join("resources");
        if dev.is_dir() {
            info!("📂 资源目录(源码树): {}", dev.display());
            return Ok(dev);
        }
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(std::env::temp_dir);

    let portable = exe_dir.join("resources");
    if portable.is_dir() {
        info!("📂 资源目录(exe 同级): {}", portable.display());
        return Ok(portable);
    }

    let target = app_data_dir.join("resources");
    if target.is_dir() {
        info!("📂 资源目录(app data): {}", target.display());
        return Ok(target);
    }

    // 首次播种：优先外部覆盖包，否则用内嵌资源
    let zip_path = exe_dir.join("aissh-resources.zip");
    if zip_path.is_file() {
        extract_zip(&zip_path, &target)?;
        info!(
            "📦 已从外部资源包 {} 解压到 {}",
            zip_path.display(),
            target.display()
        );
    } else {
        RESOURCES
            .extract(&target)
            .map_err(|e| format!("解压内嵌资源失败({}): {e}", target.display()))?;
        info!("📦 已解压内嵌资源到 {}", target.display());
    }
    Ok(target)
}

/// 解压 zip 到 target（拒绝 `..` 越界条目）
fn extract_zip(zip_path: &Path, target: &Path) -> Result<(), String> {
    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("打开资源包失败({}): {e}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("解析资源包失败({}): {e}", zip_path.display()))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取资源包条目 #{i} 失败: {e}"))?;

        let rel = match entry.enclosed_name() {
            Some(p) => p.to_path_buf(),
            None => {
                warn!("跳过非法路径条目: {}", entry.name());
                continue;
            }
        };
        let out = target.join(rel);

        if entry.is_dir() {
            std::fs::create_dir_all(&out)
                .map_err(|e| format!("创建目录失败({}): {e}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录失败({}): {e}", parent.display()))?;
        }
        let mut f = std::fs::File::create(&out)
            .map_err(|e| format!("写入文件失败({}): {e}", out.display()))?;
        std::io::copy(&mut entry, &mut f)
            .map_err(|e| format!("解压文件失败({}): {e}", out.display()))?;
    }
    Ok(())
}
