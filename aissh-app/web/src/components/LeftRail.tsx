import type { JSX } from "react";
import { ActivityIcon, InfoIcon } from "./Icons";
import styles from "./LeftRail.module.css";

/** 左侧区域当前视图：连接信息列表 / 服务器性能状态 */
export type LeftView = "connections" | "stats";

interface LeftRailProps {
  view: LeftView;
  onChange: (view: LeftView) => void;
}

/**
 * 左侧窄图标导航栏（44px）：
 * - 「连接信息」→ SSH 连接列表面板（SshPanel）
 * - 「状态」→ 服务器性能状态面板（ServerStatsPanel）
 */
export function LeftRail({ view, onChange }: LeftRailProps): JSX.Element {
  return (
    <nav className={styles.rail} aria-label="左侧视图切换">
      <button
        type="button"
        className={`${styles.railBtn} ${
          view === "connections" ? styles.active : ""
        }`}
        title="连接信息"
        aria-label="连接信息"
        aria-pressed={view === "connections"}
        onClick={() => onChange("connections")}
      >
        <InfoIcon size={20} />
      </button>
      <button
        type="button"
        className={`${styles.railBtn} ${view === "stats" ? styles.active : ""}`}
        title="状态"
        aria-label="状态"
        aria-pressed={view === "stats"}
        onClick={() => onChange("stats")}
      >
        <ActivityIcon size={20} />
      </button>
    </nav>
  );
}
