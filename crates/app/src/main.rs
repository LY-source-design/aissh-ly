// app：应用启动入口
// 完整装配链路：加载配置 → ArmoryFactory → init_nodes → async accept_armory_agents
// （含 MCP 工具初始化）→ 注册到 AgentRegistry → axum serve

use std::path::PathBuf;
use std::sync::Arc;

use agent_runtime::AIAgentReActService;
use domain::agent::service::armory::matter::mcp::server::{
    build_append_file_tool, build_choose_tool, build_edit_file_tool, build_read_file_tool,
    build_ssh_execute_tool_v2, build_write_file_tool,
};
use domain::agent::service::armory::matter::skills::SkillLoaderConfig;
use domain::agent::service::armory::{ArmoryFactory, ArmoryService};
use domain::agent::{AgentConfigRepository, UiChoiceChannel, WaiterService};
use domain::agent::SessionMemoryRepository;
use domain::ssh::{
    CommandGuard, FileGuard, GuardModeStore, SshConnectionRepository, SshConnectionService,
    SshExecPort, SshFilePort, SshFileService, SshSessionPort, SshTerminalService,
    TerminalSessionPort,
};
use infrastructure::adapter::port::ssh::{
    RusshExecPort, RusshFilePort, RusshSessionPort, RusshTerminalPort,
};
use infrastructure::gateway::SftpGateway;
use infrastructure::adapter::repository::ssh::{default_db_path, SqliteSshConnectionRepository};
use infrastructure::adapter::repository::session_memory::SqliteSessionMemoryRepository;
use infrastructure::adapter::repository::config_yml::YamlAgentConfigRepository;
use tigger::{AppState, UiSocketHub, router};
use tracing::{error, info};

/// 启动时从 yml 加载 agent 配置
fn load_agent_configs() -> Result<Vec<domain::agent::model::valobj::agent_config::AgentConfig>, Box<dyn std::error::Error + Send + Sync>> {
    let manifest_path = resources_dir().join("agent_config").join("agents.yml");

    let repo = YamlAgentConfigRepository::new(manifest_path);
    let config_map = repo.load_all()?;

    // HashMap → Vec（取 value）
    Ok(config_map.into_values().collect())
}

/// 资源配置根目录（yml 清单、Skills 技能书的共同 base）
fn resources_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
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

#[tokio::main]
async fn main() {
    // 初始化日志（默认 INFO，可通过 RUST_LOG 环境变量覆盖）
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    // === Step 1: 加载 agent 配置 ===
    let configs = match load_agent_configs() {
        Ok(c) => c,
        Err(e) => {
            error!("❌ 加载 agent 配置失败: {}", e);
            return;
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
            return;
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
            return;
        }
    };
    let memory_repo: Arc<dyn SessionMemoryRepository> = Arc::new(memory_repo);
    info!("📂 长期记忆/里程碑快照仓储已初始化: {}", db_path.display());

    // === Step 2.6: 注册 local MCP 工具(在装配 agent 前) ===
    // sshExecute 对应 ssh-agent.yml 中 tool-mcp-list.local.name
    // 装配期 init_local_tools 会按名从 LocalToolRegistry clone 一份 DynamicTool

    // 命令拦截守卫 + 会话级模式暂存(危险规则 + 前端选择的拦截模式)
    let command_guard = load_command_guard();
    let guard_mode_store = Arc::new(GuardModeStore::new());

    // 前端交互链路:等待服务(choose/sshExecute 工具挂起/唤醒)
    // + 前端连接中心(WebSocket 承载 UiChoiceChannel),两类交互共用
    let waiter_service = Arc::new(WaiterService::new());
    let ui_socket_hub = Arc::new(UiSocketHub::new());
    let ui_choice_channel: Arc<dyn UiChoiceChannel> = ui_socket_hub.clone();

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

    let service = ArmoryService::new(factory.clone());
    if let Err(e) = service.accept_armory_agents(configs).await {
        error!("❌ Agent 装配失败: {}", e);
        return;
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
    let intent_service = intent_llm_config.map(|(ai_api, model)| {
        Arc::new(domain::agent::service::intent::IntentService::new(
            intent_tracker.clone(),
            Some(domain::agent::service::intent::LLMIntentClassifier::from_ai_api(
                &ai_api, model,
            )),
        ))
    });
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
    let context_service = Arc::new(context_service_inner);

    // === Step 3.5: 构造 AIAgentReActService（agent_runtime 层）===
    // agent 装配完成后才能拿到 AgentRegistry，故 ReAct service 必须在此处构造
    let ai_agent_react_service = Arc::new(AIAgentReActService::new(
        factory.agent_registry().clone(),
        context_service,
        milestone_tracker,
        memory_repo,
        intent_service,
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

    let app = router(state);

    let listener = match tokio::net::TcpListener::bind("0.0.0.0:8080").await {
        Ok(l) => l,
        Err(e) => {
            error!(err = %e, "Failed to bind port 8080");
            return;
        }
    };

    info!("🚀 Server running at http://localhost:8080");

    if let Err(e) = axum::serve(listener, app).await {
        error!(err = %e, "Server exited with error");
    }
}
