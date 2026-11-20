import { ConnectIcon } from "./Icons";
import styles from "./StatusBar.module.css";

type Props = {
  connectedServer?: string;
  // 已连接的 SSH 数量（支持多连接场景）
  connectedCount?: number;
  agentName?: string;
  termCount?: number;
};

export default function StatusBar({
  connectedServer,
  connectedCount = 0,
  agentName,
  termCount = 0,
}: Props) {
  return (
    <div className={styles.statusBar}>
      <div className={styles.left}>
        <span className={styles.item}>
          {connectedCount > 0 ? (
            <>
              <ConnectIcon size={12} className={styles.dot} />
              {connectedCount > 1
                ? `已连接 ${connectedCount} 个`
                : `已连接: ${connectedServer ?? ""}`}
            </>
          ) : (
            "未连接"
          )}
        </span>
        {termCount > 0 ? (
          <span className={styles.item}>终端 × {termCount}</span>
        ) : null}
      </div>
      <div className={styles.right}>
        {agentName && <span className={styles.item}>{agentName}</span>}
        <span className={styles.item}>UTF-8</span>
        <span className={styles.item}>LF</span>
        <span className={styles.item}>TypeScript</span>
      </div>
    </div>
  );
}
