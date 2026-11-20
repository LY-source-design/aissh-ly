import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  CloseIcon,
  MaximizeIcon,
  MinimizeIcon,
  PanelLeftIcon,
  PanelRightIcon,
  RestoreIcon,
  SettingsIcon,
  UserAvatarIcon,
} from "./Icons";
import styles from "./TitleBar.module.css";

type Props = {
  /** 左侧 SSH 连接侧栏是否可见 */
  leftVisible: boolean;
  /** 右侧 AI 对话侧栏是否可见 */
  rightVisible: boolean;
  /** 切换左侧 SSH 连接侧栏显隐 */
  onToggleLeft: () => void;
  /** 切换右侧 AI 对话侧栏显隐 */
  onToggleRight: () => void;
};

/**
 * 自定义无边框窗口标题栏（通栏）。
 * 左侧展示应用名 aissh-client；中间为窗口拖拽区域；
 * 右侧依次放置：左侧隐藏按钮（连接侧栏）、右侧隐藏按钮（AI侧栏）、
 * 设置齿轮、用户头像、最小化、最大化/还原、关闭按钮。
 * 设置与用户头像仅渲染 UI，不实现具体功能。
 */
export default function TitleBar({
  leftVisible,
  rightVisible,
  onToggleLeft,
  onToggleRight,
}: Props) {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    const win = getCurrentWindow();
    let unlisten: (() => void) | undefined;
    let active = true;
    // 初始化读取最大化状态
    win.isMaximized()
      .then((v) => {
        if (active) setMaximized(v);
      })
      .catch(() => {});
    // 监听窗口尺寸变化，同步最大化状态
    win.onResized(async () => {
      try {
        const v = await win.isMaximized();
        setMaximized(v);
      } catch {
        /* 忽略读取错误 */
      }
    }).then((un) => {
      unlisten = un;
    });
    return () => {
      active = false;
      if (unlisten) unlisten();
    };
  }, []);

  async function handleMinimize() {
    try {
      await getCurrentWindow().minimize();
    } catch {
      /* 忽略 */
    }
  }

  async function handleToggleMaximize() {
    try {
      await getCurrentWindow().toggleMaximize();
    } catch {
      /* 忽略 */
    }
  }

  async function handleClose() {
    try {
      await getCurrentWindow().close();
    } catch {
      /* 忽略 */
    }
  }

  return (
    <div className={styles.titleBar}>
      <div className={styles.left} data-tauri-drag-region>
        <span className={styles.appName}>aissh-client</span>
      </div>
      {/* 中间拖拽占位：flex:1 撑开，使右侧按钮靠右 */}
      <div className={styles.drag} data-tauri-drag-region />
      <div className={styles.right}>
        <button
          className={`${styles.btn}${leftVisible ? " " + styles.active : ""}`}
          title={leftVisible ? "隐藏连接侧栏" : "显示连接侧栏"}
          onClick={onToggleLeft}
          aria-pressed={leftVisible}
          type="button"
        >
          <PanelLeftIcon size={16} />
        </button>
        <button
          className={`${styles.btn}${rightVisible ? " " + styles.active : ""}`}
          title={rightVisible ? "隐藏AI侧栏" : "显示AI侧栏"}
          onClick={onToggleRight}
          aria-pressed={rightVisible}
          type="button"
        >
          <PanelRightIcon size={16} />
        </button>
        <button
          className={styles.btn}
          title="设置"
          aria-label="设置"
          type="button"
        >
          <SettingsIcon size={16} />
        </button>
        <button
          className={styles.avatarBtn}
          title="用户"
          aria-label="用户"
          type="button"
        >
          <UserAvatarIcon size={14} />
        </button>
        <span className={styles.divider} aria-hidden="true" />
        <button
          className={styles.winBtn}
          title="最小化"
          onClick={handleMinimize}
          aria-label="最小化"
          type="button"
        >
          <MinimizeIcon size={16} />
        </button>
        <button
          className={styles.winBtn}
          title={maximized ? "向下还原" : "最大化"}
          onClick={handleToggleMaximize}
          aria-label={maximized ? "向下还原" : "最大化"}
          type="button"
        >
          {maximized ? <RestoreIcon size={16} /> : <MaximizeIcon size={16} />}
        </button>
        <button
          className={`${styles.winBtn} ${styles.closeBtn}`}
          title="关闭"
          onClick={handleClose}
          aria-label="关闭"
          type="button"
        >
          <CloseIcon size={16} />
        </button>
      </div>
    </div>
  );
}
