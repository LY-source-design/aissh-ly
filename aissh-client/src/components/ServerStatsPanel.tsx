import { useCallback, useEffect, useMemo, useState } from "react";
import type { JSX } from "react";
import { fetchSystemStats } from "../lib/api";
import type { ProcInfo, ServerStats } from "../types";
import styles from "./ServerStatsPanel.module.css";

/** 图表保留的最大采样点数（3s × 40 ≈ 2 分钟） */
const MAX_POINTS = 40;
/** 轮询间隔（毫秒） */
const POLL_INTERVAL_MS = 3000;

interface ServerStatsPanelProps {
  /** 采集目标连接 ID（无可用连接时为 null，面板显示空态） */
  connectionId: string | null;
  /** 采集目标连接名（头部 tooltip / IP 缺失时兜底展示） */
  connectionName: string | null;
}

/** 网络速率采样点（字节/秒） */
interface NetPoint {
  rx: number;
  tx: number;
}

/** 字节速率 → 可读文本（B/s / KB/s / MB/s） */
function formatRate(bps: number): string {
  if (bps < 1024) return `${bps} B/s`;
  if (bps < 1024 * 1024) return `${(bps / 1024).toFixed(1)} KB/s`;
  return `${(bps / 1024 / 1024).toFixed(1)} MB/s`;
}

/** 字节容量 → 可读文本（GB / MB / KB） */
function formatSize(bytes: number): string {
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(0)} MB`;
  return `${(bytes / 1024).toFixed(0)} KB`;
}

/** 运行秒数 → "X 天 X 小时"（不足 1 天按小时/分钟） */
function formatUptime(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d} 天 ${h} 小时`;
  if (h > 0) return `${h} 小时 ${m} 分`;
  return `${m} 分钟`;
}

/** 百分比限幅 [0, 100]（进度条 width） */
function clampPct(p: number): number {
  return Math.min(100, Math.max(0, p));
}

/** 用量档位：<60 正常 / 60-85 警告 / >85 危险 */
function levelOf(percent: number): "ok" | "warn" | "error" {
  if (percent > 85) return "error";
  if (percent >= 60) return "warn";
  return "ok";
}

// ===== 子组件 =====

interface UsageBarProps {
  label: string;
  percent: number;
  /** 右侧明细（如 "3.2 GB / 16 GB"；CPU 行可省略） */
  detail?: string;
}

/** 单行用量进度条（CPU / 内存 / 交换 / 磁盘共用） */
function UsageBar({ label, percent, detail }: UsageBarProps): JSX.Element {
  const level = levelOf(percent);
  return (
    <div className={styles.usageRow}>
      <div className={styles.usageHead}>
        <span className={styles.usageLabel}>{label}</span>
        {detail ? <span className={styles.usageDetail}>{detail}</span> : null}
        <span className={`${styles.usagePercent} ${styles[level]}`}>
          {percent.toFixed(1)}%
        </span>
      </div>
      <div className={styles.barTrack}>
        <div
          className={`${styles.barFill} ${styles[level]}`}
          style={{ width: `${clampPct(percent)}%` }}
        />
      </div>
    </div>
  );
}

/**
 * 网络速率柱状图（SVG，最近 40 个采样点）
 * viewBox 固定 480×72，preserveAspectRatio="none" 横向拉伸填充；
 * 采样点右对齐（最新在右），y 轴自适应最大值。
 */
function NetChart({ points }: { points: NetPoint[] }): JSX.Element {
  const W = 480;
  const H = 72;
  const PAD = 3;
  const max = Math.max(1024, ...points.flatMap((p) => [p.rx, p.tx]));
  const slot = W / MAX_POINTS;
  const offset = (MAX_POINTS - points.length) * slot;
  const barW = Math.max(1.5, slot * 0.34);
  return (
    <svg
      className={styles.chart}
      viewBox={`0 0 ${W} ${H}`}
      preserveAspectRatio="none"
      aria-label="网络速率趋势"
    >
      {points.map((p, i) => {
        const x = offset + i * slot;
        const rxH = (p.rx / max) * (H - PAD * 2);
        const txH = (p.tx / max) * (H - PAD * 2);
        return (
          <g key={i}>
            <rect
              x={x + slot * 0.09}
              y={H - PAD - rxH}
              width={barW}
              height={Math.max(rxH, 0.6)}
              className={styles.rxBar}
            />
            <rect
              x={x + slot * 0.55}
              y={H - PAD - txH}
              width={barW}
              height={Math.max(txH, 0.6)}
              className={styles.txBar}
            />
          </g>
        );
      })}
    </svg>
  );
}

/**
 * 延迟折线 sparkline（SVG，最近 40 个采样点）
 * 与 NetChart 同口径右对齐；折线用 non-scaling-stroke 防止拉伸变粗。
 */
function LatencyChart({ points }: { points: number[] }): JSX.Element {
  const W = 480;
  const H = 40;
  const PAD = 4;
  const max = Math.max(1, ...points) * 1.2;
  const step = W / (MAX_POINTS - 1);
  const offset = (MAX_POINTS - points.length) * step;
  const coords = points.map(
    (v, i) =>
      `${(offset + i * step).toFixed(1)},${(H - PAD - (v / max) * (H - PAD * 2)).toFixed(1)}`
  );
  if (coords.length < 2) return <svg className={styles.chart} viewBox={`0 0 ${W} ${H}`} />;
  const line = coords.join(" ");
  const lastX = offset + (points.length - 1) * step;
  return (
    <svg
      className={styles.chart}
      viewBox={`0 0 ${W} ${H}`}
      preserveAspectRatio="none"
      aria-label="延迟趋势"
    >
      <polygon
        className={styles.latencyArea}
        points={`${offset.toFixed(1)},${H} ${line} ${lastX.toFixed(1)},${H}`}
      />
      <polyline className={styles.latencyLine} points={line} fill="none" />
    </svg>
  );
}

// ===== 主面板 =====

/**
 * 服务器性能状态面板（图1设计）
 *
 * 每 3s 经 POST /api/v1/ssh/system_stats 采集一次（后端走 exec 通道，
 * 与终端会话隔离）；本地仅保留最近 40 个采样点用于图表，不无限增长。
 */
export function ServerStatsPanel({
  connectionId,
  connectionName,
}: ServerStatsPanelProps): JSX.Element {
  const [stats, setStats] = useState<ServerStats | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  // 进程表排序：默认按内存（与后端采集排序一致），可切换 CPU
  const [procSort, setProcSort] = useState<"mem" | "cpu">("mem");
  // 图表历史（定长环形缓冲，最多 MAX_POINTS 个点）
  const [netPoints, setNetPoints] = useState<NetPoint[]>([]);
  const [latencyPoints, setLatencyPoints] = useState<number[]>([]);

  // 轮询：connectionId 变化时重置并重启；卸载/切换时清理
  useEffect(() => {
    if (!connectionId) {
      setStats(null);
      setNetPoints([]);
      setLatencyPoints([]);
      setError(null);
      setLoading(false);
      return;
    }
    let cancelled = false;
    // in-flight 防重入：上一轮未返回时跳过本轮（采集约 1.5s，天然限流）
    let inFlight = false;
    setLoading(true);

    const tick = async () => {
      if (inFlight) return;
      inFlight = true;
      try {
        const data = await fetchSystemStats(connectionId);
        if (cancelled) return;
        setStats(data);
        setError(null);
        setNetPoints((prev) => {
          const next = [...prev, { rx: data.net.rxBps, tx: data.net.txBps }];
          return next.length > MAX_POINTS
            ? next.slice(next.length - MAX_POINTS)
            : next;
        });
        // latencyMs 为 null（ping 不可用）时不入图，保持折线连续
        if (data.latencyMs !== null) {
          setLatencyPoints((prev) => {
            const next = [...prev, data.latencyMs as number];
            return next.length > MAX_POINTS
              ? next.slice(next.length - MAX_POINTS)
              : next;
          });
        }
      } catch (e) {
        if (!cancelled) {
          setError(e instanceof Error ? e.message : String(e));
        }
      } finally {
        inFlight = false;
        if (!cancelled) setLoading(false);
      }
    }

    void tick();
    const timer = window.setInterval(tick, POLL_INTERVAL_MS);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [connectionId]);

  // 复制 IP 到剪贴板
  const handleCopy = useCallback(async () => {
    if (!stats?.ip) return;
    try {
      await navigator.clipboard.writeText(stats.ip);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      /* 剪贴板不可用（非安全上下文等）：静默失败 */
    }
  }, [stats?.ip]);

  // 进程表排序（本地排序，不重新请求）
  const sortedProcs = useMemo<ProcInfo[]>(() => {
    if (!stats) return [];
    const arr = [...stats.procs];
    arr.sort((a, b) =>
      procSort === "mem" ? b.memMb - a.memMb : b.cpuPercent - a.cpuPercent
    );
    return arr;
  }, [stats, procSort]);

  // 空态：无可用连接
  if (!connectionId) {
    return (
      <div className={styles.panel}>
        <div className={styles.empty}>暂无可用连接，请先连接服务器</div>
      </div>
    );
  }

  const dotClass = error
    ? styles.dotError
    : stats
      ? styles.dotLive
      : styles.dotIdle;
  const statusText = error ? "同步异常" : stats ? "同步中" : "等待数据";

  return (
    <div className={styles.panel}>
      {/* 头部：同步状态 + IP + 复制 */}
      <div className={styles.header}>
        <span className={`${styles.dot} ${dotClass}`} />
        <span className={styles.statusText}>{statusText}</span>
        <span
          className={styles.ip}
          title={`${stats?.ip ?? "获取中…"}${connectionName ? ` · ${connectionName}` : ""}`}
        >
          {stats?.ip ?? connectionName ?? "获取中…"}
        </span>
        <button
          type="button"
          className={styles.copyBtn}
          onClick={() => void handleCopy()}
          disabled={!stats?.ip}
        >
          {copied ? "已复制" : "复制"}
        </button>
      </div>

      {/* 错误条：采集失败不中断轮询，3s 后自动重试 */}
      {error ? <div className={styles.errorBar}>{error}</div> : null}

      {/* 首次加载 */}
      {loading && !stats ? <div className={styles.loading}>加载中…</div> : null}

      {stats ? (
        <div className={styles.body}>
          {/* 系统信息卡 */}
          <section className={styles.card}>
            <div className={styles.cardTitle}>系统信息</div>
            <div className={styles.metaRow}>
              <span>运行 {formatUptime(stats.uptimeSecs)}</span>
              <span className={styles.mono}>
                负载 {stats.load.map((v) => v.toFixed(2)).join(" / ")}
              </span>
            </div>
            <UsageBar label="CPU" percent={stats.cpu.percent} />
            <UsageBar
              label="内存"
              percent={stats.mem.percent}
              detail={`${formatSize(stats.mem.used)} / ${formatSize(stats.mem.total)}`}
            />
            <UsageBar
              label="交换"
              percent={stats.swap.percent}
              detail={
                stats.swap.total > 0
                  ? `${formatSize(stats.swap.used)} / ${formatSize(stats.swap.total)}`
                  : "未启用"
              }
            />
          </section>

          {/* 进程表（Top5，列头点击切换排序） */}
          <section className={styles.card}>
            <div className={styles.cardTitle}>进程 Top 5</div>
            <table className={styles.procTable}>
              <thead>
                <tr>
                  <th
                    className={`${styles.sortable} ${
                      procSort === "mem" ? styles.sorted : ""
                    }`}
                    onClick={() => setProcSort("mem")}
                    title="按内存占用排序"
                  >
                    内存
                  </th>
                  <th
                    className={`${styles.sortable} ${
                      procSort === "cpu" ? styles.sorted : ""
                    }`}
                    onClick={() => setProcSort("cpu")}
                    title="按 CPU 占用排序"
                  >
                    CPU
                  </th>
                  <th>命令</th>
                </tr>
              </thead>
              <tbody>
                {sortedProcs.map((p, i) => (
                  <tr key={`${p.command}-${i}`}>
                    <td className={styles.mono}>{p.memMb.toFixed(0)} MB</td>
                    <td className={styles.mono}>{p.cpuPercent.toFixed(1)}%</td>
                    <td className={styles.cmd} title={p.command}>
                      {p.command}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>

          {/* 网络卡：速率文本 + 网口标签 + 柱状图 */}
          <section className={styles.card}>
            <div className={styles.netHead}>
              <span className={`${styles.netRate} ${styles.mono}`}>
                <span className={styles.rx}>↓ {formatRate(stats.net.rxBps)}</span>
                <span className={styles.tx}>↑ {formatRate(stats.net.txBps)}</span>
              </span>
              {stats.net.iface ? (
                <span className={styles.ifaceTag} title="流量最大的非回环网口">
                  {stats.net.iface}
                </span>
              ) : null}
            </div>
            <NetChart points={netPoints} />
          </section>

          {/* 延迟卡：当前值 + sparkline */}
          <section className={styles.card}>
            <div className={styles.netHead}>
              <span className={`${styles.latencyValue} ${styles.mono}`}>
                {stats.latencyMs !== null ? `${stats.latencyMs.toFixed(1)} ms` : "— ms"}
              </span>
              <span className={styles.ifaceTag}>本机</span>
            </div>
            <LatencyChart points={latencyPoints} />
          </section>

          {/* 磁盘表 */}
          <section className={styles.card}>
            <div className={styles.cardTitle}>磁盘</div>
            {stats.disks.map((d) => (
              <div className={styles.diskRow} key={d.path}>
                <span className={styles.diskPath} title={d.path}>
                  {d.path}
                </span>
                <span className={styles.diskSize}>
                  {formatSize(d.avail)} / {formatSize(d.total)}
                </span>
                <div className={styles.diskBarTrack}>
                  <div
                    className={`${styles.diskBarFill} ${styles[levelOf(d.percent)]}`}
                    style={{ width: `${clampPct(d.percent)}%` }}
                  />
                </div>
              </div>
            ))}
          </section>
        </div>
      ) : null}
    </div>
  );
}
