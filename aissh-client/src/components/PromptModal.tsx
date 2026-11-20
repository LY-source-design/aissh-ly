import { useEffect, useRef, useState, type JSX } from "react";
import { CloseIcon } from "./Icons";
import styles from "./PromptModal.module.css";

// 输入模式：新建文件夹 / 重命名，带输入框
type InputPromptProps = {
  mode: "input";
  title: string;
  message?: string;
  label?: string;
  defaultValue?: string;
  placeholder?: string;
  confirmText?: string;
  onConfirm: (value: string) => void;
  onClose: () => void;
};

// 确认模式：删除等危险操作，无输入框
type ConfirmPromptProps = {
  mode: "confirm";
  title: string;
  message?: string;
  confirmText?: string;
  // true 时确认按钮使用危险色（--trae-error）
  danger?: boolean;
  onConfirm: () => void;
  onClose: () => void;
};

export type PromptModalProps = InputPromptProps | ConfirmPromptProps;

// 通用轻量弹窗：input（带输入框）与 confirm（纯确认）两种模式，
// 覆盖文件资源管理器的新建文件夹 / 重命名 / 删除场景。
export default function PromptModal(props: PromptModalProps): JSX.Element {
  const { mode, title, message, onClose } = props;

  // 输入框受控值（仅 input 模式使用）
  const [value, setValue] = useState(
    mode === "input" ? (props.defaultValue ?? "") : ""
  );
  const inputRef = useRef<HTMLInputElement>(null);

  // 打开后自动聚焦并全选，便于直接覆盖输入（重命名场景）
  useEffect(() => {
    if (mode === "input") {
      const el = inputRef.current;
      if (el) {
        el.focus();
        el.select();
      }
    }
  }, [mode]);

  const trimmed = value.trim();
  const confirmDisabled = mode === "input" && trimmed.length === 0;

  function submit() {
    if (confirmDisabled) return;
    if (mode === "input") props.onConfirm(trimmed);
    else props.onConfirm();
  }

  // Esc 关闭；Enter 提交（input 模式）
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      } else if (e.key === "Enter" && mode === "input") {
        e.preventDefault();
        submit();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  const confirmLabel =
    props.confirmText ?? (mode === "input" ? "确定" : "删除");
  const danger = mode === "confirm" && props.danger === true;

  return (
    <div className={styles.overlay} onClick={onClose}>
      <div
        className={styles.dialog}
        onClick={(e) => e.stopPropagation()}
      >
        <div className={styles.header}>
          <span>{title}</span>
          <button className={styles.iconBtn} onClick={onClose} title="关闭">
            <CloseIcon size={16} />
          </button>
        </div>

        <div className={styles.body}>
          {message ? <div className={styles.message}>{message}</div> : null}

          {mode === "input" ? (
            <div className={styles.field}>
              {props.label ? (
                <label htmlFor="prompt-input">{props.label}</label>
              ) : null}
              <input
                id="prompt-input"
                ref={inputRef}
                type="text"
                value={value}
                placeholder={props.placeholder}
                spellCheck={false}
                onChange={(e) => setValue(e.target.value)}
              />
            </div>
          ) : null}
        </div>

        <div className={styles.footer}>
          <button type="button" className={styles.ghost} onClick={onClose}>
            取消
          </button>
          <button
            type="button"
            className={`${styles.primary}${danger ? " " + styles.danger : ""}`}
            onClick={submit}
            disabled={confirmDisabled}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
