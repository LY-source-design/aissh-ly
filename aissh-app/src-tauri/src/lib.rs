//! aissh-app 库入口
//!
//! 纯 IPC 单应用：axum Router 进程内 `tower::oneshot` 直调，无 TCP 监听；
//! 前端 fetch/WebSocket 由注入补丁（dist/ipc-bridge.js）改道 Tauri IPC。
//!
//! run() 流程：
//!   1. tracing 初始化
//!   2. 专用 tokio Runtime（装配期 spawn 的后台任务与命令执行共用）
//!   3. app_data_dir 计算 + AISSH_DB_PATH 注入
//!   4. 资源目录解析（磁盘加载，用户可配置；首次从 exe 同级 aissh-resources.zip 播种）
//!   5. 后端装配（无 bind/serve）→ (AppState, Router, Arc<IpcUiChannel>)
//!   6. manage + 命令注册 + run

pub mod commands;
pub mod ipc;
pub mod server;

use std::sync::OnceLock;

use tauri::Manager;

/// 专用 Runtime：装配期 `tokio::spawn`（start_consumer 等）的后台任务栖息地。
/// 命令为 `async fn`，跑在 Tauri 自带 runtime（同为 tokio），两者互不阻塞。
static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn runtime() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("创建 tokio runtime 失败")
    })
}

fn setup_err(msg: String) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::other(msg))
}

pub fn run() {
    // 1) 日志（默认 INFO，可通过 RUST_LOG 环境变量覆盖）
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    // 2) 提前初始化专用 runtime
    let _ = runtime();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle().clone();

            // 3) app_data_dir：DB 与资源解压落点（失败回落 exe 同级 aissh-app-data/）
            let app_data_dir = match handle.path().app_data_dir() {
                Ok(dir) => dir,
                Err(e) => {
                    let fallback = std::env::current_exe()
                        .ok()
                        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
                        .unwrap_or_else(std::env::temp_dir)
                        .join("aissh-app-data");
                    tracing::warn!("无法获取 app_data_dir({e})，回落: {}", fallback.display());
                    fallback
                }
            };
            if let Err(e) = std::fs::create_dir_all(&app_data_dir) {
                return Err(setup_err(format!(
                    "创建 app_data_dir 失败({}): {e}",
                    app_data_dir.display()
                )));
            }
            // DB 落 app_data_dir（infrastructure::default_db_path 优先读该环境变量）
            std::env::set_var("AISSH_DB_PATH", app_data_dir.join("aissh.db"));

            // 4) 资源目录（磁盘加载，用户可改；首次启动从资源包播种）
            let resources_dir = match server::prepare_resources(&app_data_dir) {
                Ok(dir) => dir,
                Err(e) => return Err(setup_err(e)),
            };

            // 5) 后端装配（专用 runtime；失败即退出）
            let (state, router, ipc_channel) =
                match runtime().block_on(server::assemble::assemble(resources_dir)) {
                    Ok(v) => v,
                    Err(e) => return Err(setup_err(format!("后端装配失败: {e}"))),
                };

            app.manage(state);
            app.manage(router);
            app.manage(ipc_channel);

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::tauri_cmds::greet,
            commands::tauri_cmds::stat_local_paths,
            ipc::api_request,
            ipc::api_stream_request,
            ipc::ws_connect,
            ipc::ws_send,
            ipc::ws_disconnect
        ])
        .run(tauri::generate_context!())
        .expect("启动 Tauri 应用失败");
}
