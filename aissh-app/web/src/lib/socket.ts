// UI 工具 WebSocket 客户端（/api/v1/ui_tool_socket）
//
// 后端在需要用户从多个候选方案中选择时，通过该通道下发：
//   { "type": "choose_request", "taskId": "uuid", "question": "要解决的问题", "options": ["方案A", "方案B"] }
// 前端选择后回传：
//   { "type": "choose_response", "taskId": "uuid", "selectedIndex": 0 }
// 「其他」自定义输入时在 selectedIndex 之外额外携带 customInput。
//
// 后端命令守卫命中拦截策略时，通过该通道下发命令审批请求：
//   { "type": "command_approval_request", "taskId": "uuid", "command": "...", "reason": "...", "mode": "rules" }
// 前端审批后回传：
//   { "type": "command_approval_response", "taskId": "uuid", "approved": true }
//
// 每个对话会话（AI 后端 sessionId）对应一条连接，切换会话时重连。
import { API_BASE_URL, DEFAULT_USER_ID } from "./api";
import type { ChooseRequest, CommandApprovalRequest } from "../types";

// 前端回传的 choose_response 消息
export interface ChooseResponseMessage {
  type: "choose_response";
  taskId: string;
  selectedIndex: number;
  // 「其他」自定义输入内容（仅在选择「其他」时携带）
  customInput?: string;
}

// 前端回传的 command_approval_response 消息
export interface CommandApprovalResponseMessage {
  type: "command_approval_response";
  taskId: string;
  approved: boolean;
}

// choose_request 到达时的回调
type ChooseHandler = (request: ChooseRequest) => void;

// command_approval_request 到达时的回调
type ApprovalHandler = (request: CommandApprovalRequest) => void;

// 由 http(s) 基础地址推导 WebSocket 地址：http→ws，https→wss
function toWsUrl(sessionId: string, userId: string): string {
  const base = API_BASE_URL.replace(/^http/, "ws");
  return `${base}/api/v1/ui_tool_socket?sessionId=${encodeURIComponent(
    sessionId
  )}&userId=${encodeURIComponent(userId)}`;
}

class UiToolSocket {
  private ws: WebSocket | null = null;
  private sessionId: string | null = null;
  private userId: string = DEFAULT_USER_ID;
  private chooseHandlers = new Set<ChooseHandler>();
  private approvalHandlers = new Set<ApprovalHandler>();
  private reconnectTimer: number | null = null;
  // 主动断开标记：为真时 close 不再触发自动重连
  private closedByUser = false;

  /** 为指定对话会话建立连接；同一 sessionId 已连接时复用 */
  connect(sessionId: string, userId: string = DEFAULT_USER_ID): void {
    if (
      this.sessionId === sessionId &&
      this.ws &&
      (this.ws.readyState === WebSocket.OPEN ||
        this.ws.readyState === WebSocket.CONNECTING)
    ) {
      return;
    }
    this.disconnect();
    this.sessionId = sessionId;
    this.userId = userId;
    this.closedByUser = false;
    this.open();
  }

  /** 关闭当前连接（切换会话或组件卸载时调用） */
  disconnect(): void {
    this.closedByUser = true;
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.ws) {
      this.ws.onmessage = null;
      this.ws.onclose = null;
      this.ws.onerror = null;
      this.ws.close();
      this.ws = null;
    }
    this.sessionId = null;
  }

  /** 回传用户选择；连接未就绪时返回 false（由调用方决定是否重试） */
  sendChooseResponse(msg: ChooseResponseMessage): boolean {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return false;
    this.ws.send(JSON.stringify(msg));
    return true;
  }

  /** 回传命令审批结果；连接未就绪时返回 false */
  sendApprovalResponse(msg: CommandApprovalResponseMessage): boolean {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return false;
    this.ws.send(JSON.stringify(msg));
    return true;
  }

  onChoose(handler: ChooseHandler): void {
    this.chooseHandlers.add(handler);
  }

  offChoose(handler: ChooseHandler): void {
    this.chooseHandlers.delete(handler);
  }

  onApproval(handler: ApprovalHandler): void {
    this.approvalHandlers.add(handler);
  }

  offApproval(handler: ApprovalHandler): void {
    this.approvalHandlers.delete(handler);
  }

  private open(): void {
    if (!this.sessionId) return;
    let ws: WebSocket;
    try {
      ws = new WebSocket(toWsUrl(this.sessionId, this.userId));
    } catch {
      this.scheduleReconnect();
      return;
    }
    this.ws = ws;
    ws.onmessage = (ev) => this.handleMessage(ev.data);
    ws.onerror = () => {
      /* 连接失败由随后的 onclose 统一处理 */
    };
    ws.onclose = () => {
      this.ws = null;
      if (!this.closedByUser) this.scheduleReconnect();
    };
  }

  private handleMessage(data: unknown): void {
    if (typeof data !== "string") return;
    let msg: {
      type?: string;
      taskId?: string;
      question?: unknown;
      options?: unknown;
      command?: unknown;
      reason?: unknown;
      mode?: unknown;
    };
    try {
      msg = JSON.parse(data);
    } catch {
      return;
    }
    if (
      msg.type === "choose_request" &&
      typeof msg.taskId === "string" &&
      Array.isArray(msg.options)
    ) {
      const request: ChooseRequest = {
        taskId: msg.taskId,
        question: typeof msg.question === "string" ? msg.question : "",
        options: msg.options.map((o) => String(o)),
      };
      this.chooseHandlers.forEach((h) => h(request));
    }
    if (
      msg.type === "command_approval_request" &&
      typeof msg.taskId === "string" &&
      typeof msg.command === "string" &&
      typeof msg.reason === "string"
    ) {
      const request: CommandApprovalRequest = {
        taskId: msg.taskId,
        command: msg.command,
        reason: msg.reason,
        mode: typeof msg.mode === "string" ? msg.mode : "",
      };
      this.approvalHandlers.forEach((h) => h(request));
    }
  }

  private scheduleReconnect(): void {
    if (this.reconnectTimer !== null || !this.sessionId) return;
    this.reconnectTimer = window.setTimeout(() => {
      this.reconnectTimer = null;
      this.open();
    }, 3000);
  }
}

// 全局单例：连接状态与回调在 App 生命周期内共享
export const uiToolSocket = new UiToolSocket();
