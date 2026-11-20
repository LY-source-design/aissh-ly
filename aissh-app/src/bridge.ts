/**
 * bridge.ts — aissh-app 纯 IPC 网络补丁
 *
 * 将前端全部网络出口从 http://localhost:8080 改道 Tauri IPC：
 *   1. fetch 补丁：origin 为 localhost:8080 的请求 → invoke("api_request")
 *      - pathname 以 /chat_stream 结尾 → 流式分支（Channel<String> 逐片回传 base64）
 *      - 其余 → 普通分支（一次性返回 {status, headers, body(base64)}）
 *   2. WebSocket 补丁：URL 含 /api/v1/ui_tool_socket → invoke("ws_*")
 *
 * 以 IIFE 经典脚本注入，先于业务 module script 执行。
 */

import { Channel, invoke } from "@tauri-apps/api/core";

/* ------------------------------------------------------------------ */
/* 常量                                                                 */
/* ------------------------------------------------------------------ */

const IPC_ORIGINS = new Set(["http://localhost:8080", "https://localhost:8080"]);
const WS_PATH_MARK = "/api/v1/ui_tool_socket";
const STREAM_PATH_SUFFIX = "/chat_stream";
const META_PREFIX = "@meta:";

/* ------------------------------------------------------------------ */
/* 工具函数                                                             */
/* ------------------------------------------------------------------ */

const NativeWebSocket = window.WebSocket;

function isIpcUrl(url: string): URL | null {
  try {
    const parsed = new URL(url, window.location.href);
    return IPC_ORIGINS.has(parsed.origin) ? parsed : null;
  } catch {
    return null;
  }
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    const slice = bytes.subarray(i, i + CHUNK);
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

function base64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) out[i] = binary.charCodeAt(i);
  return out;
}

/** 归一化请求体为字节；同时取得浏览器会自动设置的 Content-Type（如 multipart boundary） */
async function normalizeBody(
  body: BodyInit | null | undefined
): Promise<{ bytes: Uint8Array; contentType?: string } | null> {
  if (body === null || body === undefined) return null;
  if (typeof body === "string") {
    return { bytes: new TextEncoder().encode(body) };
  }
  const probe = new Response(body);
  const contentType = probe.headers.get("content-type") ?? undefined;
  const bytes = new Uint8Array(await probe.arrayBuffer());
  return { bytes, contentType };
}

/** 归一化 headers 为 Record<string,string>（支持对象 / Headers / [k,v] 数组） */
function normalizeHeaders(headers: HeadersInit | undefined): Record<string, string> {
  const out: Record<string, string> = {};
  if (!headers) return out;
  if (typeof (headers as Headers).forEach === "function" && !Array.isArray(headers)) {
    (headers as Headers).forEach((value, key) => {
      out[key] = value;
    });
    return out;
  }
  if (Array.isArray(headers)) {
    for (const [key, value] of headers) out[key] = value;
    return out;
  }
  for (const [key, value] of Object.entries(headers as Record<string, string>)) {
    if (value !== undefined && value !== null) out[key] = String(value);
  }
  return out;
}

/* ------------------------------------------------------------------ */
/* fetch 补丁                                                           */
/* ------------------------------------------------------------------ */

interface IpcResponseBody {
  status: number;
  headers: [string, string][];
  body?: string;
}

const originalFetch = window.fetch.bind(window);

window.fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
  let url: string;
  if (typeof input === "string") url = input;
  else if (input instanceof URL) url = input.href;
  else url = input.url;

  const parsed = isIpcUrl(url);
  if (!parsed) return originalFetch(input, init);

  const method =
    (init?.method ?? (input instanceof Request ? input.method : undefined) ?? "GET").toUpperCase();

  let rawBody: BodyInit | null | undefined;
  let baseHeaders: HeadersInit | undefined = init?.headers;
  if (input instanceof Request && input.body) {
    rawBody = input.body;
    baseHeaders = baseHeaders ?? input.headers;
  } else {
    rawBody = init?.body;
  }

  try {
    const normalized = await normalizeBody(rawBody);
    const headers = normalizeHeaders(baseHeaders);
    if (normalized?.contentType && !headers["Content-Type"] && !headers["content-type"]) {
      headers["Content-Type"] = normalized.contentType;
    }
    const bodyB64 = normalized ? bytesToBase64(normalized.bytes) : undefined;

    const isStream = parsed.pathname.endsWith(STREAM_PATH_SUFFIX);

    if (isStream) {
      return await streamRequest(method, parsed.pathname + parsed.search, headers, bodyB64, init?.signal);
    }
    return await plainRequest(method, parsed.pathname + parsed.search, headers, bodyB64);
  } catch (err) {
    throw new Error(`IPC 请求失败: ${err instanceof Error ? err.message : String(err)}`);
  }
};

async function plainRequest(
  method: string,
  path: string,
  headers: Record<string, string>,
  body: string | undefined
): Promise<Response> {
  const res = await invoke<IpcResponseBody>("api_request", { path, method, headers, body });
  const bytes = res.body ? base64ToBytes(res.body) : new Uint8Array(0);
  const respHeaders = new Headers();
  for (const [key, value] of res.headers) respHeaders.append(key, value);
  return new Response(bytes, { status: res.status, headers: respHeaders });
}

async function streamRequest(
  method: string,
  path: string,
  headers: Record<string, string>,
  body: string | undefined,
  signal: AbortSignal | null | undefined
): Promise<Response> {
  let controllerRef: ReadableStreamDefaultController<Uint8Array> | null = null;
  let metaSeen = false;

  const channel = new Channel<string>();
  channel.onmessage = (frame: unknown) => {
    if (typeof frame !== "string") return;
    if (!controllerRef) return;
    try {
      if (!metaSeen) {
        if (!frame.startsWith(META_PREFIX)) {
          // 后端未按协议回传 meta，按裸分片处理
          metaSeen = true;
          controllerRef.enqueue(base64ToBytes(frame));
          return;
        }
        metaSeen = true;
        return;
      }
      controllerRef.enqueue(base64ToBytes(frame));
    } catch {
      /* 流已关闭，忽略迟到的分片 */
    }
  };

  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      controllerRef = controller;
      if (signal) {
        if (signal.aborted) {
          try {
            controller.close();
          } catch {
            /* ignore */
          }
        } else {
          signal.addEventListener("abort", () => {
            try {
              controller.close();
            } catch {
              /* ignore */
            }
          });
        }
      }
    },
    cancel() {
      controllerRef = null;
    },
  });

  invoke("api_stream_request", { path, method, headers, body, channel })
    .then(() => {
      try {
        controllerRef?.close();
      } catch {
        /* ignore */
      }
    })
    .catch((err: unknown) => {
      try {
        controllerRef?.error(err instanceof Error ? err : new Error(String(err)));
      } catch {
        /* ignore */
      }
    });

  return new Response(stream, {
    status: 200,
    headers: { "content-type": "text/event-stream" },
  });
}

/* ------------------------------------------------------------------ */
/* WebSocket 补丁                                                       */
/* ------------------------------------------------------------------ */

type FrameHandler = ((data: string) => void) | null;

class IpcWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;

  onopen: ((ev: Event) => void) | null = null;
  onmessage: ((ev: { data: string }) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  onclose: ((ev: Event) => void) | null = null;

  readyState: number = IpcWebSocket.CONNECTING;

  private readonly sessionId: string;
  private readonly userId: string;
  private readonly channel: Channel<string>;
  private readonly pending: string[] = [];

  constructor(url: string) {
    let parsed: URL;
    try {
      parsed = new URL(url);
    } catch {
      throw new Error(`无效的 WebSocket URL: ${url}`);
    }
    if (!parsed.pathname.includes(WS_PATH_MARK)) {
      // 非工具通道连接，回落原生实现
      return new NativeWebSocket(url) as unknown as IpcWebSocket;
    }

    this.sessionId = parsed.searchParams.get("sessionId") ?? "";
    this.userId = parsed.searchParams.get("userId") ?? "";

    const channel = new Channel<string>();
    channel.onmessage = (frame: unknown) => this.handleFrame(frame);
    this.channel = channel;

    invoke("ws_connect", {
      // Tauri v2 默认把 Rust 的 session_id/user_id 映射为 camelCase 入参
      sessionId: this.sessionId,
      userId: this.userId,
      channel,
    })
      .then(() => {
        if (this.readyState === IpcWebSocket.CLOSED) return;
        this.readyState = IpcWebSocket.OPEN;
        this.onopen?.(new Event("open"));
        // 冲刷连接建立前缓冲的帧
        while (this.pending.length > 0) {
          const frame = this.pending.shift();
          if (frame !== undefined) this.onmessage?.({ data: frame });
        }
      })
      .catch((err: unknown) => {
        this.readyState = IpcWebSocket.CLOSED;
        this.onerror?.(new Event("error"));
        this.onclose?.({ data: String(err) } as unknown as Event);
      });
  }

  private handleFrame(frame: unknown): void {
    if (typeof frame !== "string") return;
    if (this.readyState === IpcWebSocket.OPEN) {
      this.onmessage?.({ data: frame });
    } else {
      this.pending.push(frame);
    }
  }

  send(frame: string): void {
    if (this.readyState !== IpcWebSocket.OPEN) {
      throw new Error("WebSocket 未就绪，无法发送");
    }
    void invoke("ws_send", { frame });
  }

  close(): void {
    if (this.readyState === IpcWebSocket.CLOSED) return;
    this.readyState = IpcWebSocket.CLOSED;
    const sessionId = this.sessionId;
    void invoke("ws_disconnect", { sessionId }).catch(() => {
      /* 已断链，忽略 */
    });
    this.onclose?.(new Event("close"));
  }
}

window.WebSocket = IpcWebSocket as unknown as typeof WebSocket;

/* ------------------------------------------------------------------ */
/* 就绪标记                                                             */
/* ------------------------------------------------------------------ */

(window as unknown as { __AISSH_IPC_BRIDGE__: boolean }).__AISSH_IPC_BRIDGE__ = true;
