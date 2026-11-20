// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
use serde::Serialize;

#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

/// 本地路径类型探测（拖拽上传时区分文件/目录；Tauri 拖入事件只给路径）
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalPathInfo {
    path: String,
    is_dir: bool,
}

#[tauri::command]
fn stat_local_paths(paths: Vec<String>) -> Vec<LocalPathInfo> {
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![greet, stat_local_paths])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
