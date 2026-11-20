//! bench_recall — 长期记忆召回 token 压缩 Benchmark
//!
//! 目标：为简历/评审产出三个可复现的量化指标（走生产同款召回链路 RecallService::hybrid_recall）：
//! 1. token 压缩率：全量候选注入 vs 实际 top5 注入（同一格式、同一计数器 cl100k_base）
//! 2. 关键事实命中率 hit@5：预标注"应被召回"的条目是否出现在注入结果中
//! 3. 召回延迟 p50/p95：hybrid_recall 单次耗时（含 1 次向量化调用）
//!
//! 数据集：内置 60 条运维长期记忆（fact/preference/constraint/pattern + 干扰项），
//! 16 组预标注查询（关键词直连型 / 同义改写型 / 混合型）。
//!
//! 运行：cargo run -p infrastructure --release --example bench_recall
//! 前提：resources/agent_config/agents.yml 指向的配置含可用 embedding API。
//!
//! 注意：token 绝对值按 cl100k_base 估算，与中文模型实际 tokenizer 有偏差；
//! 压缩率两侧用同一计数器与格式，对计数误差免疫。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{bail, Context as _, Result};
use domain::agent::adapter::port::{EmbeddingPort, TokenizerPort};
use domain::agent::adapter::repository::LongMemoryRepository;
use domain::agent::model::valobj::agent_config::AiApi;
use domain::agent::service::memory::longmemory::model::{
    LongMemoryEntry, MemoryCategory, MemoryStatus,
};
use domain::agent::service::memory::longmemory::RecallService;
use domain::agent::AgentConfigRepository;
use infrastructure::adapter::repository::config_yml::YamlAgentConfigRepository;
use infrastructure::adapter::repository::long_memory::SqliteLongMemoryRepository;
use infrastructure::dao::long_memory::LongMemoryDao;
use infrastructure::gateway::embedding::EmbeddingGateway;
use infrastructure::gateway::llm_tokenizer::JiebaTokenizer;
use tiktoken_rs::CoreBPE;

/// 记忆作用域（模拟「用户:连接」）
const FLAG: &str = "bench-user:bench-conn";

// ============================================================================
// 数据集 — 60 条长期记忆（15 fact / 8 preference / 8 constraint / 10 pattern / 19 干扰）
// ============================================================================

struct EntryDef {
    category: MemoryCategory,
    confidence: f64,
    message: &'static str,
}

const fn f(c: f64, m: &'static str) -> EntryDef {
    EntryDef { category: MemoryCategory::Fact, confidence: c, message: m }
}
const fn p(c: f64, m: &'static str) -> EntryDef {
    EntryDef { category: MemoryCategory::Preference, confidence: c, message: m }
}
const fn c(c: f64, m: &'static str) -> EntryDef {
    EntryDef { category: MemoryCategory::Constraint, confidence: c, message: m }
}
const fn g(c: f64, m: &'static str) -> EntryDef {
    EntryDef { category: MemoryCategory::Pattern, confidence: c, message: m }
}

#[rustfmt::skip]
static ENTRIES: &[EntryDef] = &[
    // ---- Fact（15）----
    f(88.0, "web-01 服务器内网 IP 是 10.0.12.31"),
    f(92.0, "web-01 的 MySQL 端口是 3307，不是默认的 3306"),
    f(85.0, "db-01 承载订单库，连接地址是 10.0.12.40:3306"),
    f(90.0, "nginx 主配置文件在 /etc/nginx/nginx.conf"),
    f(82.0, "应用日志统一存放在 /var/log/myapp/ 目录"),
    f(87.0, "Redis 部署在 cache-01，端口 6380，且需要密码认证"),
    f(78.0, "生产环境 Kubernetes 集群版本是 1.28"),
    f(84.0, "跳板机地址是 10.0.0.5，SSH 端口 2222"),
    f(75.0, "测试环境的 Elasticsearch 集群有 3 个节点"),
    f(80.0, "应用的 crontab 定时任务配置在 /etc/cron.d/app/"),
    f(83.0, "admin 用户只允许从跳板机登录"),
    f(79.0, "web-01 的数据盘是 500G SSD，挂载在 /data"),
    f(81.0, "监控告警链路是 Prometheus 加 Alertmanager"),
    f(77.0, "Java 服务的堆内存上限配置为 4G"),
    f(74.0, "灰度发布用 nginx 权重切流，不走网关"),
    // ---- Preference（8）----
    p(72.0, "编辑配置文件习惯用 vim，不用 nano"),
    p(85.0, "部署脚本统一放在 /opt/scripts/ 目录"),
    p(70.0, "排查问题时习惯先看日志再重启服务"),
    p(88.0, "变更操作要在低峰期 22:00 之后执行"),
    p(71.0, "查服务状态习惯先用 systemctl status 确认"),
    p(68.0, "看日志时要求同时给出最近 100 行"),
    p(73.0, "每次发布用 git tag 标记版本"),
    p(76.0, "服务器命名习惯是角色-编号，比如 web-01"),
    // ---- Constraint（8）----
    c(95.0, "生产库执行 rm 删除前必须先备份"),
    c(93.0, "禁止在 db-01 上执行不带 WHERE 的 UPDATE"),
    c(91.0, "重启 web-01 前必须先从负载均衡摘除流量"),
    c(89.0, "生产环境禁止用 kill -9 结束 Java 进程"),
    c(90.0, "修改 nginx 配置后必须先执行 nginx -t 校验"),
    c(86.0, "磁盘使用率超过 85% 必须立即清理"),
    c(87.0, "不允许在周五下午发布新版本"),
    c(82.0, "清理日志前必须确认是否有部门还在消费该日志"),
    // ---- Pattern（10）----
    g(84.0, "排查 502 的流程：先查后端服务健康，再查 nginx 错误日志"),
    g(85.0, "磁盘满的标准处理：先用 du 定位大文件，确认后再清理"),
    g(80.0, "升级 JDK 的步骤：备份软链、解压新版、切换软链、验证 java -version"),
    g(78.0, "查 Java 内存泄漏：先用 jmap 导出 dump，再用 MAT 分析"),
    g(83.0, "发布标准流程：打 tag、构建镜像、滚动更新、观察 10 分钟"),
    g(81.0, "恢复 MySQL 主从复制：show slave status 定位错误、跳过事务、重启复制"),
    g(79.0, "SSH 连不上的排查顺序：先 ping 通不通，再 telnet 端口，最后查防火墙"),
    g(77.0, "清理 Docker 前先用 docker system df 确认占用"),
    g(82.0, "查 CPU 飙高：top -Hp 找线程号，再用 jstack 转储分析"),
    g(80.0, "服务起不来的排查：先看 journalctl 日志，再手动前台启动看报错"),
    // ---- 干扰条目（19，撑大候选池）----
    f(65.0, "blog-01 服务器上部署的是 WordPress"),
    f(66.0, "内部 wiki 地址是 wiki.company.internal"),
    f(62.0, "办公网打印机 IP 是 192.168.1.50"),
    f(63.0, "公司 VPN 客户端要求 5.2 以上版本"),
    f(60.0, "测试环境 Jira 账号每月 1 号重置密码"),
    f(50.0, "食堂每周三供应火锅"),
    f(45.0, "团建活动安排在下季度第一个月"),
    f(68.0, "report-01 跑的是 Python 报表脚本"),
    f(75.0, "backup-01 每天凌晨 2 点做全量备份"),
    p(55.0, "Grafana 监控大盘用暗色主题"),
    f(70.0, "报表脚本每周一早 8 点定时执行"),
    f(64.0, "文件服务器 SFTP 端口是 22"),
    f(67.0, "test-01 的 MySQL 版本是 8.0.35"),
    p(58.0, "测试环境习惯用 root 直连"),
    f(61.0, "wiki 服务器在机房 B 列第 4 个机柜"),
    p(59.0, "开发同学常用 VSCode Remote 连测试机"),
    f(71.0, "monitor-01 的 Grafana 端口是 3000"),
    f(60.0, "测试环境密码统一是 Test@2024"),
    f(69.0, "ci-runner 每晚 23 点执行全量回归"),
];

// ============================================================================
// 测试查询 — 16 组（7 关键词直连 / 6 同义改写 / 3 混合），每组标注期望命中条目
// ============================================================================

struct QueryDef {
    kind: &'static str, // 展示用：keyword / semantic / mixed
    query: &'static str,
    expect: &'static str, // 期望出现在 top5 的条目 message（与 ENTRIES 中一条完全一致）
}

#[rustfmt::skip]
static QUERIES: &[QueryDef] = &[
    // 关键词直连型（BM25 应直接命中）
    QueryDef { kind: "keyword", query: "web-01 的 mysql 跑在哪个端口",        expect: "web-01 的 MySQL 端口是 3307，不是默认的 3306" },
    QueryDef { kind: "keyword", query: "nginx 的配置文件在哪",               expect: "nginx 主配置文件在 /etc/nginx/nginx.conf" },
    QueryDef { kind: "keyword", query: "跳板机的 ssh 端口是多少",            expect: "跳板机地址是 10.0.0.5，SSH 端口 2222" },
    QueryDef { kind: "keyword", query: "部署脚本放在哪个目录",               expect: "部署脚本统一放在 /opt/scripts/ 目录" },
    QueryDef { kind: "keyword", query: "磁盘使用率超过多少要处理",           expect: "磁盘使用率超过 85% 必须立即清理" },
    QueryDef { kind: "keyword", query: "cpu 飙高怎么排查",                   expect: "查 CPU 飙高：top -Hp 找线程号，再用 jstack 转储分析" },
    QueryDef { kind: "keyword", query: "灰度怎么做",                         expect: "灰度发布用 nginx 权重切流，不走网关" },
    // 同义改写型（关键词错开，主要靠语义通道）
    QueryDef { kind: "semantic", query: "缓存服务需要密码吗",                expect: "Redis 部署在 cache-01，端口 6380，且需要密码认证" },
    QueryDef { kind: "semantic", query: "删文件之前要做什么",                expect: "生产库执行 rm 删除前必须先备份" },
    QueryDef { kind: "semantic", query: "重启线上机器前有什么讲究",          expect: "重启 web-01 前必须先从负载均衡摘除流量" },
    QueryDef { kind: "semantic", query: "服务内存溢出怎么查",                expect: "查 Java 内存泄漏：先用 jmap 导出 dump，再用 MAT 分析" },
    QueryDef { kind: "semantic", query: "机器连不上按什么顺序查",            expect: "SSH 连不上的排查顺序：先 ping 通不通，再 telnet 端口，最后查防火墙" },
    QueryDef { kind: "semantic", query: "什么时间点不能发版",                expect: "不允许在周五下午发布新版本" },
    // 混合型（部分关键词重叠 + 语义辅助）
    QueryDef { kind: "mixed", query: "改完 nginx 要先干什么",                expect: "修改 nginx 配置后必须先执行 nginx -t 校验" },
    QueryDef { kind: "mixed", query: "线上 502 了从哪入手",                  expect: "排查 502 的流程：先查后端服务健康，再查 nginx 错误日志" },
    QueryDef { kind: "mixed", query: "磁盘快满了怎么处理",                   expect: "磁盘满的标准处理：先用 du 定位大文件，确认后再清理" },
];

// ============================================================================
// 工具函数
// ============================================================================

/// 按 LongMemoryContextProvider 的生产注入格式拼「长期记忆」段
/// items: (类别标签, 正文, 相关度)
fn format_injection(items: &[(String, String, f64)]) -> String {
    let mut body = String::from("[长期记忆 — 与当前问题相关的用户偏好/事实/历史经验,按相关度排序]\n");
    for (i, (label, message, score)) in items.iter().enumerate() {
        body.push_str(&format!("{}. [{}] {} (相关度 {:.0})\n", i + 1, label, message, score));
    }
    body.push('\n');
    body
}

fn count_tokens(bpe: &CoreBPE, text: &str) -> usize {
    bpe.encode_ordinary(text).len()
}

fn percentile(sorted: &[u128], pct: usize) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (sorted.len() * pct / 100).min(sorted.len() - 1);
    sorted[idx]
}

// ============================================================================
// 主流程
// ============================================================================

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();

    // ===== 1. 加载配置（与 main.rs 同源：agents.yml → 首 agent 的 embedding 配置）=====
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("resources")
        .join("agent_config")
        .join("agents.yml");
    let config = YamlAgentConfigRepository::new(manifest)
        .load_all()
        .map_err(|e| anyhow::anyhow!("加载 agent 配置失败: {e}"))?
        .into_values()
        .next()
        .context("agents.yml 未声明任何 agent 配置")?;
    let emb_api: AiApi = config
        .module
        .embedding_api
        .clone()
        .unwrap_or_else(|| config.module.ai_api.clone());
    println!("📋 embedding 模型: {}", emb_api.embedding_model);

    // ===== 2. 构造组件（生产同款）=====
    let tokenizer: Arc<dyn TokenizerPort> = Arc::new(JiebaTokenizer::new());
    let embedding: Arc<dyn EmbeddingPort> = Arc::new(
        EmbeddingGateway::new(&emb_api, emb_api.embedding_model.clone())
            .context("EmbeddingGateway 初始化失败")?,
    );

    // 独立 bench 库：存在即删，保证每轮干净（连带 WAL/SHM 残留）
    let db_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("data")
        .join("bench_recall.db");
    for suffix in ["", "-wal", "-shm"] {
        let path = PathBuf::from(format!("{}{}", db_path.display(), suffix));
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("删除旧 bench 库失败: {}", path.display()))?;
        }
    }
    let dao = Arc::new(LongMemoryDao::open(&db_path).await?);
    let repo: Arc<dyn LongMemoryRepository> =
        Arc::new(SqliteLongMemoryRepository::new(dao.clone()));

    // ===== 3. 预置数据集：jieba 分词 + 真实向量化（与生产写入管线同口径）=====
    println!("🌱 预置 {} 条记忆（真实 embedding，逐条向量化）...", ENTRIES.len());
    let mut seed: Vec<LongMemoryEntry> = Vec::with_capacity(ENTRIES.len());
    for (i, def) in ENTRIES.iter().enumerate() {
        let keywords = tokenizer
            .tokenize(def.message)
            .await
            .with_context(|| format!("分词失败: {}", def.message))?;
        let vec = embedding
            .embed(def.message)
            .await
            .with_context(|| format!("向量化失败(第 {} 条, 检查 embedding API): {}", i + 1, def.message))?;
        seed.push(LongMemoryEntry {
            id: 0,
            flag: FLAG.to_string(),
            category: def.category,
            message: def.message.to_string(),
            confidence: def.confidence,
            status: MemoryStatus::Active,
            embedding: Some(vec),
            embedding_model: embedding.model_name().to_string(),
            keywords,
            created_ts: 0,
            last_use_ts: 0,
            updated_ts: 0,
        });
    }
    dao.insert_entries(&seed).await?;
    let candidates = repo.query_active(FLAG).await?;
    println!("   落库 {} 条 ACTIVE", candidates.len());

    // ===== 4. token 计数器（cl100k_base，两侧同口径）=====
    let bpe = tiktoken_rs::cl100k_base().map_err(|e| anyhow::anyhow!("cl100k_base 初始化失败: {e}"))?;

    // 全量注入基线：60 条候选全部按注入格式塞进 prompt
    let baseline_items: Vec<(String, String, f64)> = candidates
        .iter()
        .map(|e| (e.category.label().to_string(), e.message.clone(), e.confidence))
        .collect();
    let baseline_tokens = count_tokens(&bpe, &format_injection(&baseline_items));
    println!("📊 全量注入基线: {} 条 / {} tokens (cl100k_base)", candidates.len(), baseline_tokens);

    // ===== 5. 逐查询执行生产召回链路 =====
    let recall = Arc::new(RecallService::new(repo, tokenizer, embedding));

    println!("\n{:<3} {:<9} {:<26} {:<3} {:<6} {:<8} {:<8} {:<8}", "#", "类型", "查询", "命中", "注入条", "注入tok", "耗时ms", "top1分");
    println!("{}", "-".repeat(86));

    let mut hit_count = 0usize;
    let mut injected_total = 0usize;
    let mut actual_total = 0usize;
    let mut latencies: Vec<u128> = Vec::with_capacity(QUERIES.len());

    for (i, q) in QUERIES.iter().enumerate() {
        let t0 = Instant::now();
        let scored = recall.hybrid_recall(FLAG, q.query).await;
        let dt = t0.elapsed().as_millis();
        latencies.push(dt);

        let actual_items: Vec<(String, String, f64)> = scored
            .iter()
            .map(|s| (s.entry.category.label().to_string(), s.entry.message.clone(), s.final_score))
            .collect();
        let actual_tokens = count_tokens(&bpe, &format_injection(&actual_items));
        let hit = scored.iter().any(|s| s.entry.message == q.expect);
        let top1 = scored.first().map(|s| s.final_score).unwrap_or(0.0);

        if hit {
            hit_count += 1;
        }
        injected_total += scored.len();
        actual_total += actual_tokens;

        println!(
            "{:<3} {:<9} {:<26} {:<3} {:<6} {:<8} {:<8} {:<8.1}",
            i + 1,
            q.kind,
            if q.query.chars().count() > 12 { q.query.chars().take(12).collect::<String>() + "…" } else { q.query.to_string() },
            if hit { "✓" } else { "✗" },
            scored.len(),
            actual_tokens,
            dt,
            top1,
        );
    }

    // ===== 6. 汇总 =====
    let n = QUERIES.len() as f64;
    let avg_injected = injected_total as f64 / n;
    let avg_actual = actual_total as f64 / n;
    let baseline_total = baseline_tokens * QUERIES.len();
    let compression = 100.0 * (1.0 - actual_total as f64 / baseline_total as f64);
    let mut lat_sorted = latencies.clone();
    lat_sorted.sort_unstable();

    println!("{}", "-".repeat(86));
    println!("\n================= 汇总（cl100k_base 估算口径）=================");
    println!("候选池            : {} 条 ACTIVE", candidates.len());
    println!("平均注入条数      : {:.1} 条（仅保留候选的 {:.1}%）", avg_injected, 100.0 * avg_injected / candidates.len() as f64);
    println!("注入 token（均值） : 全量 {} → 实际 {:.0}，压缩率 {:.1}%", baseline_tokens, avg_actual, compression);
    println!("关键事实命中 hit@5 : {}/{}（{:.0}%）", hit_count, QUERIES.len(), 100.0 * hit_count as f64 / n);
    println!("召回延迟          : p50={}ms，p95={}ms（含 1 次向量化调用）", percentile(&lat_sorted, 50), percentile(&lat_sorted, 95));
    println!("\n简历表述：");
    println!(
        "  长期记忆 BM25+向量混合召回重排后仅注入 top5：{} 条候选、{} 组查询回放下，",
        candidates.len(),
        QUERIES.len()
    );
    println!("  prompt 注入 token 较全量下降 {:.0}%，关键事实命中 {}/{}，召回 p95={}ms。", compression, hit_count, QUERIES.len(), percentile(&lat_sorted, 95));

    if !std::env::var("BENCH_STRICT").unwrap_or_default().is_empty() && hit_count < QUERIES.len() {
        bail!("严格模式：存在未命中查询（hit@5 = {}/{}）", hit_count, QUERIES.len());
    }
    Ok(())
}
