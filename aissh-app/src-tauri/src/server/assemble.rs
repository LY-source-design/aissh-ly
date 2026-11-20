//! assemble — 后端装配（复制自 server/crates/app/src/main.rs 的 Step 1–4）
//!
//! 与上游 app 的差异仅 3 处：
//!   1. `resources_dir()`：`AISSH_RESOURCES_DIR` env → 传入的解压目录 → manifest 相对路径兜底
//!   2. `ui_choice_channel` 换为自实现的 `IpcUiChannel`（`ui_socket_hub` 仍构造但保持空置）
//!   3. 无 `TcpListener::bind` / `axum::serve`，返回 `(AppState, Router, Arc<IpcUiChannel>)`

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use agent_runtime::AIAgentReActService;
use domain::agent::service::armory::matter::mcp::server::{
    build_append_file_tool, build_choose_tool, build_edit_file_tool, build_read_file_tool,
    build_ssh_execute_tool_v2, build_write_file_tool,
};
use domain::agent::service::armory::matter::skills::SkillLoaderConfig;
use domain::agent::service::armory::{ArmoryFactory, ArmoryService};
use domain::agent::{AgentConfigRepository, UiChoiceChannel, WaiterService};
use domain::agent::SessionMemoryRepository;
use domain::agent::adapter::port::{EmbeddingPort, TokenizerPort};
use domain::agent::adapter::repository::LongMemoryRepository;
use domain::agent::service::memory::longmemory::{
    LongMemoryLlm, LongMemoryPipeline, LongMemoryService, start_consumer,
};
use domain::ssh::{
    CommandGuard, FileGuard, GuardModeStore, SshConnectionRepository, SshConnectionService,
    SshExecPort, SshFilePort, SshFileService, SshSessionPort, SshTerminalService,
    TerminalSessionPort,
};
use infrastructure::adapter::port::ssh::{
    RusshExecPort, RusshFilePort, RusshSessionPort, RusshTerminalPort,
};
use infrastructure::gateway::SftpGateway;
use infrastructure::gateway::embedding::EmbeddingGateway;
use infrastructure::gateway::llm_tokenizer::JiebaTokenizer;
use infrastructure::adapter::repository::ssh::{default_db_path, SqliteSshConnectionRepository};
use infrastructure::adapter::repository::session_memory::SqliteSessionMemoryRepository;
use infrastructure::adapter::repository::long_memory::SqliteLongMemoryRepository;
use infrastructure::dao::long_memory::LongMemoryDao;
use infrastructure::adapter::repository::config_yml::YamlAgentConfigRepository;
use axum::Router;
use tigger::{AppState, UiSocketHub, router};
use tracing::{error, info};

use crate::server::ipc_channel::IpcUiChannel;

/// resources 根目录基准：由 assemble() 在启动时置入（资源解压目录）
static RESOURCES_DIR_BASE: OnceLock<PathBuf> = OnceLock::new();

/// 启动时从 yml 加载 agent 配置
fn load_agent_configs() -> Result<Vec<domain::agent::model::valobj::agent_config::AgentConfig>, Box<dyn std::error::Error + Send + Sync>> {
    let manifest_path = resources_dir().join("agent_config").join("agents.yml");

    let repo = YamlAgentConfigRepository::new(manifest_path);
    let config_map = repo.load_all()?;

    // HashMap → Vec（取 value）
    Ok(config_map.into_values().collect())
}

/// 资源配置根目录（yml 清单、Skills 技能书的共同 base）
///
/// 优先级：`AISSH_RESOURCES_DIR` env → assemble 传入的解压目录（默认）→ manifest 相对路径（dev 兜底）
fn resources_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("AISSH_RESOURCES_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Some(dir) = RESOURCES_DIR_BASE.get() {
        return dir.clone();
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("server")
        .join("crates")
        .join("infrastructure")
        .join("resources")
}

/// 启动时加载命令拦截守卫(危险命令规则)
///
/// 读取 resources/rule_config/command_guard.yml:存在则按其 rules 整体替换内置规则,
/// 缺失或解析失败回落内置规则并告警——不阻断启动。
fn load_command_guard() -> Arc<CommandGuard> {
    let path = resources_dir().join("rule_config").join("command_guard.yml");
    match CommandGuard::load_from_yml(&path) {
        Ok(guard) => {
            info!(
                "🛡️ 命令拦截守卫已加载: {} 条规则 ({})",
                guard.rule_count(),
                path.display()
            );
            Arc::new(guard)
        }
        Err(e) => {
            error!(
                "⚠️ 命令拦截规则加载失败({}),回落内置规则: {}",
                path.display(),
                e
            );
            Arc::new(
                CommandGuard::with_builtin_rules()
                    .expect("内置默认规则应可编译(已被单测覆盖)"),
            )
        }
    }
}

/// 启动时加载文件写入守卫(危险路径规则)
///
/// 读取 resources/rule_config/file_guard.yml:存在则按其 rules 整体替换内置规则,
/// 缺失或解析失败回落内置规则并告警——不阻断启动。
fn load_file_guard() -> Arc<FileGuard> {
    let path = resources_dir().join("rule_config").join("file_guard.yml");
    match FileGuard::load_from_yml(&path) {
        Ok(guard) => {
            info!(
                "📁 文件写入守卫已加载: {} 条规则 ({})",
                guard.rule_count(),
                path.display()
            );
            Arc::new(guard)
        }
        Err(e) => {
            error!(
                "⚠️ 文件写入规则加载失败({}),回落内置规则: {}",
                path.display(),
                e
            );
            Arc::new(
                FileGuard::with_builtin_rules()
                    .expect("内置默认规则应可编译(已被单测覆盖)"),
            )
        }
    }
}

/// 后端装配（无 bind/serve）
///
/// 由 `lib.rs` 在专用 Runtime 上 `block_on` 调用；
/// 装配期 `tokio::spawn`（长期记忆消费者等）落在该 Runtime。
pub async fn assemble(
    resources_dir_base: PathBuf,
) -> Result<(AppState, Router, Arc<IpcUiChannel>), String> {
    // resources 根目录：env > 传入解压目录 > manifest 相对兜底
    let _ = RESOURCES_DIR_BASE.set(resources_dir_base);

    // === Step 1: 加载 agent 配置 ===
    let configs = match load_agent_configs() {
        Ok(c) => c,
        Err(e) => {
            error!("❌ 加载 agent 配置失败: {}", e);
            return Err(format!("加载 agent 配置失败: {e}"));
        }
    };
    info!("📂 加载了 {} 个 agent 配置", configs.len());

    // === Step 2: 创建 ArmoryFactory + 初始化责任链节点 ===
    // 注入 Skills resource 根目录(yml path 相对该目录解析,替代 Java classpath)
    let factory = Arc::new(
        ArmoryFactory::new().with_skill_loader_config(SkillLoaderConfig::new(resources_dir())),
    );
    factory.init_nodes();
    info!("🔧 ArmoryFactory 初始化完成");

    // === Step 2.5: SSH 链路装配(前置,因 local 工具需引用 SshTerminalService) ===
    // SQLite 数据库初始化（data/aissh.db，可通过 AISSH_DB_PATH 环境变量覆盖）
    let db_path = default_db_path();
    let ssh_repo = match SqliteSshConnectionRepository::open(&db_path).await {
        Ok(repo) => repo,
        Err(e) => {
            error!("❌ SSH 数据库初始化失败: {}", e);
            return Err(format!("SSH 数据库初始化失败: {e}"));
        }
    };
    info!("📂 SSH 数据库已初始化: {}", db_path.display());

    let ssh_repo: Arc<dyn SshConnectionRepository> = Arc::new(ssh_repo);
    let session_port = Arc::new(RusshSessionPort::new());
    let terminal_port = Arc::new(RusshTerminalPort::new(session_port.clone()));
    // exec 端口与终端端口共享同一批已连接会话（复用连接，channel 互相独立）
    let exec_port = Arc::new(RusshExecPort::new(session_port.clone()));
    // SFTP 网关复用同一批已连接会话（每次操作新开 sftp subsystem channel）
    let sftp_gateway = Arc::new(SftpGateway::new(session_port.clone()));
    let file_port = Arc::new(RusshFilePort::new(sftp_gateway));
    let session_port_dyn: Arc<dyn SshSessionPort> = session_port;
    let terminal_port_dyn: Arc<dyn TerminalSessionPort> = terminal_port;
    let exec_port_dyn: Arc<dyn SshExecPort> = exec_port;
    let file_port_dyn: Arc<dyn SshFilePort> = file_port;

    let ssh_connection_service = Arc::new(SshConnectionService::new(
        ssh_repo,
        session_port_dyn.clone(),
    ));
    let ssh_terminal_service = Arc::new(SshTerminalService::new(
        session_port_dyn.clone(),
        terminal_port_dyn,
        exec_port_dyn,
    ));
    let ssh_file_service = Arc::new(SshFileService::new(session_port_dyn, file_port_dyn));
    info!("🔧 SSH 服务装配完成");

    // === Step 2.5b: 长期记忆 + 里程碑快照仓储(复用同一 aissh.db,不同表) ===
    // 供 RootNode 加载历史记忆/快照、AiCallNode 持久化本轮消息/快照、MileStoneProvider 兜底加载
    let memory_repo = match SqliteSessionMemoryRepository::open(&db_path).await {
        Ok(repo) => repo,
        Err(e) => {
            error!("❌ 长期记忆数据库初始化失败: {}", e);
            return Err(format!("长期记忆数据库初始化失败: {e}"));
        }
    };
    let memory_repo: Arc<dyn SessionMemoryRepository> = Arc::new(memory_repo);
    info!("📂 会话记忆/里程碑快照仓储已初始化: {}", db_path.display());

    // === Step 2.6: 注册 local MCP 工具(在装配 agent 前) ===
    // sshExecute 对应 ssh-agent.yml 中 tool-mcp-list.local.name
    // 装配期 init_local_tools 会按名从 LocalToolRegistry clone 一份 DynamicTool

    // 命令拦截守卫 + 会话级模式暂存(危险规则 + 前端选择的拦截模式)
    let command_guard = load_command_guard();
    let guard_mode_store = Arc::new(GuardModeStore::new());

    // 前端交互链路:等待服务(choose/sshExecute 工具挂起/唤醒)
    // + 前端连接中心(WebSocket 承载 UiChoiceChannel),两类交互共用
    let waiter_service = Arc::new(WaiterService::new());
    // AppState 字段类型是具体的 Arc<UiSocketHub>，必须构造；纯 IPC 下无 WS 路由流量，保持空置
    let ui_socket_hub = Arc::new(UiSocketHub::new());
    // 前端交互通道：替换为自实现的 IPC 通道（经 tauri::ipc::Channel 回传前端）
    let ipc_ui_channel = Arc::new(IpcUiChannel::new());
    let ui_choice_channel: Arc<dyn UiChoiceChannel> = ipc_ui_channel.clone();

    // 注册 marker 完成判定版(超时由模型经 timeoutSeconds 自选);
    // 旧版稳定轮询工具 build_ssh_execute_tool 保留在代码中但不再注册
    factory.local_tool_registry().register(
        "sshExecute",
        build_ssh_execute_tool_v2(
            ssh_terminal_service.clone(),
            command_guard,
            guard_mode_store.clone(),
            waiter_service.clone(),
            ui_choice_channel.clone(),
        ),
    );

    // choose 对应 ssh-agent.yml 中 tool-mcp-list.local.name
    factory.local_tool_registry().register(
        "choose",
        build_choose_tool(waiter_service.clone(), ui_choice_channel.clone()),
    );

    // 文件写入子智能体(sshFileAgent)的 local 工具:
    // writeFile / editFile / appendFile 走 FileGuard 审批链路(与 sshExecute 同款),
    // readFile 只读不过守卫
    let file_guard = load_file_guard();
    factory.local_tool_registry().register(
        "writeFile",
        build_write_file_tool(
            ssh_file_service.clone(),
            ssh_terminal_service.clone(),
            file_guard.clone(),
            guard_mode_store.clone(),
            waiter_service.clone(),
            ui_choice_channel.clone(),
        ),
    );
    factory.local_tool_registry().register(
        "editFile",
        build_edit_file_tool(
            ssh_file_service.clone(),
            ssh_terminal_service.clone(),
            file_guard.clone(),
            guard_mode_store.clone(),
            waiter_service.clone(),
            ui_choice_channel.clone(),
        ),
    );
    factory.local_tool_registry().register(
        "appendFile",
        build_append_file_tool(
            ssh_file_service.clone(),
            ssh_terminal_service.clone(),
            file_guard.clone(),
            guard_mode_store.clone(),
            waiter_service.clone(),
            ui_choice_channel.clone(),
        ),
    );
    factory.local_tool_registry().register(
        "readFile",
        build_read_file_tool(ssh_file_service.clone(), ssh_terminal_service.clone()),
    );

    info!(
        "🔧 local 工具注册完成: LocalToolRegistry 共 {} 个",
        factory.local_tool_registry().len()
    );

    // === Step 3: async 装配所有 agent（含 MCP + local 工具初始化）===
    // accept_armory_agents 内部会先 async 连接 MCP 服务器（Streamable HTTP / Legacy SSE / Stdio）,
    // 同步收集 local 工具(DynamicTool),再启动同步责任链完成 Agent 构建

    // 意图判断子系统的 LLM 配置捕获：accept_armory_agents 会移动 configs，
    // 故先取第一个 agent 配置的 AI API + 模型名（对标 Java 由 IntentService
    // 在分类前注入 Agent 自己的 API 配置；无配置时 intent_service 为 None）
    let intent_llm_config = configs
        .first()
        .map(|c| (c.module.ai_api.clone(), c.module.chat_model.model.clone()));
    // 长期记忆向量化 API：优先 module.embedding-api（可指向独立的向量服务），
    // 未配置时降级复用主模型 ai-api
    let embedding_api_config = configs.first().map(|c| {
        c.module
            .embedding_api
            .clone()
            .unwrap_or_else(|| c.module.ai_api.clone())
    });

    let service = ArmoryService::new(factory.clone());
    if let Err(e) = service.accept_armory_agents(configs).await {
        error!("❌ Agent 装配失败: {}", e);
        return Err(format!("Agent 装配失败: {e}"));
    }
    info!(
        "✅ Agent 装配完成,共注册 {} 个 agent,{} 个 MCP RunningService",
        factory.agent_registry().len(),
        factory.mcp_registry().len()
    );

    // === Step 3.4: 构造 ContextService + 里程碑跟踪器单例（domain业务层上下文处理服务）===
    // milestone_tracker 为 AiCallNode(每轮 detect 写入) 与 MileStoneProvider(读取注入 prompt)
    // 共享的跨轮、按 sessionId 隔离单例
    let milestone_tracker = Arc::new(domain::agent::service::context::MileStoneTracker::new());
    // 意图上下文跟踪器单例：IntentService(分类后写) 与 IntentContextProvider(读注入 prompt) 共享
    let intent_tracker = Arc::new(domain::agent::service::intent::IntentContextTracker::new());
    // LLM 意图分类器：复用 agent 同源 AI API 配置（from_ai_api，app 层免直接依赖 rig）。
    // configs 为空（无 agent 配置）时 intent_service 为 None，AiCallNode 跳过分类与反馈回路
    let intent_service = intent_llm_config.as_ref().map(|(ai_api, model)| {
        Arc::new(domain::agent::service::intent::IntentService::new(
            intent_tracker.clone(),
            Some(domain::agent::service::intent::LLMIntentClassifier::from_ai_api(
                ai_api,
                model.clone(),
            )),
        ))
    });

    // === Step 3.4b: 构造长期记忆服务（旁路消费者）===
    // 无 agent 配置（无 AI API）时整体跳过：召回 provider 不注册、收尾触发不执行
    let (long_memory_pipeline, long_memory_rx) = LongMemoryPipeline::channel();
    let mut long_memory_repo_opt: Option<Arc<dyn LongMemoryRepository>> = None;
    let long_memory_service: Option<Arc<LongMemoryService>> =
        if let (Some((ai_api, model)), Some(emb_api)) = (&intent_llm_config, &embedding_api_config) {
            match LongMemoryDao::open(&db_path).await {
                Ok(dao) => {
                    let repo: Arc<dyn LongMemoryRepository> =
                        Arc::new(SqliteLongMemoryRepository::new(Arc::new(dao)));
                    long_memory_repo_opt = Some(repo.clone());
                    let tokenizer: Arc<dyn TokenizerPort> = Arc::new(JiebaTokenizer::new());
                    // 向量化走专用 API（未配置时 emb_api 即主 ai-api）
                    let embedding: Arc<dyn EmbeddingPort> = match EmbeddingGateway::new(
                        emb_api,
                        emb_api.embedding_model.clone(),
                    ) {
                        Ok(g) => Arc::new(g),
                        Err(e) => {
                            error!("❌ 长期记忆向量化网关初始化失败: {e}");
                            return Err(format!("长期记忆向量化网关初始化失败: {e}"));
                        }
                    };
                    let llm = Arc::new(LongMemoryLlm::from_ai_api(ai_api, model.clone()));
                    Some(Arc::new(LongMemoryService::new(
                        repo,
                        memory_repo.clone(),
                        tokenizer,
                        embedding,
                        llm,
                        Some(ssh_terminal_service.clone()),
                        long_memory_pipeline,
                    )))
                }
                Err(e) => {
                    error!("❌ 长期记忆库初始化失败: {e}");
                    return Err(format!("长期记忆库初始化失败: {e}"));
                }
            }
        } else {
            info!("长期记忆未装配（无 agent AI API 配置）");
            None
        };
    // 旁路消费者：启动补偿历史 PENDING 任务 + 常驻接收触发任务
    if let (Some(svc), Some(repo)) = (long_memory_service.clone(), long_memory_repo_opt) {
        let write = svc.write_service();
        tokio::spawn(async move {
            start_consumer(write, repo, long_memory_rx).await;
        });
    }
    // 收集所有 ContextProvider 实现，按 order 降序执行富化
    let mut context_service_inner = domain::agent::service::context::ContextService::new();
    context_service_inner.register(Box::new(
        domain::agent::service::context::SystemInfoContextProvider::new(
            ssh_terminal_service.clone(),
        ),
    ));
    context_service_inner.register(Box::new(
        domain::agent::service::context::MileStoneProvider::new(
            milestone_tracker.clone(),
            memory_repo.clone(),
        ),
    ));
    // 意图富化（order=75）：分类先于富化执行，provider 经 tracker 读最近意图注入 [用户意图]
    context_service_inner.register(Box::new(
        domain::agent::service::context::IntentContextProvider::new(intent_tracker),
    ));
    // 长期记忆召回富化（order=80）：按 {user_id}:{connection_id} 作用域混合召回 top5 前缀注入
    if let Some(svc) = &long_memory_service {
        context_service_inner.register(Box::new(
            domain::agent::service::context::LongMemoryContextProvider::new(
                svc.recall_service(),
                Some(ssh_terminal_service.clone()),
            ),
        ));
    }
    // 最近用户消息富化（order=25）：经 SessionMemoryRepository 按 sessionId 查库，
    // 注入最近 2 条用户原消息（富化前口径），不触碰 runtime 链路
    context_service_inner.register(Box::new(
        domain::agent::service::context::RecentUserMessagesProvider::new(memory_repo.clone()),
    ));
    let context_service = Arc::new(context_service_inner);

    // === Step 3.5: 构造 AIAgentReActService（agent_runtime 层）===
    // agent 装配完成后才能拿到 AgentRegistry，故 ReAct service 必须在此处构造
    let ai_agent_react_service = Arc::new(AIAgentReActService::new(
        factory.agent_registry().clone(),
        context_service,
        milestone_tracker,
        memory_repo,
        intent_service,
        long_memory_service,
    ));

    // === Step 4: 构建 AppState + 启动 axum ===
    let state = AppState {
        registry: factory.agent_registry().clone(),
        _factory: factory.clone(), // 持有 ArmoryFactory 生命周期 = App 生命周期
        ssh_connection_service,
        ssh_terminal_service,
        ssh_file_service,
        ai_agent_react_service,
        waiter_service,
        ui_socket_hub,
        guard_mode_store,
    };

    // 纯 IPC：不 bind、不 serve。Router 经 Tauri State 保活，由 ipc 命令层 oneshot 直调
    let router = router(state.clone());
    info!("🚀 后端装配完成（纯 IPC，无 TCP 监听）");
    Ok((state, router, ipc_ui_channel))
}
