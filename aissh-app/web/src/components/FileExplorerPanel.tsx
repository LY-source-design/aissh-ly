import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type JSX,
} from "react";
import { open, save } from "@tauri-apps/plugin-dialog";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview, type DragDropEvent } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { join, tempDir } from "@tauri-apps/api/path";
import type { FileEntry } from "../types";
import {
  changeDir,
  deleteFile,
  downloadFile,
  listFiles,
  mkdirRemote,
  renameFile,
  uploadDir,
  uploadFile,
} from "../lib/api";
import {
  ArrowLeftIcon,
  ArrowUpIcon,
  ChevronDownIcon,
  ChevronRightIcon,
  DownloadIcon,
  FileIcon,
  FolderIcon,
  FolderPlusIcon,
  RefreshIcon,
  UploadIcon,
} from "./Icons";
import PromptModal from "./PromptModal";
import styles from "./FileExplorerPanel.module.css";

type Props = {
  // 当前激活终端的连接（null 表示未连接，展示占位符）
  connectionId: string | null;
  // 连接名称（预留，供标题/提示使用）
  connectionName?: string;
  // 折叠态由 App 控制（折叠时 App 仅渲染展开横条，不会渲染本面板）
  collapsed: boolean;
  onToggleCollapse: () => void;
};

// 三种弹窗场景：新建文件夹 / 重命名 / 删除
type PromptState =
  | { kind: "mkdir" }
  | { kind: "rename"; entry: FileEntry }
  | { kind: "delete"; entry: FileEntry };

// 右键菜单定位与目标
type MenuState = { x: number; y: number; entry: FileEntry };

// 常见扩展名 → 类型列展示文案
const TYPE_BY_EXT: Record<string, string> = {
  md: "Markdown",
  txt: "文本",
  js: "JavaScript",
  ts: "TypeScript",
  tsx: "TypeScript",
  json: "JSON",
  html: "HTML",
  css: "CSS",
  py: "Python",
  sh: "Shell",
  log: "日志",
  zip: "压缩包",
  tar: "归档",
  gz: "压缩包",
  png: "图片",
  jpg: "图片",
  pdf: "PDF",
  exe: "可执行文件",
};

function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

// 同时兼容 / 与 \ 的 basename
function basenameOf(p: string): string {
  const parts = p.split(/[\\/]/).filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : p;
}

// 父目录；根目录的父目录仍为根
function parentOf(p: string): string {
  if (p === "/") return "/";
  const next = p.replace(/\/[^/]+\/?$/, "");
  return next || "/";
}

// candidate 是否等于 parent 或位于 parent 子树内
function isInside(parent: string, candidate: string): boolean {
  return candidate === parent || candidate.startsWith(`${parent}/`);
}

// 目录 → 「文件夹」；文件 → 1024 进制大小
function formatSize(entry: FileEntry): string {
  if (entry.isDir) return "文件夹";
  const size = entry.size;
  if (size < 1024) return `${size} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = size / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${v.toFixed(1)} ${units[i]}`;
}

// Unix 秒 → 本地时间 YYYY/MM/DD HH:mm
function formatTime(sec: number | null): string {
  if (sec == null) return "-";
  const d = new Date(sec * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}/${pad(d.getMonth() + 1)}/${pad(d.getDate())} ${pad(
    d.getHours()
  )}:${pad(d.getMinutes())}`;
}

// 原始 mode → 三位八进制权限位（如 755）
function formatMode(mode: number | null): string {
  if (mode == null) return "-";
  return (mode & 0o777).toString(8).padStart(3, "0");
}

function fileTypeLabel(entry: FileEntry): string {
  if (entry.isDir) return "文件夹";
  const dot = entry.name.lastIndexOf(".");
  if (dot <= 0 || dot === entry.name.length - 1) return "文件";
  const ext = entry.name.slice(dot + 1).toLowerCase();
  return TYPE_BY_EXT[ext] ?? "文件";
}

// 目录优先 + 名称排序
function sortEntries(list: FileEntry[]): FileEntry[] {
  return [...list].sort((a, b) =>
    a.isDir !== b.isDir ? (a.isDir ? -1 : 1) : a.name.localeCompare(b.name)
  );
}

// 远程文件资源管理器：左目录树 + 右文件表格 + 顶部路径/操作栏
export default function FileExplorerPanel({
  connectionId,
  onToggleCollapse,
}: Props): JSX.Element {
  const [currentPath, setCurrentPath] = useState<string | null>(null);
  const [entries, setEntries] = useState<FileEntry[]>([]);
  // 左树缓存：key = 目录绝对路径
  const [childrenByPath, setChildrenByPath] = useState<
    Record<string, FileEntry[]>
  >({});
  const [expandedPaths, setExpandedPaths] = useState<Set<string>>(new Set());
  const [loadingPaths, setLoadingPaths] = useState<Set<string>>(new Set());
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  // 地址栏前进后退历史：paths[index] 即当前目录
  const [nav, setNav] = useState<{ paths: string[]; index: number }>({
    paths: [],
    index: -1,
  });
  const [busy, setBusy] = useState(false);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [prompt, setPrompt] = useState<PromptState | null>(null);
  // 剪贴板：copy = 复制（下载到本机临时目录再上传），cut = 剪切（远程 rename 移动）
  const [clipboard, setClipboard] = useState<{
    mode: "copy" | "cut";
    entry: FileEntry;
  } | null>(null);
  // 拖拽状态：
  // draggingPath = 面板内远程条目拖拽源（null 表示未拖拽或拖拽源来自主机）；
  // dropTargetPath = 当前悬停的放置目录（远程路径，用于行高亮）；
  // osDragging = 主机文件正拖入本面板（展示放置提示）
  const [draggingPath, setDraggingPath] = useState<string | null>(null);
  const [dropTargetPath, setDropTargetPath] = useState<string | null>(null);
  const [osDragging, setOsDragging] = useState(false);

  // 面板根节点引用：命中测试时判断坐标是否落在本面板内
  const rootRef = useRef<HTMLDivElement | null>(null);
  // 供 Tauri 拖入回调读取最新当前目录 / 刷新函数（避免重复注册监听）
  const currentPathRef = useRef<string | null>(null);
  const refreshRef = useRef<() => void>(() => {});

  // 地址栏输入框（受控），跟随 currentPath 同步
  const [addrInput, setAddrInput] = useState("");
  useEffect(() => {
    if (currentPath) setAddrInput(currentPath);
  }, [currentPath]);

  // ===== 数据加载 =====

  // 进入目录：list 会刷新服务端 cwd，无需额外 change_dir
  const loadDir = useCallback(
    async (path: string, opts?: { pushHistory?: boolean }) => {
      if (!connectionId) return;
      setLoading(true);
      setError(null);
      try {
        const resp = await listFiles(connectionId, path);
        setCurrentPath(resp.path);
        setEntries(resp.entries);
        setSelectedPath(null);
        setChildrenByPath((prev) => ({ ...prev, [resp.path]: resp.entries }));
        if (opts?.pushHistory !== false) {
          setNav((prev) => ({
            paths: [...prev.paths.slice(0, prev.index + 1), resp.path],
            index: prev.index + 1,
          }));
        }
      } catch (e) {
        setError(errText(e));
      } finally {
        setLoading(false);
      }
    },
    [connectionId]
  );

  // 懒加载某个目录的 children 到树缓存
  const ensureChildren = useCallback(
    async (path: string) => {
      if (!connectionId) return;
      setLoadingPaths((prev) => new Set(prev).add(path));
      try {
        const resp = await listFiles(connectionId, path);
        setChildrenByPath((prev) => ({ ...prev, [path]: resp.entries }));
      } catch (e) {
        setError(errText(e));
      } finally {
        setLoadingPaths((prev) => {
          const next = new Set(prev);
          next.delete(path);
          return next;
        });
      }
    },
    [connectionId]
  );

  // 自根到当前目录逐级加载祖先链，保证当前目录在树中可见
  const ensureAncestors = useCallback(
    async (path: string) => {
      if (!connectionId) return;
      const segments = path === "/" ? [] : path.split("/").slice(1);
      const ancestors: string[] = ["/"];
      let acc = "";
      for (const seg of segments) {
        acc += `/${seg}`;
        ancestors.push(acc);
      }
      const expanded = new Set<string>(["/"]);
      for (let i = 0; i < ancestors.length - 1; i += 1) {
        const anc = ancestors[i];
        expanded.add(anc);
        try {
          const resp = await listFiles(connectionId, anc);
          setChildrenByPath((prev) => ({ ...prev, [anc]: resp.entries }));
        } catch {
          /* 单个祖先加载失败不阻塞主流程 */
        }
      }
      setExpandedPaths((prev) => new Set([...prev, ...expanded]));
    },
    [connectionId]
  );

  // 初始化 / 切换连接：重置全部状态并加载主目录
  useEffect(() => {
    if (!connectionId) {
      setCurrentPath(null);
      setEntries([]);
      setChildrenByPath({});
      setExpandedPaths(new Set());
      setSelectedPath(null);
      setNav({ paths: [], index: -1 });
      setError(null);
      setDraggingPath(null);
      setDropTargetPath(null);
      setOsDragging(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    setSelectedPath(null);
    (async () => {
      try {
        const resp = await listFiles(connectionId, undefined);
        if (cancelled) return;
        setCurrentPath(resp.path);
        setEntries(resp.entries);
        setChildrenByPath({ [resp.path]: resp.entries });
        setNav({ paths: [resp.path], index: 0 });
        setExpandedPaths(new Set());
        await ensureAncestors(resp.path);
      } catch (e) {
        if (!cancelled) setError(errText(e));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [connectionId, ensureAncestors]);

  // 刷新：重载当前目录与整条祖先链（树同步）
  const refresh = useCallback(() => {
    if (!currentPath) return;
    setChildrenByPath({});
    setExpandedPaths(new Set());
    void loadDir(currentPath, { pushHistory: false });
    void ensureAncestors(currentPath);
  }, [currentPath, loadDir, ensureAncestors]);

  // 拖入回调经 ref 读取最新当前目录 / 刷新函数，避免监听器重复注册
  useEffect(() => {
    currentPathRef.current = currentPath;
    refreshRef.current = refresh;
  }, [currentPath, refresh]);

  // ===== 导航 =====

  function goBack() {
    const target = nav.paths[nav.index - 1];
    if (target == null) return;
    setNav((prev) => ({ ...prev, index: prev.index - 1 }));
    void loadDir(target, { pushHistory: false });
  }

  function goUp() {
    if (!currentPath) return;
    const parent = parentOf(currentPath);
    if (parent !== currentPath) void loadDir(parent);
  }

  // 地址栏跳转：先用 change_dir 规范化路径，再加载
  async function goTo(raw: string) {
    if (!connectionId) return;
    const target = raw.trim();
    if (!target) return;
    setLoading(true);
    try {
      const resp = await changeDir(connectionId, target);
      await loadDir(resp.path);
    } catch (e) {
      setError(errText(e));
      setLoading(false);
      setAddrInput(currentPath ?? "");
    }
  }

  // ===== 树交互 =====

  function toggleTwisty(path: string) {
    const willExpand = !expandedPaths.has(path);
    setExpandedPaths((prev) => {
      const next = new Set(prev);
      if (willExpand) next.add(path);
      else next.delete(path);
      return next;
    });
    if (willExpand && !childrenByPath[path]) void ensureChildren(path);
  }

  async function enterTreeDir(path: string) {
    setExpandedPaths((prev) => new Set(prev).add(path));
    await ensureChildren(path);
    void loadDir(path);
  }

  // ===== 文件操作 =====

  async function handleUploadFile() {
    if (!connectionId || !currentPath) return;
    const picked = await open({ multiple: false });
    if (typeof picked !== "string") return;
    setBusy(true);
    setError(null);
    try {
      await uploadFile(
        connectionId,
        picked,
        `${currentPath}/${basenameOf(picked)}`
      );
      refresh();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  async function handleUploadDir() {
    if (!connectionId || !currentPath) return;
    const picked = await open({ directory: true });
    if (typeof picked !== "string") return;
    setBusy(true);
    setError(null);
    try {
      await uploadDir(
        connectionId,
        picked,
        `${currentPath}/${basenameOf(picked)}`
      );
      refresh();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  async function handleDownload(entry: FileEntry) {
    if (!connectionId || entry.isDir) return;
    const target = await save({ defaultPath: entry.name });
    if (typeof target !== "string") return;
    setBusy(true);
    setError(null);
    try {
      await downloadFile(connectionId, entry.path, target);
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  async function confirmDelete(entry: FileEntry) {
    if (!connectionId) return;
    setBusy(true);
    setError(null);
    try {
      await deleteFile(connectionId, entry.path, entry.isDir);
      refresh();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  async function confirmRename(entry: FileEntry, newName: string) {
    if (!connectionId) return;
    const trimmed = newName.trim();
    if (!trimmed || trimmed === entry.name) return;
    const newPath =
      entry.path.slice(0, entry.path.length - entry.name.length) + trimmed;
    setBusy(true);
    setError(null);
    try {
      await renameFile(connectionId, entry.path, newPath);
      refresh();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  async function confirmMkdir(name: string) {
    if (!connectionId || !currentPath) return;
    const trimmed = name.trim();
    if (!trimmed) return;
    setBusy(true);
    setError(null);
    try {
      await mkdirRemote(connectionId, `${currentPath}/${trimmed}`);
      refresh();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  // ===== 复制 / 剪切 / 粘贴 =====
  // 后端无复制接口：文件复制 = 下载到本机临时目录再上传；
  // 目录复制 = 递归遍历（list）逐层 mkdir + 逐文件下载/上传。
  // 剪切直接走远端 rename（支持跨目录移动），不产生本地中转。

  // 拼远程路径（POSIX，根目录特殊处理）
  function joinRemote(dir: string, name: string): string {
    return dir === "/" ? `/${name}` : `${dir}/${name}`;
  }

  async function copyFileTo(entry: FileEntry, targetPath: string) {
    if (!connectionId) return;
    // 临时目录固定为 <temp>/aissh-copy，同名文件覆盖，避免临时文件无限累积
    const localPath = await join(
      await join(await tempDir(), "aissh-copy"),
      entry.name
    );
    await downloadFile(connectionId, entry.path, localPath);
    await uploadFile(connectionId, localPath, targetPath);
  }

  async function copyDirTo(entry: FileEntry, targetPath: string) {
    if (!connectionId) return;
    await mkdirRemote(connectionId, targetPath);
    const resp = await listFiles(connectionId, entry.path);
    for (const child of resp.entries) {
      if (child.name === "." || child.name === "..") continue;
      const childTarget = joinRemote(targetPath, child.name);
      if (child.isDir) await copyDirTo(child, childTarget);
      else await copyFileTo(child, childTarget);
    }
  }

  // 粘贴到指定目录（右键目录时为目标目录，否则当前目录）
  async function handlePaste(targetDir?: string) {
    if (!connectionId || !clipboard) return;
    const dir = targetDir ?? currentPath;
    if (!dir) return;
    const { mode, entry } = clipboard;
    const targetPath = joinRemote(dir, entry.name);
    if (isInside(entry.path, dir) || targetPath === entry.path) {
      setError("不能粘贴到自身或自身的子目录");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (mode === "cut") await renameFile(connectionId, entry.path, targetPath);
      else if (entry.isDir) await copyDirTo(entry, targetPath);
      else await copyFileTo(entry, targetPath);
      if (mode === "cut") setClipboard(null);
      refresh();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  // ===== 拖拽 =====

  // 远程移动：改名即移动（跨目录亦可）。目标 = 自身/子树时调用方已拦截。
  async function moveEntry(sourcePath: string, targetDir: string) {
    if (!connectionId) return;
    const newPath = joinRemote(targetDir, basenameOf(sourcePath));
    if (newPath === sourcePath) return; // 原地放下，无需操作
    setBusy(true);
    setError(null);
    try {
      await renameFile(connectionId, sourcePath, newPath);
      refresh();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  // 面板内拖拽放置的统一入口：非法目标给出提示，否则执行移动
  function dropEntryAt(sourcePath: string, targetDir: string) {
    if (isInside(sourcePath, targetDir)) {
      setError("不能移动到自身或其子目录");
      return;
    }
    void moveEntry(sourcePath, targetDir);
  }

  // 坐标（CSS 像素）命中的放置目录：目录行/目录树节点 → 该目录；
  // 面板内其他区域 → 当前目录；面板外 → null（不接收拖入）
  function hitDirAt(x: number, y: number): string | null {
    const el = document.elementFromPoint(x, y);
    if (!el || !rootRef.current?.contains(el)) return null;
    const row = el.closest<HTMLElement>("[data-entry-path]");
    if (row?.dataset.entryDir === "1") return row.dataset.entryPath ?? null;
    return currentPathRef.current;
  }

  // 主机 → 远程：逐项上传拖入的本地路径（目录走 upload_dir，文件走 upload）
  async function handleOsDrop(paths: string[], targetDir: string) {
    if (!connectionId) return;
    setBusy(true);
    setError(null);
    try {
      const stats = await invoke<{ path: string; isDir: boolean }[]>(
        "stat_local_paths",
        { paths }
      );
      for (const stat of stats) {
        const remote = joinRemote(targetDir, basenameOf(stat.path));
        if (stat.isDir) await uploadDir(connectionId, stat.path, remote);
        else await uploadFile(connectionId, stat.path, remote);
      }
      refreshRef.current();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  // 监听 Tauri 拖入事件（Windows 上页面收不到 OS 文件的 DOM 拖拽事件，必须走此通道）
  useEffect(() => {
    if (!connectionId) return;
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    (async () => {
      try {
        // position 为物理像素，需除以缩放因子转换为 CSS 像素
        const scale = await getCurrentWindow().scaleFactor();
        unlisten = await getCurrentWebview().onDragDropEvent((event) => {
          if (cancelled) return;
          const payload: DragDropEvent = event.payload;
          if (payload.type === "leave") {
            setOsDragging(false);
            setDropTargetPath(null);
            return;
          }
          const dir = hitDirAt(
            payload.position.x / scale,
            payload.position.y / scale
          );
          setOsDragging(dir !== null);
          setDropTargetPath(dir);
          if (payload.type === "drop") {
            setOsDragging(false);
            setDropTargetPath(null);
            if (dir && payload.paths.length > 0) {
              void handleOsDrop(payload.paths, dir);
            }
          }
        });
        if (cancelled) unlisten();
      } catch {
        /* 非 Tauri 环境（浏览器预览）无拖入通道，忽略 */
      }
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connectionId]);

  // ===== 右键菜单 =====

  function openRowMenu(e: React.MouseEvent, entry: FileEntry) {
    e.preventDefault();
    openMenuAt(e, entry);
  }

  // 左侧目录树节点右键：目录树只展示目录，按目录条目合成菜单数据
  function openTreeMenu(e: React.MouseEvent, path: string) {
    e.preventDefault();
    openMenuAt(e, {
      name: basenameOf(path),
      path,
      isDir: true,
      size: 0,
      modifiedAt: null,
      permissions: null,
    });
  }

  function openMenuAt(e: React.MouseEvent, entry: FileEntry) {
    setSelectedPath(entry.path);
    // 简单防溢出：菜单宽约 170 / 高约 210
    setMenu({
      x: Math.min(e.clientX, window.innerWidth - 170),
      y: Math.min(e.clientY, window.innerHeight - 210),
      entry,
    });
  }

  // 菜单打开期间：空白点击 / 右键 / Esc / 滚动 均关闭
  useEffect(() => {
    if (!menu) return;
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") setMenu(null);
    }
    // 行/树节点右键已 preventDefault（打开或移动菜单），此时若再关闭，
    // 同一轮事件里 setMenu(null) 会覆盖行内的 setMenu(new)，表现为“再右键菜单消失”
    function onContextMenu(e: MouseEvent) {
      if (!e.defaultPrevented) setMenu(null);
    }
    window.addEventListener("click", closeMenu);
    window.addEventListener("contextmenu", onContextMenu);
    window.addEventListener("keydown", onKey);
    window.addEventListener("scroll", closeMenu, true);
    return () => {
      window.removeEventListener("click", closeMenu);
      window.removeEventListener("contextmenu", onContextMenu);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", closeMenu, true);
    };
  }, [menu]);

  function closeMenu() {
    setMenu(null);
  }

  // ===== 渲染数据 =====

  const visible = useMemo(
    () =>
      sortEntries(
        entries
          .filter((e) => e.name !== "." && e.name !== "..")
          .filter((e) =>
            e.name.toLowerCase().includes(filter.trim().toLowerCase())
          )
      ),
    [entries, filter]
  );

  const selectedEntry = entries.find((e) => e.path === selectedPath) ?? null;

  // 未连接：占位符
  if (!connectionId) {
    return (
      <div className={styles.root}>
        <div className={styles.placeholder}>
          <FolderIcon size={28} />
          <span>未连接 SSH 服务器</span>
          <span className={styles.placeholderHint}>
            请在左侧选择并连接 SSH 服务器
          </span>
        </div>
      </div>
    );
  }

  return (
    <div className={styles.root} ref={rootRef}>
      {/* 导航栏：折叠 / 后退 / 上级 / 地址栏 / 刷新 */}
      <div className={styles.navRow}>
        <button
          className={styles.iconBtn}
          onClick={onToggleCollapse}
          title="折叠资源管理器"
        >
          <ChevronDownIcon size={14} />
        </button>
        <button
          className={styles.iconBtn}
          onClick={goBack}
          disabled={nav.index <= 0}
          title="后退"
        >
          <ArrowLeftIcon size={14} />
        </button>
        <button
          className={styles.iconBtn}
          onClick={goUp}
          disabled={!currentPath || currentPath === "/"}
          title="上级目录"
        >
          <ArrowUpIcon size={14} />
        </button>
        <div className={styles.addrWrap}>
          <input
            className={styles.addrInput}
            value={addrInput}
            disabled={loading}
            spellCheck={false}
            placeholder="输入远程路径后回车跳转"
            onChange={(e) => setAddrInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void goTo(addrInput);
            }}
          />
        </div>
        <button
          className={styles.iconBtn}
          onClick={refresh}
          disabled={!currentPath}
          title="刷新"
        >
          <RefreshIcon size={14} />
        </button>
      </div>

      {/* 操作栏：搜索 + 上传 / 下载 / 新建目录 */}
      <div className={styles.actionRow}>
        <div className={styles.searchWrap}>
          <input
            className={styles.searchInput}
            value={filter}
            placeholder="搜索文件名…"
            spellCheck={false}
            onChange={(e) => setFilter(e.target.value)}
          />
        </div>
        <button
          className={styles.toolBtn}
          onClick={() => void handleUploadFile()}
          disabled={busy || !currentPath}
          title="上传本机文件到当前目录"
        >
          <UploadIcon size={14} />
          <span>上传文件</span>
        </button>
        <button
          className={styles.toolBtn}
          onClick={() => void handleUploadDir()}
          disabled={busy || !currentPath}
          title="上传本机目录到当前目录（递归）"
        >
          <FolderIcon size={14} />
          <span>上传目录</span>
        </button>
        <button
          className={styles.toolBtn}
          onClick={() => {
            if (selectedEntry) void handleDownload(selectedEntry);
          }}
          disabled={busy || !selectedEntry || selectedEntry.isDir}
          title="下载选中文件到本机"
        >
          <DownloadIcon size={14} />
          <span>下载</span>
        </button>
        <button
          className={styles.toolBtn}
          onClick={() => setPrompt({ kind: "mkdir" })}
          disabled={busy || !currentPath}
          title="在当前目录新建文件夹"
        >
          <FolderPlusIcon size={14} />
          <span>新建文件夹</span>
        </button>
      </div>

      {/* 错误横幅：直接展示后端 info */}
      {error ? (
        <div className={styles.errorBar}>
          <span className={styles.errorText}>{error}</span>
          <button
            className={styles.errorClose}
            onClick={() => setError(null)}
            title="关闭提示"
          >
            ×
          </button>
        </div>
      ) : null}

      {/* 主体：左目录树 + 右文件表格 */}
      <div className={styles.body}>
        <div className={styles.tree} onScroll={closeMenu}>
          <TreeNode
            path="/"
            label="/"
            depth={0}
            expanded={expandedPaths.has("/")}
            loading={loadingPaths.has("/")}
            isCurrent={currentPath === "/"}
            busy={busy}
            children={childrenByPath["/"] ?? []}
            childrenByPath={childrenByPath}
            expandedPaths={expandedPaths}
            loadingPaths={loadingPaths}
            currentPath={currentPath}
            draggingPath={draggingPath}
            dropTargetPath={dropTargetPath}
            onDropTargetChange={setDropTargetPath}
            onDropEntry={dropEntryAt}
            onDragStartEntry={setDraggingPath}
            onDragEndEntry={() => {
              setDraggingPath(null);
              setDropTargetPath(null);
            }}
            onTwisty={toggleTwisty}
            onEnter={(p) => void enterTreeDir(p)}
            onMenu={openTreeMenu}
          />
        </div>

        {/* 表格空白处/文件行上松开：移动到当前目录（目录行的 drop 会 stopPropagation 优先处理） */}
        <div
          className={styles.tableWrap}
          onScroll={closeMenu}
          onDragOver={(e) => {
            if (!draggingPath) return;
            e.preventDefault();
            e.dataTransfer.dropEffect = "move";
            setDropTargetPath(null);
          }}
          onDrop={(e) => {
            const source = draggingPath;
            setDraggingPath(null);
            setDropTargetPath(null);
            if (!source || !currentPath) return;
            e.preventDefault();
            dropEntryAt(source, currentPath);
          }}
        >
          <table className={styles.fileTable}>
            <thead>
              <tr>
                <th className={styles.th}>名称</th>
                <th className={styles.th}>大小</th>
                <th className={styles.th}>类型</th>
                <th className={styles.th}>修改时间</th>
                <th className={styles.th}>权限</th>
              </tr>
            </thead>
            <tbody>
              {visible.map((entry) => (
                <tr
                  key={entry.path}
                  data-entry-path={entry.path}
                  data-entry-dir={entry.isDir ? "1" : "0"}
                  className={
                    [
                      styles.tr,
                      entry.path === selectedPath ? styles.trSelected : "",
                      dropTargetPath === entry.path ? styles.trDropTarget : "",
                    ]
                      .filter(Boolean)
                      .join(" ")
                  }
                  draggable={!busy}
                  onDragStart={(e) => {
                    setDraggingPath(entry.path);
                    e.dataTransfer.effectAllowed = "move";
                    // 备一份纯文本，满足部分平台对 dataTransfer 的强制要求
                    e.dataTransfer.setData("text/plain", entry.path);
                  }}
                  onDragEnd={() => {
                    setDraggingPath(null);
                    setDropTargetPath(null);
                  }}
                  onDragOver={(e) => {
                    // 仅目录行可作放置目标，且禁止拖入自身/子树
                    if (!draggingPath || !entry.isDir) return;
                    if (isInside(draggingPath, entry.path)) return;
                    e.preventDefault();
                    e.stopPropagation();
                    e.dataTransfer.dropEffect = "move";
                    setDropTargetPath(entry.path);
                  }}
                  onDragLeave={(e) => {
                    // 移入行内子元素不消除高亮
                    if (e.currentTarget.contains(e.relatedTarget as Node))
                      return;
                    setDropTargetPath((prev) =>
                      prev === entry.path ? null : prev
                    );
                  }}
                  onDrop={(e) => {
                    const source = draggingPath;
                    setDraggingPath(null);
                    setDropTargetPath(null);
                    if (!source || !entry.isDir) return;
                    e.preventDefault();
                    e.stopPropagation();
                    dropEntryAt(source, entry.path);
                  }}
                  onClick={() => setSelectedPath(entry.path)}
                  onDoubleClick={() => {
                    if (entry.isDir) void loadDir(entry.path);
                    else void handleDownload(entry);
                  }}
                  onContextMenu={(e) => openRowMenu(e, entry)}
                >
                  <td className={styles.tdName}>
                    <span className={styles.nameIcon}>
                      {entry.isDir ? (
                        <FolderIcon size={14} />
                      ) : (
                        <FileIcon size={14} />
                      )}
                    </span>
                    <span className={styles.nameText}>{entry.name}</span>
                  </td>
                  <td className={styles.td}>{formatSize(entry)}</td>
                  <td className={styles.td}>{fileTypeLabel(entry)}</td>
                  <td className={styles.td}>{formatTime(entry.modifiedAt)}</td>
                  <td className={`${styles.td} ${styles.tdMono}`}>
                    {formatMode(entry.permissions)}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {loading ? <div className={styles.loading}>加载中…</div> : null}
          {!loading && visible.length === 0 ? (
            <div className={styles.empty}>
              {filter.trim() ? "没有匹配的文件" : "目录为空"}
            </div>
          ) : null}
        </div>

        {/* 主机文件拖入提示（pointer-events: none，不阻挡命中测试） */}
        {osDragging ? (
          <div className={styles.dropOverlay}>
            <div className={styles.dropOverlayBox}>
              <UploadIcon size={18} />
              <span>松开上传到 {dropTargetPath ?? currentPath ?? ""}</span>
            </div>
          </div>
        ) : null}
      </div>

      {/* 右键上下文菜单 */}
      {menu ? (
        <div
          className={styles.contextMenu}
          style={{ left: menu.x, top: menu.y }}
          onClick={(e) => e.stopPropagation()}
          onContextMenu={(e) => e.preventDefault()}
        >
          {menu.entry.isDir ? (
            <button
              className={styles.menuItem}
              disabled={busy}
              onClick={() => {
                const path = menu.entry.path;
                closeMenu();
                void loadDir(path);
              }}
            >
              打开
            </button>
          ) : (
            <button
              className={styles.menuItem}
              disabled={busy}
              onClick={() => {
                const entry = menu.entry;
                closeMenu();
                void handleDownload(entry);
              }}
            >
              下载
            </button>
          )}
          <button
            className={styles.menuItem}
            disabled={busy}
            onClick={() => {
              const entry = menu.entry;
              closeMenu();
              setClipboard({ mode: "copy", entry });
            }}
          >
            复制
          </button>
          <button
            className={styles.menuItem}
            disabled={busy}
            onClick={() => {
              const entry = menu.entry;
              closeMenu();
              setClipboard({ mode: "cut", entry });
            }}
          >
            剪切
          </button>
          <button
            className={styles.menuItem}
            disabled={busy || !clipboard || !currentPath}
            title={
              clipboard
                ? menu.entry.isDir
                  ? `粘贴到 ${menu.entry.path}`
                  : `粘贴到 ${currentPath ?? ""}`
                : "剪贴板为空，请先复制或剪切"
            }
            onClick={() => {
              const targetDir = menu.entry.isDir
                ? menu.entry.path
                : undefined;
              closeMenu();
              void handlePaste(targetDir);
            }}
          >
            粘贴
          </button>
          <div className={styles.menuSep} />
          <button
            className={styles.menuItem}
            disabled={busy}
            onClick={() => {
              const entry = menu.entry;
              closeMenu();
              setPrompt({ kind: "rename", entry });
            }}
          >
            重命名
          </button>
          <button
            className={styles.menuItem}
            disabled={busy}
            onClick={() => {
              const entry = menu.entry;
              closeMenu();
              setPrompt({ kind: "delete", entry });
            }}
          >
            删除
          </button>
        </div>
      ) : null}

      {/* 新建 / 重命名 / 删除弹窗 */}
      {prompt?.kind === "mkdir" ? (
        <PromptModal
          mode="input"
          title="新建文件夹"
          label="文件夹名称"
          placeholder="请输入文件夹名称"
          confirmText="创建"
          onClose={() => setPrompt(null)}
          onConfirm={(value) => {
            setPrompt(null);
            void confirmMkdir(value);
          }}
        />
      ) : null}
      {prompt?.kind === "rename" ? (
        <PromptModal
          mode="input"
          title="重命名"
          message={prompt.entry.path}
          label="新名称"
          defaultValue={prompt.entry.name}
          confirmText="确定"
          onClose={() => setPrompt(null)}
          onConfirm={(value) => {
            const entry = prompt.entry;
            setPrompt(null);
            void confirmRename(entry, value);
          }}
        />
      ) : null}
      {prompt?.kind === "delete" ? (
        <PromptModal
          mode="confirm"
          title="删除确认"
          message={`确定删除 ${prompt.entry.path} 吗？${
            prompt.entry.isDir ? "该目录及其中所有内容将被递归删除，" : ""
          }此操作不可恢复。`}
          confirmText="删除"
          danger
          onClose={() => setPrompt(null)}
          onConfirm={() => {
            const entry = prompt.entry;
            setPrompt(null);
            void confirmDelete(entry);
          }}
        />
      ) : null}
    </div>
  );
}

// 目录树节点（path = "/" 为根）
type TreeNodeProps = {
  path: string;
  label: string;
  depth: number;
  expanded: boolean;
  loading: boolean;
  isCurrent: boolean;
  busy: boolean;
  // 当前节点的子条目（仅目录会渲染）
  children: FileEntry[];
  childrenByPath: Record<string, FileEntry[]>;
  expandedPaths: Set<string>;
  loadingPaths: Set<string>;
  currentPath: string | null;
  // 拖拽：源路径、悬停目标目录高亮、放置/悬停回调
  draggingPath: string | null;
  dropTargetPath: string | null;
  onDropTargetChange: (path: string | null) => void;
  onDropEntry: (sourcePath: string, targetDir: string) => void;
  // 拖拽源：节点本身也可被拖动（根目录除外）
  onDragStartEntry: (path: string) => void;
  onDragEndEntry: () => void;
  onTwisty: (path: string) => void;
  onEnter: (path: string) => void;
  onMenu: (e: React.MouseEvent, path: string) => void;
};

function TreeNode({
  path,
  label,
  depth,
  expanded,
  loading,
  isCurrent,
  busy,
  children,
  childrenByPath,
  expandedPaths,
  loadingPaths,
  currentPath,
  draggingPath,
  dropTargetPath,
  onDropTargetChange,
  onDropEntry,
  onDragStartEntry,
  onDragEndEntry,
  onTwisty,
  onEnter,
  onMenu,
}: TreeNodeProps): JSX.Element {
  const rowClass = [
    styles.treeRow,
    isCurrent ? styles.treeCurrent : "",
    dropTargetPath === path ? styles.treeDropTarget : "",
  ]
    .filter(Boolean)
    .join(" ");

  // 子节点只渲染目录（文件仅在右表展示）
  const childDirs = sortEntries(children.filter((c) => c.isDir));

  return (
    <div>
      <div
        className={rowClass}
        style={{ paddingLeft: 4 + depth * 12 }}
        data-entry-path={path}
        data-entry-dir="1"
        draggable={!busy && path !== "/"}
        onDragStart={(e) => {
          onDragStartEntry(path);
          e.dataTransfer.effectAllowed = "move";
          // 备一份纯文本，满足部分平台对 dataTransfer 的强制要求
          e.dataTransfer.setData("text/plain", path);
        }}
        onDragEnd={() => onDragEndEntry()}
        onClick={() => onEnter(path)}
        onContextMenu={(e) => {
          e.stopPropagation();
          onMenu(e, path);
        }}
        onDragOver={(e) => {
          // 禁止拖入自身/子树
          if (!draggingPath || isInside(draggingPath, path)) return;
          e.preventDefault();
          e.stopPropagation();
          e.dataTransfer.dropEffect = "move";
          onDropTargetChange(path);
        }}
        onDragLeave={(e) => {
          // 移入行内子元素不消除高亮
          if (e.currentTarget.contains(e.relatedTarget as Node)) return;
          onDropTargetChange(null);
        }}
        onDrop={(e) => {
          const source = draggingPath;
          onDropTargetChange(null);
          if (!source) return;
          e.preventDefault();
          e.stopPropagation();
          onDropEntry(source, path);
        }}
      >
        <button
          className={styles.twisty}
          onClick={(e) => {
            e.stopPropagation();
            onTwisty(path);
          }}
          title={expanded ? "折叠" : "展开"}
          disabled={busy}
        >
          {loading ? (
            <span className={styles.twistyLoading}>···</span>
          ) : (
            <ChevronRightIcon
              size={12}
              className={expanded ? styles.twistyOpen : undefined}
            />
          )}
        </button>
        <span className={styles.treeIcon}>
          <FolderIcon size={14} />
        </span>
        <span className={styles.treeLabel}>{label}</span>
      </div>
      {expanded
        ? childDirs.map((child) => (
            <TreeNode
              key={child.path}
              path={child.path}
              label={child.name}
              depth={depth + 1}
              expanded={expandedPaths.has(child.path)}
              loading={loadingPaths.has(child.path)}
              isCurrent={currentPath === child.path}
              busy={busy}
              children={childrenByPath[child.path] ?? []}
              childrenByPath={childrenByPath}
              expandedPaths={expandedPaths}
              loadingPaths={loadingPaths}
              currentPath={currentPath}
              draggingPath={draggingPath}
              dropTargetPath={dropTargetPath}
              onDropTargetChange={onDropTargetChange}
              onDropEntry={onDropEntry}
              onDragStartEntry={onDragStartEntry}
              onDragEndEntry={onDragEndEntry}
              onTwisty={onTwisty}
              onEnter={onEnter}
              onMenu={onMenu}
            />
          ))
        : null}
    </div>
  );
}
