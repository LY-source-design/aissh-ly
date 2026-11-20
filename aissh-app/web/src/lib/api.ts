import type {
  FileListResult,
  GuardMode,
  ServerStats,
  SshConnection,
  SshConnectionPayload,
} from "../types";

// 后端服务地址：可通过 Vite 环境变量 VITE_API_BASE_URL 覆盖
// 默认指向本地 Java 后端（Spring Boot 常用端口）
// 导出供 WebSocket 模块推导 ws/wss 地址（见 lib/socket.ts）
export const API_BASE_URL: string =
  (import.meta.env.VITE_API_BASE_URL as string | undefined) ??
  "http://localhost:8080";

// SSH 连接管理 API 基础路径
const SSH_BASE = `${API_BASE_URL}/api/v1/ssh`;

// 默认用户 ID（后端 connection_list 接口的默认值）
export const DEFAULT_USER_ID = "default";

// 后端统一响应体
interface ApiResponse<T> {
  code: string;
  info: string;
  data: T;
}

/**
 * 封装 fetch 请求，统一处理响应体与错误。
 * - code === "0000" 视为成功，返回 data
 * - 其他情况抛出 Error(info)
 * - 仅当存在请求体时设置 Content-Type: application/json，
 *   避免对 query 参数型请求（无 body）误发该头导致后端解析异常
 */
async function request<T>(
  url: string,
  options?: RequestInit
): Promise<T> {
  const headers: Record<string, string> = {};
  if (options?.body) {
    headers["Content-Type"] = "application/json";
  }
  let resp: Response;
  try {
    resp = await fetch(url, { ...options, headers });
  } catch (e) {
    throw new Error(
      `无法连接到后端服务 (${API_BASE_URL})，请确认后端已启动：${e instanceof Error ? e.message : String(e)}`
    );
  }

  if (!resp.ok) {
    throw new Error(`HTTP ${resp.status} ${resp.statusText}`);
  }

  let body: ApiResponse<T>;
  try {
    body = (await resp.json()) as ApiResponse<T>;
  } catch (e) {
    throw new Error(
      `响应解析失败：${e instanceof Error ? e.message : String(e)}`
    );
  }

  if (body.code !== "0000") {
    throw new Error(body.info || `未知错误 (${body.code})`);
  }
  return body.data;
}

// ===== SSH 连接管理 =====

/** 查询连接列表 */
export async function listConnections(
  userId: string = DEFAULT_USER_ID
): Promise<SshConnection[]> {
  const url = `${SSH_BASE}/connection_list?userId=${encodeURIComponent(userId)}`;
  return request<SshConnection[]>(url, { method: "GET" });
}

/** 查询连接详情 */
export async function getConnection(
  connectionId: string
): Promise<SshConnection> {
  const url = `${SSH_BASE}/get_connection?connectionId=${encodeURIComponent(connectionId)}`;
  return request<SshConnection>(url, { method: "GET" });
}

/** 创建连接 */
export async function createConnection(
  payload: SshConnectionPayload
): Promise<SshConnection> {
  return request<SshConnection>(`${SSH_BASE}/create_connection`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

/** 更新连接 */
export async function updateConnection(
  payload: SshConnectionPayload
): Promise<SshConnection> {
  return request<SshConnection>(`${SSH_BASE}/update_connection`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

/** 删除连接（connectionId 为 query 参数） */
export async function deleteConnection(
  connectionId: string
): Promise<void> {
  const url = `${SSH_BASE}/delete_connection?connectionId=${encodeURIComponent(connectionId)}`;
  await request<null>(url, { method: "POST" });
}

/** 建立 SSH 连接（connectionId 为 query 参数） */
export async function connectConnection(
  connectionId: string
): Promise<void> {
  const url = `${SSH_BASE}/connect?connectionId=${encodeURIComponent(connectionId)}`;
  await request<null>(url, { method: "POST" });
}

/** 断开 SSH 连接（connectionId 为 query 参数） */
export async function disconnectConnection(
  connectionId: string
): Promise<void> {
  const url = `${SSH_BASE}/disconnect?connectionId=${encodeURIComponent(connectionId)}`;
  await request<null>(url, { method: "POST" });
}

/**
 * 上传私钥文件（multipart/form-data，字段名 file）。
 * 后端将文件落盘到服务端 data/keys/ 并返回保存路径；连接配置仅保存该路径，
 * 私钥内容本身不落库。返回值直接作为 payload 的 privateKey 字段。
 */
export async function uploadPrivateKey(
  file: File
): Promise<{ path: string }> {
  const form = new FormData();
  form.append("file", file);
  let resp: Response;
  try {
    // 不手动设置 Content-Type：由浏览器带上 multipart boundary
    resp = await fetch(`${SSH_BASE}/upload_key`, {
      method: "POST",
      body: form,
    });
  } catch (e) {
    throw new Error(
      `无法连接到后端服务 (${API_BASE_URL})，请确认后端已启动：${e instanceof Error ? e.message : String(e)}`
    );
  }
  if (!resp.ok) {
    throw new Error(`HTTP ${resp.status} ${resp.statusText}`);
  }
  let body: ApiResponse<{ path: string }>;
  try {
    body = (await resp.json()) as ApiResponse<{ path: string }>;
  } catch (e) {
    throw new Error(
      `响应解析失败：${e instanceof Error ? e.message : String(e)}`
    );
  }
  if (body.code !== "0000") {
    throw new Error(body.info || `未知错误 (${body.code})`);
  }
  return body.data;
}

// ===== 终端会话管理（/api/v1/ssh/terminal）=====

const TERMINAL_BASE = `${SSH_BASE}/terminal`;

/** 打开终端会话请求体 */
export interface TerminalOpenRequestDTO {
  connectionId: string;
  cols?: number;
  rows?: number;
}

/** 打开终端会话响应体 */
export interface TerminalOpenResponseDTO {
  sessionId: string;
  connectionId: string;
  initialOutput: string;
}

/** 执行命令请求体 */
export interface TerminalExecRequestDTO {
  sessionId: string;
  command: string;
}

/** 执行命令响应体 */
export interface TerminalExecResponseDTO {
  output: string;
}

/** 写入终端请求体 */
export interface TerminalWriteRequestDTO {
  sessionId: string;
  input: string;
}

/** 读取终端响应体 */
export interface TerminalReadResponseDTO {
  output: string;
}

/** 调整终端大小请求体 */
export interface TerminalResizeRequestDTO {
  sessionId: string;
  cols: number;
  rows: number;
}

/** 打开终端会话 */
export async function openTerminal(
  payload: TerminalOpenRequestDTO
): Promise<TerminalOpenResponseDTO> {
  return request<TerminalOpenResponseDTO>(`${TERMINAL_BASE}/open`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

/** 一次性执行命令并返回输出 */
export async function execTerminal(
  payload: TerminalExecRequestDTO
): Promise<TerminalExecResponseDTO> {
  return request<TerminalExecResponseDTO>(`${TERMINAL_BASE}/exec`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

/** 写入终端（原始输入：按键 / 粘贴等） */
export async function writeTerminal(
  payload: TerminalWriteRequestDTO
): Promise<void> {
  await request<null>(`${TERMINAL_BASE}/write`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

/** 读取终端输出缓冲区内容（无内容时返回空字符串） */
export async function readTerminal(
  sessionId: string
): Promise<TerminalReadResponseDTO> {
  const url = `${TERMINAL_BASE}/read?sessionId=${encodeURIComponent(sessionId)}`;
  return request<TerminalReadResponseDTO>(url, { method: "GET" });
}

/** 调整终端大小 */
export async function resizeTerminal(
  payload: TerminalResizeRequestDTO
): Promise<void> {
  await request<null>(`${TERMINAL_BASE}/resize`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

/** 关闭终端会话（sessionId 为 query 参数） */
export async function closeTerminal(sessionId: string): Promise<void> {
  const url = `${TERMINAL_BASE}/close?sessionId=${encodeURIComponent(sessionId)}`;
  await request<null>(url, { method: "POST" });
}

// ===== 服务器性能状态（/api/v1/ssh/system_stats）=====

/** 采集服务器性能状态快照（exec 通道，与终端会话隔离） */
export async function fetchSystemStats(
  connectionId: string
): Promise<ServerStats> {
  return request<ServerStats>(`${SSH_BASE}/system_stats`, {
    method: "POST",
    body: JSON.stringify({ connectionId }),
  });
}

// ===== 远程文件管理（/api/v1/ssh/file）=====

const FILE_BASE = `${SSH_BASE}/file`;

/** 列目录；path 为空时用服务端 cwd / 主目录 */
export async function listFiles(
  connectionId: string,
  path?: string | null
): Promise<FileListResult> {
  return request<FileListResult>(`${FILE_BASE}/list`, {
    method: "POST",
    body: JSON.stringify({ connectionId, path: path ?? null }),
  });
}

/** 切换目录（地址栏/面包屑跳转），返回规范化绝对路径 */
export async function changeDir(
  connectionId: string,
  path?: string | null
): Promise<{ path: string }> {
  return request<{ path: string }>(`${FILE_BASE}/change_dir`, {
    method: "POST",
    body: JSON.stringify({ connectionId, path: path ?? null }),
  });
}

/** 上传单个文件；remotePath 为空时落到 cwd/<本地文件名> */
export async function uploadFile(
  connectionId: string,
  localPath: string,
  remotePath?: string
): Promise<void> {
  await request<null>(`${FILE_BASE}/upload`, {
    method: "POST",
    body: JSON.stringify({ connectionId, localPath, remotePath: remotePath ?? null }),
  });
}

/** 递归上传目录 */
export async function uploadDir(
  connectionId: string,
  localPath: string,
  remotePath?: string
): Promise<void> {
  await request<null>(`${FILE_BASE}/upload_dir`, {
    method: "POST",
    body: JSON.stringify({ connectionId, localPath, remotePath: remotePath ?? null }),
  });
}

/** 下载单个文件到本机路径（本地父目录不存在时服务端自动创建） */
export async function downloadFile(
  connectionId: string,
  remotePath: string,
  localPath: string
): Promise<void> {
  await request<null>(`${FILE_BASE}/download`, {
    method: "POST",
    body: JSON.stringify({ connectionId, remotePath, localPath }),
  });
}

/** 删除文件/目录；目录必须 recursive=true */
export async function deleteFile(
  connectionId: string,
  path: string,
  recursive = false
): Promise<void> {
  await request<null>(`${FILE_BASE}/delete`, {
    method: "POST",
    body: JSON.stringify({ connectionId, path, recursive }),
  });
}

/** 重命名/移动 */
export async function renameFile(
  connectionId: string,
  oldPath: string,
  newPath: string
): Promise<void> {
  await request<null>(`${FILE_BASE}/rename`, {
    method: "POST",
    body: JSON.stringify({ connectionId, oldPath, newPath }),
  });
}

/** 新建单级目录（父目录必须存在） */
export async function mkdirRemote(
  connectionId: string,
  path: string
): Promise<void> {
  await request<null>(`${FILE_BASE}/mkdir`, {
    method: "POST",
    body: JSON.stringify({ connectionId, path }),
  });
}

// ===== AI 对话会话（/api/v1）=====

const AI_BASE = `${API_BASE_URL}/api/v1`;

/** 智能体配置响应体（与后端 AiAgentConfigResponseDTO 对齐） */
export interface AiAgentConfigResponseDTO {
  /** 智能体ID */
  agentId: string;
  /** 智能体名称 */
  agentName: string;
  /** 智能体描述 */
  agentDesc: string;
}

/** 查询智能体配置列表 */
export async function queryAiAgentConfigList(): Promise<
  AiAgentConfigResponseDTO[]
> {
  return request<AiAgentConfigResponseDTO[]>(
    `${AI_BASE}/query_ai_agent_config_list`,
    { method: "GET" }
  );
}

/** 创建会话请求体 */
export interface CreateSessionRequestDTO {
  agentId: string;
  userId: string;
}

/** 创建会话响应体 */
export interface CreateSessionResponseDTO {
  sessionId: string;
}

/** 创建 AI 对话会话，返回后端真实 sessionId */
export async function createChatSession(
  payload: CreateSessionRequestDTO
): Promise<CreateSessionResponseDTO> {
  return request<CreateSessionResponseDTO>(`${AI_BASE}/create_session`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

// ===== 会话历史（/api/v1/query_session_list / query_session_history）=====

/** 查询会话列表响应体 */
export interface SessionListItem {
  sessionId: string;
  userId: string;
  agentId: string;
  title: string;
  createdAt: string;
  updatedAt: string;
}

/**
 * 会话历史消息项（query_session_history 返回，按时间正序）：
 *  - 用户消息：      { role: "user", content }
 *  - AI 文本回复：   { role: "assistant", content }
 *  - AI 工具调用：   { role: "assistant", toolName, toolArgs }
 *  - 工具执行结果：  { role: "tool", toolName, toolResult }
 */
export interface SessionHistoryItem {
  /**
   * 消息角色。
   *
   * `trace` 为子代理透出事件的展示用记录：`content` 是后端 `AgentEvent` 的 JSON
   * （字段与 SSE sink 负载同构，如 kind/agent_kind/dispatch_id/task_id/...），
   * 客户端据此回放派发卡、子分组与嵌套工具卡。
   */
  role: "user" | "assistant" | "tool" | "trace";
  content?: string;
  toolName?: string;
  toolArgs?: string;
  toolResult?: string;
  /** 落库时间（本地时区，形如 "2026-10-27 15:30:12"）；历史渲染用作消息时间戳 */
  createdAt?: string;
}

/** 查询用户名下的会话列表（userId 为空时后端返回 0002） */
export async function querySessionList(
  userId: string = DEFAULT_USER_ID
): Promise<SessionListItem[]> {
  const url = `${AI_BASE}/query_session_list?userId=${encodeURIComponent(userId)}`;
  return request<SessionListItem[]>(url, { method: "GET" });
}

/**
 * 查询会话历史消息（按时间正序返回）。
 * 返回含 `role = trace` 的子代理事件行；limit 缺省或 ≤0 时后端用默认值。
 * 默认取 200 条：trace 行（每个子代理步骤/工具各一条）会占用条数配额。
 */
export async function querySessionHistory(
  sessionId: string,
  limit = 200
): Promise<SessionHistoryItem[]> {
  const url = `${AI_BASE}/query_session_history?sessionId=${encodeURIComponent(sessionId)}&limit=${limit}`;
  return request<SessionHistoryItem[]>(url, { method: "GET" });
}

/** 流式对话请求体（字段同"普通对话"，与后端 ChatRequestDTO 对齐） */
export interface ChatRequestDTO {
  agentId: string;
  userId: string;
  sessionId: string;
  message: string;
  /** 当前打开的终端会话ID（由 /terminal/open 返回），用于后端关联终端上下文 */
  terminalSessionId: string;
  /** 命令拦截模式（前端选择；缺失/非法按 rules） */
  guardMode?: GuardMode;
}

// ===== 后端 SSE 流式事件类型 =====
// 后端以标准 SSE（Server-Sent Events）格式响应 /chat_stream：
//   event: <事件名>
//   data: <JSON 负载>
//   （空行分隔事件）
// 事件名：token / sink / done / error
export type StreamEvent = "token" | "sink" | "done" | "error";

// sink 事件用 kind 字段区分子类型（子代理事件下沉后会出现全部 kind）
export type SinkKind =
  | "step_start"
  | "step_complete"
  | "workflow_start"
  | "workflow_complete"
  | "tool_call"
  | "tool_result"
  | "completion_call"
  | "error"
  | "stream_chunk"
  | "sub_agent_start"
  | "sub_agent_complete";

// 与后端 SSE data 负载对齐（event 字段由 SSE 行解析注入）
export interface StreamChunk {
  event: StreamEvent;
  agent_name?: string;
  // token：模型输出片段（打字机追加）
  content?: string;
  // done：完整回答
  final_output?: string;
  // sink：按 kind 区分
  kind?: SinkKind;
  tool_name?: string;
  tool_args?: string;
  input_tokens?: number;
  output_tokens?: number;
  // error：错误信息（后端 data 为 { agent_name, error }）
  message?: string;
  error?: string;
  // ===== 子代理透出新增（全 optional；缺省按 root 处理 = 旧行为） =====
  /** 事件归属层级：root=根 agent，sub=子代理 */
  agent_kind?: "root" | "sub";
  /** 派发批次 id（一次派发工具调用一个 id，串联父卡 ↔ 子事件组 ↔ 父 ToolResult） */
  dispatch_id?: string;
  /** 父 agent 名（子代理事件；嵌套时为直接父级） */
  parent_agent_name?: string;
  /** 批量/计划内的子任务 id；单派发为 undefined */
  task_id?: string;
  /** 子代理 step_start 任务描述 / sub_agent_start 任务清单 JSON */
  input?: string;
  /** 子代理 step_complete 产出 / sub_agent_complete 汇总 */
  output?: string;
}

/**
 * 从 SSE 缓冲区中提取完整事件。
 *
 * SSE 格式：每个事件由若干 `field: value` 行组成，事件之间以空行（\n\n）分隔。
 * 本函数按空行边界切分缓冲区：
 *  - 已闭合（其后出现空行）的事件解析为 { event, data } 返回
 *  - 末尾未闭合（缺少结尾空行）的部分保留在 rest 中，等待与下一段拼接
 *
 * 支持的行：`event:`（事件名）、`data:`（负载，多行按 \n 拼接）；
 * `:` 开头的注释行与其它字段（id:/retry:）忽略。
 *
 * @param buffer 待解析的文本缓冲区
 * @returns events 已提取的完整事件；rest 末尾未闭合部分
 */
function parseSSEEvents(buffer: string): {
  events: { event: string; data: string }[];
  rest: string;
} {
  const events: { event: string; data: string }[] = [];
  // 规范化换行：\r\n / \r → \n
  const norm = buffer.replace(/\r\n/g, "\n").replace(/\r/g, "\n");

  // 按空行（\n\n）切出完整事件块；末尾未闭合部分留作 rest
  let restStart = 0;
  while (true) {
    const idx = norm.indexOf("\n\n", restStart);
    if (idx === -1) break;
    parseBlock(norm.slice(restStart, idx));
    restStart = idx + 2;
  }
  const rest = norm.slice(restStart);

  // 解析单个事件块
  function parseBlock(block: string): void {
    let event = "message";
    const data: string[] = [];
    for (const line of block.split("\n")) {
      if (!line || line.startsWith(":")) continue;
      if (line.startsWith("event:")) {
        event = line.slice(6).trim();
      } else if (line.startsWith("data:")) {
        // data: 后若有一个前导空格，按 SSE 规范去除
        data.push(line.slice(5).replace(/^ /, ""));
      }
      // 其它字段（id:/retry:）忽略
    }
    if (event === "message" && data.length === 0) return;
    events.push({ event, data: data.join("\n") });
  }

  return { events, rest };
}

/**
 * 流式对话（SSE）。
 *
 * 后端 /chat_stream 以标准 SSE 格式流式返回：
 *   event: token / sink / done / error
 *   data:  <JSON 负载>
 *   （空行分隔事件）
 *
 * 本函数通过 fetch + ReadableStream 读取响应，逐段解码后用
 * parseSSEEvents 增量提取完整事件，解析 data 负载为 StreamChunk 后回调 onChunk。
 *
 * 解析策略：
 *  - 按 SSE 空行边界提取完整事件（event:/data:）
 *  - data 负载按 JSON 解析；解析失败的事件跳过
 *  - 末尾未闭合部分保留在缓冲区，等待下一段拼接
 *
 * @param payload  请求体
 * @param onChunk  每解析出一个完整事件时的回调
 * @param signal   可选 AbortSignal，用于取消请求
 */
export async function chatStream(
  payload: ChatRequestDTO,
  onChunk: (chunk: StreamChunk) => void,
  signal?: AbortSignal
): Promise<void> {
  let resp: Response;
  try {
    resp = await fetch(`${AI_BASE}/chat_stream`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
      signal,
    });
  } catch (e) {
    throw new Error(
      `无法连接到后端服务 (${AI_BASE}/chat_stream)：${e instanceof Error ? e.message : String(e)}`
    );
  }

  if (!resp.ok) {
    throw new Error(`HTTP ${resp.status} ${resp.statusText}`);
  }

  // 解析缓冲区中的完整 SSE 事件并回调，未闭合部分保留在 buffer 中
  const flush = (buf: string): string => {
    const { events, rest } = parseSSEEvents(buf);
    for (const ev of events) {
      if (!ev.data) continue;
      try {
        const parsed = JSON.parse(ev.data);
        onChunk({ ...parsed, event: ev.event as StreamEvent } as StreamChunk);
      } catch {
        // 跳过无法解析为 JSON 的负载
      }
    }
    return rest;
  };

  // 后端不支持流式 body 时降级为整体文本，按 SSE 解析
  if (!resp.body) {
    const text = await resp.text();
    if (text) {
      let buf = text;
      while (buf) buf = flush(buf);
    }
    return;
  }

  const reader = resp.body.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";

  while (true) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    buffer = flush(buffer);
  }

  // 处理尾部残留（decoder 结束 + 末尾未派发事件）
  buffer += decoder.decode();
  if (buffer) flush(buffer);
}
