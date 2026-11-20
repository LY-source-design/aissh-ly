import type { JSX } from "react";
import type { TerminalSettings } from "../types";
import { DEFAULT_TERMINAL_SETTINGS } from "../lib/storage";
import { CloseIcon } from "./Icons";
import styles from "./TerminalSettingsModal.module.css";

type Props = {
  settings: TerminalSettings;
  onChange: (next: TerminalSettings) => void;
  onClose: () => void;
};

// 字体下拉项：label 为展示名，value 为 CSS font-family 字符串
const FONT_OPTIONS: Array<{ label: string; value: string }> = [
  {
    label: "JetBrains Mono",
    value: '"JetBrains Mono","Cascadia Code","Fira Code",Consolas,"Courier New",monospace',
  },
  { label: "Fira Code", value: '"Fira Code","JetBrains Mono",Consolas,monospace' },
  { label: "Cascadia Code", value: '"Cascadia Code","Fira Code",Consolas,monospace' },
  { label: "Consolas", value: 'Consolas,"Courier New",monospace' },
  { label: "Courier New", value: '"Courier New",monospace' },
  { label: "等宽回退", value: "monospace" },
];

// 字号选项
const FONT_SIZE_OPTIONS: number[] = [10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24];

// 颜色预设：覆盖需求中的白/黑/灰等
const COLOR_PRESETS: Array<{ label: string; value: string }> = [
  { label: "白色", value: "#ffffff" },
  { label: "黑色", value: "#000000" },
  { label: "浅灰", value: "#d4d4d4" },
  { label: "深灰", value: "#1e1e1e" },
  { label: "炭灰", value: "#252526" },
  { label: "墨蓝", value: "#0c2740" },
  { label: "琥珀", value: "#dcdcaa" },
  { label: "青绿", value: "#4ec9b0" },
];

export default function TerminalSettingsModal({
  settings,
  onChange,
  onClose,
}: Props): JSX.Element {
  function patch<K extends keyof TerminalSettings>(
    key: K,
    value: TerminalSettings[K]
  ) {
    onChange({ ...settings, [key]: value });
  }

  function resetToDefault() {
    onChange({ ...DEFAULT_TERMINAL_SETTINGS });
  }

  // 预览用的内联样式（直接应用设置，便于实时观察效果）
  const previewStyle: React.CSSProperties = {
    fontFamily: settings.fontFamily,
    fontSize: settings.fontSize,
    color: settings.foreground,
    background: settings.background,
  };

  return (
    <div className={styles.overlay} onClick={onClose}>
      <div
        className={styles.dialog}
        onClick={(e) => e.stopPropagation()}
      >
        <div className={styles.header}>
          <span>终端设置</span>
          <button
            className={styles.iconBtn}
            onClick={onClose}
            title="关闭"
          >
            <CloseIcon size={16} />
          </button>
        </div>

        <div className={styles.body}>
          <div className={styles.field}>
            <label htmlFor="t-fontFamily">字体</label>
            <select
              id="t-fontFamily"
              value={settings.fontFamily}
              onChange={(e) => patch("fontFamily", e.target.value)}
            >
              {FONT_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>

          <div className={styles.field}>
            <label htmlFor="t-fontSize">字体大小</label>
            <div className={styles.sizeRow}>
              <select
                id="t-fontSize"
                className={styles.sizeSelect}
                value={settings.fontSize}
                onChange={(e) =>
                  patch("fontSize", Number(e.target.value) || 14)
                }
              >
                {FONT_SIZE_OPTIONS.map((s) => (
                  <option key={s} value={s}>
                    {s}px
                  </option>
                ))}
              </select>
              <input
                type="range"
                min={10}
                max={32}
                step={1}
                value={settings.fontSize}
                onChange={(e) =>
                  patch("fontSize", Number(e.target.value))
                }
                className={styles.sizeRange}
                aria-label="字体大小（拖动调整）"
              />
              <span className={styles.sizeLabel}>{settings.fontSize}px</span>
            </div>
          </div>

          <ColorField
            label="字体颜色"
            value={settings.foreground}
            onChange={(v) => patch("foreground", v)}
          />
          <ColorField
            label="背景颜色"
            value={settings.background}
            onChange={(v) => patch("background", v)}
          />

          <div className={styles.field}>
            <label>预览</label>
            <div className={styles.preview} style={previewStyle}>
              <span className={styles.previewPrompt}>user@host:~$</span>{" "}
              <span>ls -la</span>
              <div className={styles.previewDim}>
                total 8  drwxr-xr-x  2 root root 4096  Aug 19 10:00 .
              </div>
            </div>
          </div>
        </div>

        <div className={styles.footer}>
          <button
            type="button"
            className={styles.ghost}
            onClick={resetToDefault}
            title="恢复默认设置"
          >
            恢复默认
          </button>
          <button type="button" className={styles.primary} onClick={onClose}>
            完成
          </button>
        </div>
      </div>
    </div>
  );
}

function ColorField({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (v: string) => void;
}): JSX.Element {
  return (
    <div className={styles.field}>
      <label>{label}</label>
      <div className={styles.colorRow}>
        <input
          type="color"
          className={styles.colorPicker}
          value={normalizeHex(value)}
          onChange={(e) => onChange(e.target.value)}
          aria-label={`${label}（自定义）`}
        />
        <input
          type="text"
          className={styles.colorHex}
          value={value}
          onChange={(e) => onChange(e.target.value.trim())}
          placeholder="#1e1e1e"
          spellCheck={false}
        />
        <span className={styles.colorSwatches}>
          {COLOR_PRESETS.map((p) => {
            const selected =
              p.value.toLowerCase() === value.toLowerCase();
            return (
              <button
                key={p.value}
                type="button"
                title={p.label}
                onClick={() => onChange(p.value)}
                className={`${styles.swatch}${
                  selected ? " " + styles.swatchActive : ""
                }`}
                style={{ background: p.value }}
                aria-label={p.label}
              />
            );
          })}
        </span>
      </div>
    </div>
  );
}

// 将任意颜色字符串归一化为 #rrggbb，便于 input[type=color] 显示
function normalizeHex(value: string): string {
  const v = value.trim();
  if (/^#([0-9a-fA-F]{6})$/.test(v)) return v.toLowerCase();
  if (/^#([0-9a-fA-F]{3})$/.test(v)) {
    const [, r, g, b] = v.match(/^#([0-9a-fA-F]{3})$/) ?? [];
    if (r && g && b) {
      return `#${r}${r}${g}${g}${b}${b}`.toLowerCase();
    }
  }
  // 不合法时回退为黑色，避免 input[type=color] 报错
  return "#000000";
}
