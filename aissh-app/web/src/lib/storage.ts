import type { ChatSession, Agent, TerminalSettings } from "../types";

const SESSIONS_KEY = "aissh:sessions";
const AGENTS_KEY = "aissh:agents";
const TERMINAL_SETTINGS_KEY = "aissh:terminalSettings";

// 终端外观默认值（与原 TerminalPanel 中硬编码保持一致）
export const DEFAULT_TERMINAL_SETTINGS: TerminalSettings = {
  fontFamily:
    '"JetBrains Mono","Cascadia Code","Fira Code",Consolas,"Courier New",monospace',
  fontSize: 14,
  foreground: "#d4d4d4",
  background: "#1e1e1e",
};

// ===== 工具函数 =====
export function uid(): string {
  return (
    Date.now().toString(36) + Math.random().toString(36).slice(2, 8)
  );
}

function safeParse<T>(raw: string | null, fallback: T): T {
  if (!raw) return fallback;
  try {
    return JSON.parse(raw) as T;
  } catch {
    return fallback;
  }
}

function writeJson(key: string, value: unknown): void {
  localStorage.setItem(key, JSON.stringify(value));
}

// ===== 对话会话 CRUD =====
export function listSessions(): ChatSession[] {
  return safeParse<ChatSession[]>(
    localStorage.getItem(SESSIONS_KEY),
    []
  ).sort((a, b) => b.updatedAt - a.updatedAt);
}

export function saveSession(session: ChatSession): void {
  const list = listSessions();
  const idx = list.findIndex((s) => s.id === session.id);
  if (idx >= 0) {
    list[idx] = session;
  } else {
    list.push(session);
  }
  writeJson(SESSIONS_KEY, list);
}

export function deleteSession(id: string): void {
  writeJson(
    SESSIONS_KEY,
    listSessions().filter((s) => s.id !== id)
  );
}

// ===== 智能体列表（预设） =====
const DEFAULT_AGENTS: Agent[] = [
  {
    id: "agent-default",
    name: "通用助手",
    model: "glm-4.6",
    description: "通用问答与命令解释",
  },
  {
    id: "agent-ops",
    name: "运维专家",
    model: "glm-4.6",
    description: "擅长 Linux 服务器运维问题排查",
  },
  {
    id: "agent-coder",
    name: "脚本工程师",
    model: "glm-4.6",
    description: "生成 Shell 脚本与命令组合",
  },
];

export function listAgents(): Agent[] {
  const stored = safeParse<Agent[] | null>(
    localStorage.getItem(AGENTS_KEY),
    null
  );
  if (stored && stored.length > 0) return stored;
  writeJson(AGENTS_KEY, DEFAULT_AGENTS);
  return DEFAULT_AGENTS;
}

// ===== 终端外观设置 =====
export function loadTerminalSettings(): TerminalSettings {
  const stored = safeParse<Partial<TerminalSettings>>(
    localStorage.getItem(TERMINAL_SETTINGS_KEY),
    {}
  );
  // 合并默认值，保证字段缺失时回退
  const merged: TerminalSettings = {
    ...DEFAULT_TERMINAL_SETTINGS,
    ...stored,
  };
  // 容错：fontSize 非法时回退默认
  if (
    typeof merged.fontSize !== "number" ||
    !Number.isFinite(merged.fontSize) ||
    merged.fontSize < 6 ||
    merged.fontSize > 64
  ) {
    merged.fontSize = DEFAULT_TERMINAL_SETTINGS.fontSize;
  }
  return merged;
}

export function saveTerminalSettings(settings: TerminalSettings): void {
  writeJson(TERMINAL_SETTINGS_KEY, settings);
}
