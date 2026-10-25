//! test_workflows_sink — 三种 Workflow + Sink 事件验证
//!
//! 每个 workflow 装配时 factory.with_event_sink(recording) 注入全局 RecordingSink,
//! factory.create_context 会把它与 yml module.sinks 组合成 CompositeSink → 经
//! AiAgentRegisterVO(event_sink/event_sequence) 透传给 runner。
//! run() helper 消费 runner.run_stream() 产出的 AgentEvent 流,在测试内复现
//! runtime 层 SinkService 的"流经即下沉":手动分配 sequence + 逐事件推
//! RecordingSink(事件本体不变)。
//! 跑完后 drain() RecordingSink 验证事件数量、种类、agent_name 覆盖、sequence 递增、
//! 以及工作流边界事件(WorkflowStart / WorkflowComplete)。
//!
//! 手动运行:
//!   cargo test -p domain --test test_workflows_sink -- --ignored
//!   cargo test -p domain --test test_workflows_sink -- --ignored test_sequential_sink

use std::path::PathBuf;
use std::sync::Arc;

use domain::agent::model::valobj::agent_config::AgentConfigWrapper;
use domain::agent::service::armory::event::{AgentEventKind, AgentEventSink, EventSequence, RecordingSink};
use domain::agent::service::armory::factory::ArmoryFactory;
use domain::agent::service::armory::service::ArmoryService;
use futures::StreamExt;
use tracing_subscriber::EnvFilter;

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .try_init();
}

fn load_yml(name: &str) -> domain::agent::model::valobj::agent_config::AgentConfig {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("infrastructure")
        .join("resources")
        .join(name);
    let content = std::fs::read_to_string(&path).expect(&format!("读取 {} 失败", name));
    let wrapper: AgentConfigWrapper = serde_yaml::from_str(&content).expect(&format!("解析 {} 失败", name));
    wrapper.config
}

/// 装配 + 返回 (factory, shared_recording_sink)
async fn assemble_with_sink(config: domain::agent::model::valobj::agent_config::AgentConfig)
    -> (Arc<ArmoryFactory>, Arc<RecordingSink>)
{
    let recording = Arc::new(RecordingSink::new());
    let factory = Arc::new(ArmoryFactory::new().with_event_sink(recording.clone()));
    factory.init_nodes();

    let service = ArmoryService::new(factory.clone());
    service.accept_armory_agents(vec![config]).await.expect("装配失败");

    (factory, recording)
}

/// 消费 run_stream + 手动下沉（测试在 domain crate，不能依赖 agent_runtime，
/// 故在测试内复现 runtime 层 SinkService 的"流经即下沉"行为：
/// 序列号分配 + 逐事件推 RecordingSink，事件本体不变）
async fn run(
    factory: &Arc<ArmoryFactory>,
    recording: &RecordingSink,
    seq: &Arc<EventSequence>,
    agent_id: &str,
    msg: &str,
) -> String {
    let vo = factory
        .agent_registry()
        .get(agent_id)
        .unwrap_or_else(|| panic!("Agent 未注册: {}", agent_id));
    let mut stream = vo
        .runner
        .run_stream("test-user", "test-session", None, msg.to_string());
    let mut output = String::new();
    while let Some(mut ev) = stream.next().await {
        ev.sequence = seq.next(); // 手动分配序列号（替代原 EventAgent 内分配）
        recording.on_event(ev.clone()).await; // 手动下沉（替代原 runner 内置 sink）
        if let AgentEventKind::StepComplete = ev.kind {
            if let Some(o) = ev.output {
                output = o;
            }
        }
    }
    output
}

fn assert_event_invariants(events: &[domain::agent::service::armory::event::AgentEvent], agent_names: &[&str]) {
    assert!(!events.is_empty(), "事件不应为空");

    // sequence 单调递增
    for i in 1..events.len() {
        assert!(
            events[i].sequence > events[i - 1].sequence,
            "sequence 应单调递增: #{}({}) -> #{}({})",
            i - 1, events[i - 1].sequence,
            i, events[i].sequence
        );
    }

    // 必须有 StepStart 和 StepComplete(每个 agent 至少一对)
    let starts: Vec<_> = events.iter().filter(|e| e.kind == AgentEventKind::StepStart).collect();
    let completes: Vec<_> = events.iter().filter(|e| e.kind == AgentEventKind::StepComplete).collect();
    assert!(!starts.is_empty(), "应至少有 StepStart 事件");
    assert_eq!(
        starts.len(), completes.len(),
        "StepStart 数量应等于 StepComplete 数量"
    );

    // 必须有 WorkflowStart 和 WorkflowComplete(工作流边界事件,各 1 个)
    let wf_starts = events.iter().filter(|e| e.kind == AgentEventKind::WorkflowStart).count();
    let wf_completes = events.iter().filter(|e| e.kind == AgentEventKind::WorkflowComplete).count();
    assert_eq!(wf_starts, 1, "应有 1 个 WorkflowStart, 实际 {}", wf_starts);
    assert_eq!(wf_completes, 1, "应有 1 个 WorkflowComplete, 实际 {}", wf_completes);

    // agent_name 覆盖了预期的 agent
    let mut all_names: Vec<&str> = events.iter().map(|e| e.agent_name.as_str()).collect();
    all_names.sort();
    all_names.dedup();
    for expected in agent_names {
        assert!(
            all_names.contains(expected),
            "事件应包含 agent_name='{}', 实际: {:?}",
            expected, all_names
        );
    }

    tracing::info!(
        "✅ 事件检查: {} 个事件, StepStart/StepComplete 各 {} 个, agent_names {:?}",
        events.len(), starts.len(), all_names
    );
}

// ============================================================================
// Sequential Sink: writer → reviewer → improver
// ============================================================================

#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_sequential_sink() {
    init_tracing();
    tracing::info!("============ Sequential + Sink ============");

    let config = load_yml("sequential-blog-workflow.yml");
    let agent_id = config.agent.agent_id.clone();

    let (factory, recording) = assemble_with_sink(config).await;

    let seq = Arc::new(EventSequence::default());
    let output = run(&factory, &recording, &seq, &agent_id, "写一篇关于 Rust Tokio 的博客").await;
    tracing::info!("output ({} 字): {}", output.len(), &output[..output.len().min(100)]);

    let events = recording.drain();
    assert_event_invariants(&events, &["writer", "reviewer", "improver"]);

    // Sequential 应收到 3 组 StepStart/StepComplete(3 个 agent)
    let step_starts = events.iter().filter(|e| e.kind == AgentEventKind::StepStart).count();
    assert_eq!(step_starts, 3, "Sequential 应有 3 个 StepStart(writer/reviewer/improver)");

    // 应有 StreamChunk(流式输出)
    let stream_chunks = events.iter().filter(|e| e.kind == AgentEventKind::StreamChunk).count();
    assert!(stream_chunks > 0, "应有 StreamChunk 事件, 实际 {}", stream_chunks);

    tracing::info!("✅ Sequential Sink 通过 ({} events)", events.len());
}

// ============================================================================
// Loop Sink: coder → reviewer(多轮循环)
// ============================================================================

#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_loop_sink() {
    init_tracing();
    tracing::info!("============ Loop + Sink ============");

    let config = load_yml("loop-code-workflow.yml");
    let agent_id = config.agent.agent_id.clone();

    let (factory, recording) = assemble_with_sink(config).await;

    let seq = Arc::new(EventSequence::default());
    let output = run(
        &factory,
        &recording,
        &seq,
        &agent_id,
        "写一个 Rust 函数,计算斐波那契数列的第 n 项",
    ).await;
    tracing::info!("output ({} 字)", output.len());

    let events = recording.drain();
    // Loop 可能循环 1~N 轮,每轮都有 coder + reviewer
    assert_event_invariants(&events, &["coder", "reviewer"]);

    let step_starts = events.iter().filter(|e| e.kind == AgentEventKind::StepStart).count();
    assert!(step_starts >= 2, "Loop 至少应有 coder + reviewer 各 1 次(>=2 StepStart), 实际 {}", step_starts);

    tracing::info!("✅ Loop Sink 通过 ({} events, {} StepStart)", events.len(), step_starts);
}

// ============================================================================
// Parallel Sink: writer-1 + writer-2 并行
// ============================================================================

#[tokio::test(flavor = "multi_thread")]
#[ignore = "需要真实 API Key"]
async fn test_parallel_sink() {
    init_tracing();
    tracing::info!("============ Parallel + Sink ============");

    let config = load_yml("parallel-blog-workflow.yml");
    let agent_id = config.agent.agent_id.clone();

    let (factory, recording) = assemble_with_sink(config).await;

    let seq = Arc::new(EventSequence::default());
    let output = run(&factory, &recording, &seq, &agent_id, "写一篇关于 Rust 所有权的博客").await;
    tracing::info!("output ({} 字)", output.len());

    let events = recording.drain();
    assert_event_invariants(&events, &["writer-1", "writer-2"]);

    let step_starts = events.iter().filter(|e| e.kind == AgentEventKind::StepStart).count();
    assert_eq!(step_starts, 2, "Parallel 应有 writer-1 + writer-2 各 1 次 StepStart, 实际 {}", step_starts);

    tracing::info!("✅ Parallel Sink 通过 ({} events)", events.len());
}
