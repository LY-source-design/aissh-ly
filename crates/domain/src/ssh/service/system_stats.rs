//! service::system_stats — 服务器性能状态采集（exec 通道，纯函数可单测）
//!
//! 职责：
//! - [`build_stats_command`]：构造单行 shell 采集命令，用 `echo '@@KEY@@'` 分节，
//!   一次 exec 返回全量指标（CPU/内存/交换/负载/磁盘/网络/延迟/Top 进程）；
//! - [`parse_server_stats`]：把命令输出解析为 [`ServerStats`] 快照；
//! - CPU 与网络速率：命令内 `sleep 1` 两次采样差值计算（STAT1/STAT2、NET1/NET2）。
//!
//! 面向 Linux（/proc、ps、df、ping、hostname）；Windows 目标机不适用。
//! 采集经由 SshTerminalService::execute_command_exec 的独立 exec channel 执行，
//! 与终端（PTY shell）会话完全隔离，互不干扰。

use std::collections::HashMap;

use crate::ssh::entity::{DiskInfo, MemUsage, NetInfo, ProcInfo, ServerStats};

/// 采集命令：单行 shell 脚本，`echo '@@KEY@@'` 分节、`;` 连接
///
/// 设计要点：
/// - CPU 与网络速率需要两次采样差值，`sleep 1` 后各再采一次（STAT2 / NET2）；
/// - 全程只读 /proc 与标准命令（ps/df/ping/hostname），对系统无副作用；
/// - ping 失败（无 ICMP 权限或命令缺失）时该节为空，latency 为 None，不影响其他指标；
/// - `ps` 默认带表头，故 `head -6` 取表头 + Top5 进程，解析时按数值行过滤。
pub fn build_stats_command() -> String {
    concat!(
        "echo '@@IP@@'; hostname -I; ",
        "echo '@@UPTIME@@'; cat /proc/uptime; ",
        "echo '@@LOADAVG@@'; cat /proc/loadavg; ",
        "echo '@@MEMINFO@@'; cat /proc/meminfo; ",
        "echo '@@STAT1@@'; grep '^cpu ' /proc/stat; ",
        "echo '@@NET1@@'; cat /proc/net/dev; ",
        "sleep 1; ",
        "echo '@@STAT2@@'; grep '^cpu ' /proc/stat; ",
        "echo '@@NET2@@'; cat /proc/net/dev; ",
        "echo '@@PS@@'; ps -eo rss,pcpu,comm --sort=-rss | head -6; ",
        "echo '@@DF@@'; df -PB1 | tail -n +2; ",
        "echo '@@PING@@'; ping -c1 -W1 127.0.0.1 | grep -oE 'time=[0-9.]+'; ",
        "echo '@@END@@'",
    )
    .to_string()
}

/// 解析采集命令输出为 [`ServerStats`] 快照
///
/// 容错策略：任意分节缺失/异常时该字段给零值或 None，不影响其他分节解析
/// （前端按字段渲染，单点失败不导致整面板不可用）。
pub fn parse_server_stats(output: &str) -> ServerStats {
    let sections = split_sections(output);
    ServerStats {
        ip: parse_ip(sections.get("IP").map(String::as_str).unwrap_or("")),
        uptime_secs: parse_uptime(sections.get("UPTIME").map(String::as_str).unwrap_or("")),
        load: parse_loadavg(sections.get("LOADAVG").map(String::as_str).unwrap_or("")),
        cpu: parse_cpu(
            sections.get("STAT1").map(String::as_str).unwrap_or(""),
            sections.get("STAT2").map(String::as_str).unwrap_or(""),
        ),
        mem: parse_meminfo(
            sections.get("MEMINFO").map(String::as_str).unwrap_or(""),
            false,
        ),
        swap: parse_meminfo(
            sections.get("MEMINFO").map(String::as_str).unwrap_or(""),
            true,
        ),
        net: parse_net(
            sections.get("NET1").map(String::as_str).unwrap_or(""),
            sections.get("NET2").map(String::as_str).unwrap_or(""),
        ),
        latency_ms: parse_ping(sections.get("PING").map(String::as_str).unwrap_or("")),
        disks: parse_df(sections.get("DF").map(String::as_str).unwrap_or("")),
        procs: parse_ps(sections.get("PS").map(String::as_str).unwrap_or("")),
    }
}

// ============================================================================
// 分节切分
// ============================================================================

/// 按 `@@KEY@@` 标记切分输出：标记行开启新节，节内容为标记行之后到下一标记前的原始行
fn split_sections(output: &str) -> HashMap<String, String> {
    let mut sections: HashMap<String, String> = HashMap::new();
    let mut current: Option<String> = None;
    let mut buf = String::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(key) = trimmed
            .strip_prefix("@@")
            .and_then(|s| s.strip_suffix("@@"))
        {
            if let Some(k) = current.take() {
                sections.insert(k, std::mem::take(&mut buf));
            }
            current = Some(key.to_string());
        } else if current.is_some() {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if let Some(k) = current.take() {
        sections.insert(k, buf);
    }
    sections
}

// ============================================================================
// 各分节解析
// ============================================================================

/// IP：`hostname -I` 输出首个 token
fn parse_ip(section: &str) -> String {
    section
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string()
}

/// 运行时长：/proc/uptime 第一列（秒）
fn parse_uptime(section: &str) -> u64 {
    section
        .lines()
        .find(|l| !l.trim().is_empty())
        .and_then(|l| l.split_whitespace().next())
        .and_then(|v| v.parse::<f64>().ok())
        .map(|s| s.max(0.0) as u64)
        .unwrap_or(0)
}

/// 负载：/proc/loadavg 前三列（1/5/15 分钟）
fn parse_loadavg(section: &str) -> [f64; 3] {
    let first = section
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let nums: Vec<f64> = first
        .split_whitespace()
        .filter_map(|v| v.parse::<f64>().ok())
        .collect();
    [
        nums.first().copied().unwrap_or(0.0),
        nums.get(1).copied().unwrap_or(0.0),
        nums.get(2).copied().unwrap_or(0.0),
    ]
}

/// /proc/meminfo 单行值：`MemTotal:       16307216 kB` → 字节
fn meminfo_field(section: &str, key: &str) -> u64 {
    section
        .lines()
        .find(|l| l.starts_with(key))
        .and_then(|l| {
            l.split_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<f64>().ok())
        })
        .map(|kb| (kb.max(0.0) * 1024.0) as u64)
        .unwrap_or(0)
}

/// 内存/交换用量：MemTotal/MemAvailable 或 SwapTotal/SwapFree（kB → 字节）
fn parse_meminfo(section: &str, swap: bool) -> MemUsage {
    let (total, free) = if swap {
        (
            meminfo_field(section, "SwapTotal"),
            meminfo_field(section, "SwapFree"),
        )
    } else {
        (
            meminfo_field(section, "MemTotal"),
            meminfo_field(section, "MemAvailable"),
        )
    };
    let used = total.saturating_sub(free);
    MemUsage {
        used,
        total,
        percent: percent(used, total),
    }
}

/// /proc/stat `cpu ` 行 → (idle ticks, total ticks)
///
/// 字段顺序：user nice system idle iowait irq softirq steal（guest/guest_nice
/// 按内核语义已计入 user/nice，不重复累加）。
fn parse_cpu_line(line: &str) -> Option<(u64, u64)> {
    let fields: Vec<u64> = line
        .split_whitespace()
        .skip(1) // 去掉 "cpu"
        .filter_map(|v| v.parse::<u64>().ok())
        .collect();
    if fields.len() < 5 {
        return None;
    }
    let idle = fields[3] + fields[4]; // idle + iowait
    let total: u64 = fields.iter().sum();
    Some((idle, total))
}

/// CPU 用量：两次采样差值 → percent = (1 - idleΔ/totalΔ) × 100
///
/// used/total 以采样间隔内的 jiffies 差值填充（前端 CPU 行仅展示 percent）。
fn parse_cpu(stat1: &str, stat2: &str) -> MemUsage {
    let line1 = stat1.lines().find(|l| l.starts_with("cpu "));
    let line2 = stat2.lines().find(|l| l.starts_with("cpu "));
    let (Some(l1), Some(l2)) = (line1, line2) else {
        return MemUsage::default();
    };
    let (Some((idle1, total1)), Some((idle2, total2))) = (parse_cpu_line(l1), parse_cpu_line(l2))
    else {
        return MemUsage::default();
    };
    let total_delta = total2.saturating_sub(total1);
    let idle_delta = idle2.saturating_sub(idle1);
    if total_delta == 0 {
        return MemUsage::default();
    }
    let used_delta = total_delta - idle_delta;
    let pct = (1.0 - idle_delta as f64 / total_delta as f64) * 100.0;
    MemUsage {
        used: used_delta,
        total: total_delta,
        percent: round1(pct.clamp(0.0, 100.0)),
    }
}

/// /proc/net/dev 单行 → (iface, rx_bytes, tx_bytes)
///
/// 行格式：`  eth0: rx_bytes rx_pkts ...(8 项) tx_bytes tx_pkts ...(8 项)`
fn parse_net_line(line: &str) -> Option<(String, u64, u64)> {
    let mut parts = line.split_whitespace();
    let iface = parts.next()?.trim_end_matches(':').to_string();
    if iface.is_empty() {
        return None;
    }
    let nums: Vec<u64> = parts.filter_map(|v| v.parse::<u64>().ok()).collect();
    if nums.len() < 9 {
        return None;
    }
    Some((iface, nums[0], nums[8]))
}

/// 网络速率：两次采样差值 ÷ 1s 采样间隔，取流量最大的非 lo 网口
fn parse_net(net1: &str, net2: &str) -> NetInfo {
    let before: HashMap<String, (u64, u64)> = net1
        .lines()
        .filter_map(parse_net_line)
        .map(|(i, rx, tx)| (i, (rx, tx)))
        .collect();
    let mut best: Option<(String, u64, u64)> = None;
    for line in net2.lines() {
        let Some((iface, rx2, tx2)) = parse_net_line(line) else {
            continue;
        };
        if iface == "lo" {
            continue; // 回环不计入
        }
        let (rx1, tx1) = before.get(&iface).copied().unwrap_or((0, 0));
        let rx_delta = rx2.saturating_sub(rx1);
        let tx_delta = tx2.saturating_sub(tx1);
        let score = rx_delta.saturating_add(tx_delta);
        let better = match &best {
            None => true,
            Some((_, best_rx, best_tx)) => score > best_rx.saturating_add(*best_tx),
        };
        if better {
            best = Some((iface, rx_delta, tx_delta));
        }
    }
    match best {
        Some((iface, rx_bps, tx_bps)) => NetInfo {
            iface,
            rx_bps,
            tx_bps,
        },
        None => NetInfo {
            iface: String::new(),
            rx_bps: 0,
            tx_bps: 0,
        },
    }
}

/// 延迟：ping 输出 `time=0.038` → 毫秒（无输出时 None）
fn parse_ping(section: &str) -> Option<f64> {
    section
        .lines()
        .find_map(|l| l.trim().strip_prefix("time="))
        .and_then(|v| v.parse::<f64>().ok())
        .map(round1)
}

/// 磁盘：`df -PB1` 输出行 → Filesystem/Size/Avail/Use%/Mounted（最多 8 条）
///
/// 挂载点可能含空格，取第 6 列起的全部内容。
fn parse_df(section: &str) -> Vec<DiskInfo> {
    section
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 6 {
                return None;
            }
            let total: u64 = fields[1].parse().ok()?;
            let avail: u64 = fields[3].parse().ok()?;
            if total == 0 {
                return None;
            }
            let path = fields[5..].join(" ");
            Some(DiskInfo {
                path,
                avail,
                total,
                percent: percent(total.saturating_sub(avail), total),
            })
        })
        .take(8)
        .collect()
}

/// Top 进程：`ps -eo rss,pcpu,comm` 行 → rss KB→MB / cpu% / 命令（最多 5 条）
///
/// ps 默认输出表头（`RSS %CPU COMMAND`），表头首列非数值，天然被过滤。
fn parse_ps(section: &str) -> Vec<ProcInfo> {
    section
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 3 {
                return None;
            }
            let rss_kb: f64 = fields[0].parse().ok()?; // 表头行解析失败，跳过
            let cpu_percent: f64 = fields[1].parse().ok()?;
            Some(ProcInfo {
                mem_mb: round1(rss_kb.max(0.0) / 1024.0),
                cpu_percent: round1(cpu_percent.max(0.0)),
                command: fields[2..].join(" "),
            })
        })
        .take(5)
        .collect()
}

// ============================================================================
// 工具函数
// ============================================================================

/// 百分比（0-100，保留 1 位小数；total 为 0 时 0）
fn percent(used: u64, total: u64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    round1((used as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
}

/// 保留 1 位小数（前端直接展示，避免长尾浮点）
fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

// ============================================================================
// 单测（内置各节样本输出）
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一份完整采集输出样本（含 lo 多网口、表头、ping 正常）
    fn sample_output() -> String {
        [
            "@@IP@@",
            "10.0.0.8 172.17.0.1 ",
            "@@UPTIME@@",
            "691200.55 345600.11",
            "@@LOADAVG@@",
            "0.15 0.10 0.05 1/520 12345",
            "@@MEMINFO@@",
            "MemTotal:       16307216 kB",
            "MemFree:         2048000 kB",
            "MemAvailable:    8192000 kB",
            "Buffers:          512000 kB",
            "SwapTotal:       4194304 kB",
            "SwapFree:        1048576 kB",
            "@@STAT1@@",
            "cpu  1000 200 500 8000 100 50 30 20 0 0",
            "cpu0 500 100 250 4000 50 25 15 10 0 0",
            "@@NET1@@",
            "Inter-|   Receive                                                |  Transmit",
            " face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed",
            "    lo: 1000000    1000    0    0    0     0          0         0  1000000    1000    0    0    0     0       0          0",
            "  eth0: 5000000    5000    0    0    0     0          0         0  2000000    2000    0    0    0     0       0          0",
            "  eth1:        0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0",
            "@@STAT2@@",
            "cpu  1100 200 500 8200 100 50 30 20 0 0",
            "cpu0 550 100 250 4100 50 25 15 10 0 0",
            "@@NET2@@",
            "Inter-|   Receive                                                |  Transmit",
            " face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed",
            "    lo: 1050000    1050    0    0    0     0          0         0  1050000    1050    0    0    0     0       0          0",
            "  eth0: 7000000    7000    0    0    0     0          0         0  2400000    2400    0    0    0     0       0          0",
            "  eth1:        0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0",
            "@@PS@@",
            "   RSS %CPU COMMAND",
            "2097152 12.5 java",
            "1048576  8.2 nginx",
            " 524288  1.0 redis-server",
            " 262144  0.5 bash",
            " 131072  0.1 sshd",
            "@@DF@@",
            "/dev/sda1       524288000 104857600 419430400  20% /",
            "/dev/sdb1      2147483648 1610612736 536870912  75% /data",
            "tmpfs            268435456        0 268435456   0% /run",
            "@@PING@@",
            "time=1.236",
            "@@END@@",
            "",
        ]
        .join("\n")
    }

    #[test]
    fn build_command_contains_all_sections() {
        let cmd = build_stats_command();
        for key in [
            "@@IP@@", "@@UPTIME@@", "@@LOADAVG@@", "@@MEMINFO@@", "@@STAT1@@", "@@NET1@@",
            "@@STAT2@@", "@@NET2@@", "@@PS@@", "@@DF@@", "@@PING@@", "@@END@@",
        ] {
            assert!(cmd.contains(key), "命令缺少分节标记 {key}");
        }
        // 单次 exec：单行、无换行
        assert!(!cmd.contains('\n'));
    }

    #[test]
    fn parse_full_output() {
        let stats = parse_server_stats(&sample_output());

        assert_eq!(stats.ip, "10.0.0.8");
        assert_eq!(stats.uptime_secs, 691200);
        assert_eq!(stats.load, [0.15, 0.1, 0.05]);

        // CPU：totalΔ=100+0+0+200+0+0+0+0=300... 按字段算：
        // cpu1: 1000+200+500+8000+100+50+30+20=9900, idle=8000+100=8100
        // cpu2: 1100+200+500+8200+100+50+30+20=10200, idle=8200+100=8300
        // totalΔ=300, idleΔ=200 → (1-200/300)*100 = 33.3%
        assert_eq!(stats.cpu.total, 300);
        assert_eq!(stats.cpu.used, 100);
        assert_eq!(stats.cpu.percent, 33.3);

        // 内存：total=16307216KB, avail=8192000KB → used=8115216KB
        assert_eq!(stats.mem.total, 16307216 * 1024);
        assert_eq!(stats.mem.used, 8115216 * 1024);
        assert!((stats.mem.percent - 49.8).abs() < 0.05);

        // 交换：total=4194304KB, free=1048576KB → used=3145728KB = 75%
        assert_eq!(stats.swap.used, 3145728 * 1024);
        assert_eq!(stats.swap.percent, 75.0);

        // 网络：eth0 rxΔ=2MB/s、txΔ=400KB/s（lo 与 eth1 排除）
        assert_eq!(stats.net.iface, "eth0");
        assert_eq!(stats.net.rx_bps, 2_000_000);
        assert_eq!(stats.net.tx_bps, 400_000);

        // 延迟
        assert_eq!(stats.latency_ms, Some(1.2));

        // 磁盘：3 行（含 tmpfs），/data 用量 75%
        assert_eq!(stats.disks.len(), 3);
        assert_eq!(stats.disks[0].path, "/");
        assert_eq!(stats.disks[1].path, "/data");
        assert_eq!(stats.disks[1].percent, 75.0);

        // Top5 进程：表头被过滤，rss KB→MB
        assert_eq!(stats.procs.len(), 5);
        assert_eq!(stats.procs[0].command, "java");
        assert_eq!(stats.procs[0].mem_mb, 2048.0);
        assert_eq!(stats.procs[0].cpu_percent, 12.5);
        assert_eq!(stats.procs[2].command, "redis-server");
    }

    #[test]
    fn parse_missing_sections_are_tolerant() {
        // 仅 IP 与 END：其余全缺失 → 零值/None，不 panic
        let stats = parse_server_stats("@@IP@@\n192.168.1.10\n@@END@@\n");
        assert_eq!(stats.ip, "192.168.1.10");
        assert_eq!(stats.uptime_secs, 0);
        assert_eq!(stats.load, [0.0, 0.0, 0.0]);
        assert_eq!(stats.cpu.percent, 0.0);
        assert_eq!(stats.mem.total, 0);
        assert_eq!(stats.swap.percent, 0.0);
        assert!(stats.net.iface.is_empty());
        assert_eq!(stats.net.rx_bps, 0);
        assert_eq!(stats.latency_ms, None);
        assert!(stats.disks.is_empty());
        assert!(stats.procs.is_empty());
    }

    #[test]
    fn parse_ping_missing_gives_none() {
        // ping 不可用：PING 节为空
        let stats = parse_server_stats("@@PING@@\n\n@@END@@\n");
        assert_eq!(stats.latency_ms, None);
    }

    #[test]
    fn parse_mount_point_with_space() {
        let output = "@@DF@@\n/dev/sda1 1000 400 600 40% /mnt/my disk\n@@END@@";
        let stats = parse_server_stats(output);
        assert_eq!(stats.disks.len(), 1);
        assert_eq!(stats.disks[0].path, "/mnt/my disk");
        assert_eq!(stats.disks[0].percent, 40.0);
    }

    #[test]
    fn parse_process_command_with_space() {
        let output = "@@PS@@\n102400 2.5 python3 server.py\n@@END@@";
        let stats = parse_server_stats(output);
        assert_eq!(stats.procs.len(), 1);
        assert_eq!(stats.procs[0].command, "python3 server.py");
        assert_eq!(stats.procs[0].mem_mb, 100.0);
    }
}
