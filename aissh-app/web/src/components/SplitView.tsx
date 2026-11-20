import { useCallback, useEffect, useRef } from "react";
import type { ReactNode } from "react";
import type { PanelSizes, SashSide } from "../types";
import styles from "./SplitView.module.css";

type Props = {
  sizes: PanelSizes;
  minLeft: number;
  maxLeft: number;
  minRight: number;
  maxRight: number;
  onChange: (next: PanelSizes) => void;
  leftVisible: boolean;
  rightVisible: boolean;
  left: ReactNode;
  middle: ReactNode;
  right: ReactNode;
};

/**
 * 三栏可拖拽分割布局：[left][sash][middle][sash][right]
 * 左右两侧宽度受 sizes 控制，中间自适应剩余空间。
 * leftVisible/rightVisible 为 false 时，对应面板及其 sash 一起隐藏。
 */
export default function SplitView({
  sizes,
  minLeft,
  maxLeft,
  minRight,
  maxRight,
  onChange,
  leftVisible,
  rightVisible,
  left,
  middle,
  right,
}: Props) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const draggingRef = useRef<SashSide | null>(null);
  const startRef = useRef<{ x: number; left: number; right: number }>({
    x: 0,
    left: 0,
    right: 0,
  });

  const onMove = useCallback(
    (e: MouseEvent) => {
      const side = draggingRef.current;
      const container = containerRef.current;
      if (!side || !container) return;
      const dx = e.clientX - startRef.current.x;
      const totalWidth = container.clientWidth;

      if (side === "left") {
        const nextLeft = clamp(
          startRef.current.left + dx,
          minLeft,
          Math.min(maxLeft, totalWidth - (rightVisible ? minRight : 0) - 200)
        );
        onChange({ left: nextLeft, right: sizes.right });
      } else {
        const nextRight = clamp(
          startRef.current.right - dx,
          minRight,
          Math.min(maxRight, totalWidth - (leftVisible ? minLeft : 0) - 200)
        );
        onChange({ left: sizes.left, right: nextRight });
      }
    },
    [
      maxLeft,
      maxRight,
      minLeft,
      minRight,
      onChange,
      leftVisible,
      rightVisible,
      sizes.left,
      sizes.right,
    ]
  );

  const onUp = useCallback(() => {
    draggingRef.current = null;
    document.body.classList.remove(styles.dragging);
  }, []);

  useEffect(() => {
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [onMove, onUp]);

  function startDrag(side: SashSide, e: React.MouseEvent) {
    e.preventDefault();
    draggingRef.current = side;
    startRef.current = {
      x: e.clientX,
      left: sizes.left,
      right: sizes.right,
    };
    document.body.classList.add(styles.dragging);
  }

  return (
    <div ref={containerRef} className={styles.splitView}>
      {leftVisible ? (
        <>
          <div
            className={styles.pane}
            style={{ flexBasis: sizes.left, flexGrow: 0, flexShrink: 0 }}
          >
            {left}
          </div>
          <div
            className={styles.sash}
            onMouseDown={(e) => startDrag("left", e)}
            role="separator"
            aria-orientation="vertical"
          />
        </>
      ) : null}
      <div className={styles.paneMiddle}>{middle}</div>
      {rightVisible ? (
        <>
          <div
            className={styles.sash}
            onMouseDown={(e) => startDrag("right", e)}
            role="separator"
            aria-orientation="vertical"
          />
          <div
            className={styles.pane}
            style={{ flexBasis: sizes.right, flexGrow: 0, flexShrink: 0 }}
          >
            {right}
          </div>
        </>
      ) : null}
    </div>
  );
}

function clamp(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}
