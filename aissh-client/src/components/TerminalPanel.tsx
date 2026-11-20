import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import type { TerminalSession, TerminalSettings } from "../types";
import {
  readTerminal,
  resizeTerminal,
  writeTerminal,
} from "../lib/api";
import {
  loadTerminalSettings,
  saveTerminalSettings,
} from "../lib/storage";
import TerminalSettingsModal from "./TerminalSettingsModal";
import {
  CloseIcon,
  ConnectIcon,
  DisconnectIcon,
  SettingsIcon,
} from "./Icons";
import styles from "./TerminalPanel.module.css";

// 终端输出读取轮询间隔（毫秒）
const READ_POLL_INTERVAL = 80;
// 终端大小调整防抖间隔（毫秒）
const RESIZE_DEBOUNCE = 200;

// 光标 / 选区 / ANSI 黑色等保持稳定，仅前景/背景随用户设置变化
function buildTheme(settings: TerminalSettings) {
  return {
    background: settings.background,
    foreground: settings.foreground,
    cursor: "#4a9eff",
    // cursorAccent 与背景同色，保证光标呈反相块效果
    cursorAccent: settings.background,
    selectionBackground: "#264f78",
    black: "#1e1e1e",
    brightBlack: "#5a5a5a",
  };
}

type Props = {
  sessions: TerminalSession[];
  activeId: string | null;
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
  onReconnect?: (id: string) => void;
};

export default function TerminalPanel({
  sessions,
  activeId,
  onSelect,
  onClose,
}: Props) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);

  // 终端外观设置：本地持久化，下次打开自动应用
  const [settings, setSettings] = useState<TerminalSettings>(() =>
    loadTerminalSettings()
  );
  // 通过 ref 让“挂载终端”副作用读取最新设置，避免 settings 变化触发重建
  const settingsRef = useRef(settings);
  useEffect(() => {
    settingsRef.current = settings;
  }, [settings]);

  const [showSettings, setShowSettings] = useState(false);

  // 切换会话时重新挂载终端实例
  useEffect(() => {
    const container = containerRef.current;
    if (termRef.current) {
      termRef.current.dispose();
      termRef.current = null;
      fitRef.current = null;
    }
    container && (container.innerHTML = "");
    if (!container) return;
    const active = sessions.find((s) => s.id === activeId);
    if (!active) return;

    const s = settingsRef.current;
    const term = new Terminal({
      fontFamily: s.fontFamily,
      fontSize: s.fontSize,
      lineHeight: 1.5,
      theme: buildTheme(s),
      cursorBlink: true,
      cursorStyle: "bar",
      convertEol: true,
      allowProposedApi: true,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(container);
    try {
      fit.fit();
    } catch {
      /* 容器尚未就绪时忽略 */
    }
    termRef.current = term;
    fitRef.current = fit;

    const sessionId = active.sessionId;
    if (!sessionId) {
      term.writeln(
        "\x1b[31m[aissh] 终端会话未建立（缺少 sessionId），无法与后端交互\x1b[0m"
      );
      term.focus();
      return () => {
        term.dispose();
        termRef.current = null;
        fitRef.current = null;
      };
    }

    // 写入首屏输出（MOTD / prompt 等）
    if (active.initialOutput) {
      term.write(active.initialOutput);
    }

    // 同步当前终端尺寸到后端
    void resizeTerminal({
      sessionId,
      cols: term.cols,
      rows: term.rows,
    }).catch(() => {
      /* 尺寸同步失败不阻塞交互 */
    });

    // 用户输入 → 写入后端终端（不本地回显，由后端 read 返回回显与输出）
    const dataDisposable = term.onData((data) => {
      void writeTerminal({ sessionId, input: data }).catch((e) => {
        term.write(
          `\r\n\x1b[31m[写入失败] ${e instanceof Error ? e.message : String(e)}\x1b[0m`
        );
      });
    });

    // 轮询读取后端终端输出
    let stopped = false;
    const poll = async () => {
      while (!stopped) {
        try {
          const resp = await readTerminal(sessionId);
          if (!stopped && resp.output) {
            term.write(resp.output);
          }
        } catch (e) {
          if (!stopped) {
            term.write(
              `\r\n\x1b[31m[连接断开] ${e instanceof Error ? e.message : String(e)}\x1b[0m`
            );
          }
          break;
        }
        await new Promise((r) => setTimeout(r, READ_POLL_INTERVAL));
      }
    };
    void poll();

    // 终端尺寸变化 → 同步到后端（防抖）
    let resizeTimer: ReturnType<typeof setTimeout> | null = null;
    const resizeDisposable = term.onResize(({ cols, rows }) => {
      if (resizeTimer) clearTimeout(resizeTimer);
      resizeTimer = setTimeout(() => {
        void resizeTerminal({ sessionId, cols, rows }).catch(() => {
          /* 调整大小失败忽略 */
        });
      }, RESIZE_DEBOUNCE);
    });

    // 容器尺寸变化时自动 fit（与终端生命周期绑定，避免 observer 漏挂载）
    const observer = new ResizeObserver(() => {
      try {
        fit.fit();
      } catch {
        /* 容器尚未准备好时忽略 */
      }
    });
    observer.observe(container);

    term.focus();

    return () => {
      stopped = true;
      dataDisposable.dispose();
      resizeDisposable.dispose();
      observer.disconnect();
      if (resizeTimer) clearTimeout(resizeTimer);
      // 后端会话的关闭由 App.tsx 统一管理（关闭标签/断开连接时），
      // 此处仅销毁前端 xterm 实例，避免切换标签时误关后端会话
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
  }, [activeId, sessions]);

  // 设置变化时实时应用到当前终端实例（无需重建）
  useEffect(() => {
    const term = termRef.current;
    const fit = fitRef.current;
    if (!term || !fit) return;
    try {
      term.options.fontFamily = settings.fontFamily;
      term.options.fontSize = settings.fontSize;
      term.options.theme = buildTheme(settings);
      // 字号/字体变化后重新计算列行并同步后端
      fit.fit();
    } catch {
      /* 部分选项在终端未就绪时更新会抛错，忽略 */
    }
  }, [settings]);

  function handleSettingsChange(next: TerminalSettings) {
    setSettings(next);
    saveTerminalSettings(next);
  }

  const active = sessions.find((s) => s.id === activeId);

  return (
    <div className={styles.terminalPanel}>
      <div className={styles.tabs}>
        <div className={styles.tabsInner}>
          {sessions.length === 0 ? (
            <span className={styles.tabEmpty}>未打开终端</span>
          ) : (
            sessions.map((s) => (
              <div
                key={s.id}
                className={`${styles.tab}${s.id === activeId ? " " + styles.active : ""}`}
                onClick={() => onSelect(s.id)}
              >
                <ConnectIcon size={12} />
                <span className={styles.tabName}>{s.serverName}</span>
                <button
                  className={styles.tabClose}
                  title="关闭"
                  onClick={(e) => {
                    e.stopPropagation();
                    onClose(s.id);
                  }}
                >
                  <CloseIcon size={12} />
                </button>
              </div>
            ))
          )}
        </div>
        <div className={styles.tabsActions}>
          <button
            className={styles.iconBtn}
            title="终端设置"
            onClick={() => setShowSettings(true)}
          >
            <SettingsIcon size={14} />
          </button>
        </div>
      </div>

      <div className={styles.body}>
        {active ? (
          <div ref={containerRef} className={styles.termHost} />
        ) : (
          <div className={styles.placeholder}>
            <DisconnectIcon size={48} className={styles.placeholderIcon} />
            <p className={styles.placeholderTitle}>未连接 SSH 服务器</p>
            <p className={styles.placeholderSub}>
              请在左侧选择并连接 SSH 服务器
            </p>
          </div>
        )}
      </div>

      {showSettings ? (
        <TerminalSettingsModal
          settings={settings}
          onChange={handleSettingsChange}
          onClose={() => setShowSettings(false)}
        />
      ) : null}
    </div>
  );
}
