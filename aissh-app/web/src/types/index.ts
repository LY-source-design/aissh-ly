// ===== SSH 连接配置（对齐后端 SshConnectionController） =====
// 认证类型：1=密码，2=密钥
export type SshAuthType = 1 | 2;
// 连接状态：1=已连接，0=未连接
export type SshConnectionStatus = 0 | 1;

// 创建/更新请求体（connectionId 仅更新时必填）
export interface SshConnectionPayload {
  connectionId?: string;
  connectionName: string;
  host: string;
  port: number;
  username: string;
  authType: SshAuthType;
  password?: string;
  /**
   * 私钥文件在服务端的保存路径（由 uploadPrivateKey 上传后返回）。
   * 后端只保存路径，不保存私钥内容本身。
   */
  privateKey?: string;
  userId: string;
  connectTimeout?: number;
  keepaliveInterval?: number;
  startupCommand?: string;
  compression?: boolean;
  strictHostKeyCheck?: boolean;
}

// 连接对象（列表/详情/创建/更新响应）
export interface SshConnection {
  connectionId: string;
  connectionName: string;
  host: string;
  port: number;
  username: string;
  authType: SshAuthType;
  password?: string;
  /** 私钥文件在服务端的保存路径（仅路径，不含私钥内容；密码认证时无此字段） */
  privateKey?: string;
  userId?: string;
  connectTimeout?: number;
  keepaliveInterval?: number;
  startupCommand?: string;
  compression?: boolean;
  strictHostKeyCheck?: boolean;
  // 以下字段由后端响应返回
  status?: SshConnectionStatus;
  encrypted?: boolean;
  createdAt?: string;
  updatedAt?: string;
}

// ===== AI 智能体 =====
export interface Agent {
  id: string;
  name: string;
  model: string;
  description?: string;
  avatar?: string;
}

// ===== 对话消息 =====
// 单次工具调用记录（对应 sink: tool_call / tool_result）
export interface ToolCallRecord {
  id: string;
  toolName: string;
  toolArgs: string;
  // calling=调用中，done=已返回结果，failed=执行失败
  status: "calling" | "done" | "failed";
  result?: string;
  // ===== 子代理透出新增（全 optional） =====
  /** 事件归属层级；缺省按 root 处理 */
  agentKind?: "root" | "sub";
  /** 所属派发批次 id */
  dispatchId?: string;
  /** 批量/计划内的子任务 id */
  taskId?: string;
  /** 标记为「派发卡」（根级 dispatch 工具调用） */
  isDispatch?: boolean;
  /** 派发模式 */
  dispatchMode?: "single" | "batch" | "plan";
  /** 子任务描述 */
  task?: string;
  /** 派发卡任务数（sub_agent_start 的 input 清单解析） */
  taskCount?: number;
  /** 子代理最终输出 / 派发汇总 */
  output?: string;
  /** 子分组判别：group=子代理分组头（step_start/step_complete），tool=分组内嵌套工具卡 */
  subKind?: "group" | "tool";
  /** 子分组的嵌套工具卡（subKind=group 时使用） */
  children?: ToolCallRecord[];
}

// token 用量统计（对应 sink: completion_call，可累加多次调用）
export interface TokenUsage {
  inputTokens: number;
  outputTokens: number;
}

export interface ChatMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  timestamp: number;
  // 关联的智能体（仅 assistant 消息需要）
  agentId?: string;
  // 消息状态：流式输出时使用
  status?: "pending" | "done" | "error";
  // sink: step_start 已收到，标记「正在启动…」状态
  stepStarted?: boolean;
  // 工具调用卡片（按到达顺序渲染）
  toolCalls?: ToolCallRecord[];
  // token 用量（debug 展示）
  tokenUsage?: TokenUsage;
  // 思考过程：token 中 [reasoning-delta] 标记的推理文本（折叠展示）
  reasoning?: string;
  // 思考摘要：token 中 [reasoning]Summary("...") 提取的摘要
  reasoningSummary?: string;
  // error 事件错误信息（红色提示 + 停止按钮）
  errorMessage?: string;
}

// ===== 对话会话 =====
export interface ChatSession {
  id: string;
  title: string;
  agentId: string;
  messages: ChatMessage[];
  createdAt: number;
  updatedAt: number;
  // 后端真实会话 ID（首次发送消息时由 /api/v1/create_session 返回并缓存）
  // 后续流式对话均使用此 ID 调用 /api/v1/chat_stream
  backendSessionId?: string;
}

// ===== 方案选择（UI 工具 WebSocket：choose_request / choose_response）=====
// 后端在需要用户从多个候选方案中选择时下发；
// 前端选择后回传 { type: "choose_response", taskId, selectedIndex }
export interface ChooseRequest {
  // 任务唯一标识，回传时需原样带回
  taskId: string;
  // 本次选择要解决的问题/背景（后端 choose 工具的 question 参数，
  // 展示在方案列表上方，让用户先了解为什么需要做这个选择）
  question: string;
  // 候选方案列表
  options: string[];
}

// ===== 命令拦截（Command Guard：command_approval_request / command_approval_response）=====
// 后端命令守卫命中拦截策略时，经同一 UI 工具 WebSocket 下发审批请求；
// 前端渲染审批面板后回传 { type: "command_approval_response", taskId, approved }

/** 命令拦截模式（前端选择，随 chat 请求上传） */
export type GuardMode = "confirm_all" | "rules" | "allow_all";

export interface CommandApprovalRequest {
  // 任务唯一标识，回传时需原样带回
  taskId: string;
  // 待执行的 AI 命令原文
  command: string;
  // 拦截原因（如「命中危险规则：删除根目录」）
  reason: string;
  // 触发时的拦截模式："confirm_all" | "rules"
  mode: string;
}

// ===== 终端会话 =====
export interface TerminalSession {
  id: string;
  serverId: string;
  serverName: string;
  // 是否已连接
  connected: boolean;
  // 后端终端会话ID（由 /terminal/open 返回）
  sessionId?: string;
  // 终端首屏输出（MOTD / prompt 等，由 /terminal/open 返回）
  initialOutput?: string;
}

// ===== 三栏布局尺寸（像素） =====
// 左侧 SSH 面板宽度、右侧 AI 对话面板宽度；中间终端占剩余空间
export interface PanelSizes {
  left: number;
  right: number;
}

// 拖拽分割时的方向标识
export type SashSide = "left" | "right";

// ===== 终端外观设置（字体/字号/前景/背景） =====
export interface TerminalSettings {
  fontFamily: string;
  fontSize: number;
  // 字体颜色
  foreground: string;
  // 背景颜色
  background: string;
}

// ===== 编辑器活动视图（保留扩展性，当前未在 ActivityBar 中使用） =====
export type ViewId = "explorer" | "chat";

// ===== 远程文件资源管理（对齐后端 /api/v1/ssh/file/*）=====
// 单个目录条目（list 响应 entries[]）
export interface FileEntry {
  name: string;
  path: string;
  isDir: boolean;
  // 字节数；目录为服务端上报值（如 4096）
  size: number;
  // 修改时间：Unix 秒（非毫秒），null 表示服务端未提供
  modifiedAt: number | null;
  // 原始 mode 值（如 16877 = 0o40755），null 表示服务端未提供
  permissions: number | null;
}

// 列目录结果
export interface FileListResult {
  // 规范化后的绝对路径（服务端权威值，前端以此更新地址栏）
  path: string;
  entries: FileEntry[];
}

// ===== 服务器性能状态（对齐后端 /api/v1/ssh/system_stats）=====

/** 内存/交换/CPU 用量（字节；CPU 的 used/total 为采样间隔 jiffies 差值） */
export interface MemUsage {
  used: number;
  total: number;
  percent: number;
}

/** 网络接口速率（rxBps/txBps 为字节/秒） */
export interface NetInfo {
  iface: string;
  rxBps: number;
  txBps: number;
}

/** 磁盘挂载点用量（字节） */
export interface DiskInfo {
  path: string;
  avail: number;
  total: number;
  percent: number;
}

/** Top 进程条目 */
export interface ProcInfo {
  /** 物理内存占用（MB） */
  memMb: number;
  cpuPercent: number;
  command: string;
}

/** 服务器性能状态快照（ServerStatsPanel 数据源） */
export interface ServerStats {
  /** 服务端 IP（hostname -I 首个地址） */
  ip: string;
  /** 系统运行秒数 */
  uptimeSecs: number;
  /** 1/5/15 分钟平均负载 */
  load: [number, number, number];
  cpu: MemUsage;
  mem: MemUsage;
  swap: MemUsage;
  net: NetInfo;
  /** 本机回环延迟（毫秒）；ping 不可用时为 null */
  latencyMs: number | null;
  disks: DiskInfo[];
  procs: ProcInfo[];
}
