//! greet / stat_local_paths — 自 aissh-client/src-tauri/src/lib.rs 原样复制

use serde::Serialize;

#[tauri::command]
pub fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

/// 本地路径类型探测（拖拽上传时区分文件/目录；Tauri 拖入事件只给路径）
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPathInfo {
    path: String,
    is_dir: bool,
}

#[tauri::command]
pub fn stat_local_paths(paths: Vec<String>) -> Vec<LocalPathInfo> {
    paths
        .into_iter()
        .map(|path| {
            let is_dir = std::fs::metadata(&path)
                .map(|m| m.is_dir())
                .unwrap_or(false);
            LocalPathInfo { path, is_dir }
        })
        .collect()
}
