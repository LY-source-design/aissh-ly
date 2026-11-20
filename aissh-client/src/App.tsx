import { useEffect, useMemo, useRef, useState } from "react";
import "./styles/theme.css";
import styles from "./App.module.css";
import TitleBar from "./components/TitleBar";
import { LeftRail } from "./components/LeftRail";
import type { LeftView } from "./components/LeftRail";
import { ServerStatsPanel } from "./components/ServerStatsPanel";
import SshPanel from "./components/SshPanel";
import TerminalPanel from "./components/TerminalPanel";
import FileExplorerPanel from "./components/FileExplorerPanel";
import AIChat from "./components/AIChat";
import StatusBar from "./components/StatusBar";
import SplitView from "./components/SplitView";
import type {
  Agent,
  ChatMessage,
  ChatSession,
  ChooseRequest,
  CommandApprovalRequest,
  GuardMode,
  PanelSizes,
  SshConnection,
  SshConnectionPayload,
  TerminalSession,
  ToolCallRecord,
} from "./types";
import {
  chatStream,
  closeTerminal,
  connectConnection,
  createChatSession,
  createConnection,
  DEFAULT_USER_ID,
  deleteConnection,
  disconnectConnection,
  listConnections,
  openTerminal,
  queryAiAgentConfigList,
  querySessionHistory,
  querySessionList,
  updateConnection,
  type SessionHistoryItem,
  type SessionListItem,
  type StreamChunk,
} from "./lib/api";
import {
  listAgents,
  listSessions,
  saveSession,
  uid,
} from "./lib/storage";
import { uiToolSocket } from "./lib/socket";

const STORAGE_PANEL_KEY = "aissh:panelSizes";
const STORAGE_PANEL_VIS_KEY = "aissh:panelVisibility";
// 中间区域下方的文件资源管理器高度与折叠状态
const STORAGE_EXPLORER_HEIGHT_KEY = "aissh:explorerHeight";
const STORAGE_EXPLORER_COLLAPSED_KEY = "aissh:explorerCollapsed";
// 命令拦截模式（前端选择，随 chat 请求上传；缺省 rules）
const STORAGE_GUARD_MODE_KEY = "aissh:guardMode";
// 左侧区域当前视图（连接信息列表 / 服务器性能状态）
const STORAGE_LEFT_VIEW_KEY = "aissh:leftView";
const EXPLORER_MIN_HEIGHT = 120;
const EXPLORER_DEFAULT_HEIGHT = 280;

// 思考过程标记：[reasoning-delta]<增量> 与 [reasoning]Summary("<摘要>")
const REASONING_DELTA = "[reasoning-delta]";
const SUMMARY_RE = /\[reasoning\]Summary\("(?:[^"\\]|\\.)*"\)/g;

// 移除内容中残留的思考标记（done 兜底清洗）
function stripReasoningMarkers(text: string): string {
  return text.replace(REASONING_DELTA, "").replace(SUMMARY_RE, "");
}

// 按 reasoning 标记切分 token 内容，分离「思考过程」与「可见输出」。
// mode 在 token 间保持：[reasoning-delta] / 裸 [reasoning] 切到思考态，
// [reasoning]Summary 切回可见态。
function routeTokenContent(
  raw: string,
  mode: "reasoning" | "visible"
): {
  reasoning: string;
  content: string;
  summary: string | null;
  mode: "reasoning" | "visible";
} {
  let reasoning = "";
  let content = "";
  let summary: string | null = null;
  let curMode = mode;

  // 分支顺序：Summary 长变体必须置于裸 [reasoning] 之前，
  // 保证同位置优先匹配长变体（与后端 earliest_reasoning_mark 同口径）
  const tokenRe = new RegExp(
    `\\${REASONING_DELTA}|\\[reasoning\\]Summary\\("(?:[^"\\\\]|\\\\.)*"\\)|\\[reasoning\\]`,
    "g"
  );
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = tokenRe.exec(raw)) !== null) {
    const between = raw.slice(last, m.index);
    if (between) {
      if (curMode === "reasoning") reasoning += between;
      else content += between;
    }
    const marker = m[0];
    if (marker === REASONING_DELTA || marker === "[reasoning]") {
      // [reasoning-delta] / 裸 [reasoning]（旧包装格式）→ 切思考态，
      // 标记后至切回可见态（Summary）或文本结束均为思考内容
      curMode = "reasoning";
    } else {
      // [reasoning]Summary("...") → 提取摘要并切回可见态
      const prefix = '[reasoning]Summary("';
      const inner = marker.slice(prefix.length, marker.length - 2);
      try {
        summary = JSON.parse('"' + inner + '"');
      } catch {
        summary = inner;
      }
      curMode = "visible";
    }
    last = m.index + marker.length;
  }
  const tail = raw.slice(last);
  if (tail) {
    if (curMode === "reasoning") reasoning += tail;
    else content += tail;
  }
  return { reasoning, content, summary, mode: curMode };
}

// 历史 assistant 正文的思考分离：与实时流 token 解析（routeTokenContent）同语义，
// 并兜底剥离旧格式残留（后端旧包装的裸 [reasoning] 无 Summary 形式，
// 其标记后至结尾均为思考内容）。
function splitHistoryContent(raw: string): {
  reasoning: string;
  content: string;
  summary: string | null;
} {
  const { reasoning, content, summary } = routeTokenContent(raw, "visible");
  let visible = content;
  const idx = visible.indexOf("[reasoning]");
  if (idx >= 0) visible = visible.slice(0, idx);
  return { reasoning, content: visible, summary };
}

// 工具调用结果对象格式化（提取 command/output/success 等关键字段）
function formatResultObj(obj: unknown): string {
  if (obj && typeof obj === "object") {
    const o = obj as Record<string, unknown>;
    const parts: string[] = [];
    if (o.command) parts.push(`命令: ${o.command}`);
    if (o.output) parts.push(`输出:\n${o.output}`);
    if (o.success === false) parts.push("状态: 失败");
    else if (o.success === true) parts.push("状态: 成功");
    if (parts.length) return parts.join("\n");
  }
  return JSON.stringify(obj, null, 2);
}

// 清洗工具结果：后端可能返回 Rust Debug 格式
// Text(Text { text: "<json 字符串>", additional_params: None })，解析出内层 JSON
function cleanToolResult(raw: string): string {
  if (!raw) return raw;
  const m = raw.match(/text:\s*"((?:[^"\\]|\\.)*)"\s*,\s*additional_params:/);
  if (m) {
    try {
      const unescaped = JSON.parse(`"${m[1]}"`);
      if (typeof unescaped === "string") {
        try {
          return formatResultObj(JSON.parse(unescaped));
        } catch {
          return unescaped;
        }
      }
      return formatResultObj(unescaped);
    } catch {
      /* fall through */
    }
  }
  try {
    return formatResultObj(JSON.parse(raw));
  } catch {
    return raw;
  }
}

// ===== 子代理事件透出辅助（设计文档 6.2）=====

/** 批量派发工具名（与后端 tools.rs 常量一致） */
const BATCH_DISPATCH_TOOL_NAME = "batchDispatchSubAgents";
/** 动态计划派发工具名 */
const DYNAMIC_PLAN_TOOL_NAME = "dynamicPlanDispatch";

/** 子分组查找键：(dispatchId, taskId) */
function subGroupKey(dispatchId?: string, taskId?: string): string {
  return `${dispatchId ?? ""}|${taskId ?? ""}`;
}

/** 由派发工具名推断派发模式（sub_agent_start 的 agent_name 即派发工具名） */
function dispatchModeOf(toolName: string): "single" | "batch" | "plan" {
  if (toolName === BATCH_DISPATCH_TOOL_NAME) return "batch";
  if (toolName === DYNAMIC_PLAN_TOOL_NAME) return "plan";
  return "single";
}

/**
 * 按 (dispatchId, taskId) 精确匹配子代理分组头；
 * 嵌套派发兜底：精确匹配失败时，按事件的 parent_agent_name 挂靠同名子分组。
 */
function findSubGroup(
  calls: ToolCallRecord[],
  chunk: StreamChunk
): ToolCallRecord | undefined {
  const key = subGroupKey(chunk.dispatch_id, chunk.task_id);
  let fallback: ToolCallRecord | undefined;
  for (const c of calls) {
    if (c.subKind !== "group") continue;
    if (subGroupKey(c.dispatchId, c.taskId) === key) return c;
    if (
      !fallback &&
      chunk.parent_agent_name &&
      c.toolName === chunk.parent_agent_name
    ) {
      fallback = c;
    }
  }
  return fallback;
}

/**
 * 把一条根级工具结果合并进消息的工具卡数组（流式与历史渲染共用）。
 *
 * 统一语义（历史版 mergeToolResult 为骨架 + 流式版 sub 过滤融合）：
 *  1. 正序匹配第一个 calling 同名根卡（排除 sub，防止根结果误配到
 *     顶层孤儿子卡 / calling 态子分组头——流式版修过的 bug，历史版缺失）；
 *  2. 兜底：派发卡的 result 晚于 sub_agent_complete 到达/落库
 *     （卡已置 done/failed 不再 calling），其汇总已由生命周期事件
 *     写入 → 吞掉，避免重复建卡；
 *  3. 无匹配卡片时，单独渲染一张已完成的根工具卡。
 * 入参 result 为原始串（Rust Debug 格式），统一在此 cleanToolResult 清洗。
 */
function mergeRootToolResult(
  calls: ToolCallRecord[],
  toolName: string,
  result: string
): ToolCallRecord[] {
  const cleaned = cleanToolResult(result);
  const idx = calls.findIndex(
    (c) =>
      c.status === "calling" && c.toolName === toolName && c.agentKind !== "sub"
  );
  if (idx >= 0) {
    const next = [...calls];
    next[idx] = { ...next[idx], status: "done", result: cleaned };
    return next;
  }
  if (calls.some((c) => c.isDispatch && c.toolName === toolName)) {
    return calls;
  }
  return [
    ...calls,
    {
      id: uid(),
      toolName,
      toolArgs: "",
      status: "done",
      result: cleaned,
      agentKind: "root",
    },
  ];
}

/**
 * 把一条 sink 事件应用到消息的工具卡/正文状态上。
 *
 * SSE 实时流与历史 trace 回放共用（历史接口返回的 `role = trace` 行，
 * content 即后端 AgentEvent 的 JSON，字段与 StreamChunk 同构）。
 */
function applySinkEvent(m: ChatMessage, chunk: StreamChunk): ChatMessage {
  // 子代理透出事件（agent_kind === "sub"）单独处理，不进正文
  const isSub = chunk.agent_kind === "sub";
  switch (chunk.kind) {
    case "step_start": {
      if (!isSub) {
        // 根 agent：标记「正在启动…」状态
        return { ...m, stepStarted: true };
      }
      // upsert 子分组头（(dispatchId, taskId) 键）：
      // agent 名 + input 任务描述 + 运行态
      const calls = [...(m.toolCalls ?? [])];
      let group = findSubGroup(calls, chunk);
      if (!group) {
        group = {
          id: uid(),
          toolName: chunk.agent_name ?? "sub-agent",
          toolArgs: "",
          status: "calling",
          agentKind: "sub",
          dispatchId: chunk.dispatch_id,
          taskId: chunk.task_id,
          task: chunk.input,
          subKind: "group",
          children: [],
        };
        calls.push(group);
      } else if (chunk.input && !group.task) {
        // 拷贝 group 替换槽位，不原地 mutate（保持 updater 纯函数）
        calls[calls.indexOf(group)] = { ...group, task: chunk.input };
      }
      return { ...m, toolCalls: calls };
    }
    case "tool_call": {
      // 展示一个工具调用卡片：🔧
      const toolName = chunk.tool_name ?? "tool";
      const toolArgs = chunk.tool_args ?? "";
      const calls = [...(m.toolCalls ?? [])];
      if (isSub) {
        // 子代理工具卡：挂到对应子分组 children 下（无分组则平铺兜底）
        const card: ToolCallRecord = {
          id: uid(),
          toolName,
          toolArgs,
          status: "calling",
          agentKind: "sub",
          dispatchId: chunk.dispatch_id,
          taskId: chunk.task_id,
          subKind: "tool",
        };
        const group = findSubGroup(calls, chunk);
        if (group) {
          // 拷贝 group 后替换数组槽位，保持 updater 纯函数：
          // StrictMode（dev）下 updater 被双调用，原地 mutate 共享 group
          // 会让第一次的副作用污染第二次的输入，导致同一工具卡追加两次
          const gIdx = calls.indexOf(group);
          calls[gIdx] = { ...group, children: [...(group.children ?? []), card] };
        } else {
          calls.push(card);
        }
      } else {
        calls.push({
          id: uid(),
          toolName,
          toolArgs,
          status: "calling",
          agentKind: "root",
        } as ToolCallRecord);
      }
      return { ...m, toolCalls: calls };
    }
    case "tool_result": {
      // 工具卡片变绿/灰，折叠显示结果摘要（清洗 Rust Debug 格式）
      const toolName = chunk.tool_name ?? "tool";
      const result = cleanToolResult(chunk.content ?? "");
      const calls = [...(m.toolCalls ?? [])];
      if (isSub) {
        // 按 (dispatchId, taskId, toolName) 匹配最后一个 calling 子卡
        const group = findSubGroup(calls, chunk);
        const cards = group?.children ?? [];
        let idx = -1;
        for (let i = cards.length - 1; i >= 0; i--) {
          if (cards[i].status === "calling" && cards[i].toolName === toolName) {
            idx = i;
            break;
          }
        }
        if (idx >= 0 && group) {
          const next = [...cards];
          next[idx] = { ...next[idx], status: "done", result };
          // 同 tool_call：拷贝 group 替换槽位，不原地 mutate（保持 updater 纯函数）
          calls[calls.indexOf(group)] = { ...group, children: next };
        }
        // 子卡必先于 result 到达，匹配不到时静默丢弃
      } else {
        // 根：与历史 tool 行共用合并逻辑（sub 过滤 / 派发卡吞掉 / 建卡兜底；
        // cleanToolResult 清洗收敛到公共函数内，入参传原始串）
        return {
          ...m,
          toolCalls: mergeRootToolResult(calls, toolName, chunk.content ?? ""),
        };
      }
      return { ...m, toolCalls: calls };
    }
    case "sub_agent_start": {
      // 派发卡打标：找最后一个 calling 根卡（toolName = 派发工具名）
      const calls = [...(m.toolCalls ?? [])];
      let idx = -1;
      for (let i = calls.length - 1; i >= 0; i--) {
        if (
          calls[i].status === "calling" &&
          calls[i].agentKind !== "sub" &&
          calls[i].toolName === (chunk.agent_name ?? "")
        ) {
          idx = i;
          break;
        }
      }
      if (idx >= 0) {
        // 解析 input 任务清单 [{id, agent, task}] 得任务数
        let taskCount: number | undefined;
        try {
          const list = JSON.parse(chunk.input ?? "[]");
          if (Array.isArray(list)) taskCount = list.length;
        } catch {
          /* 任务清单缺失/不可解析时不展示任务数 */
        }
        calls[idx] = {
          ...calls[idx],
          isDispatch: true,
          dispatchId: chunk.dispatch_id,
          dispatchMode: dispatchModeOf(chunk.agent_name ?? ""),
          ...(taskCount !== undefined ? { taskCount } : {}),
        };
      }
      return { ...m, toolCalls: calls };
    }
    case "sub_agent_complete": {
      // 派发卡置完成，展示 output 汇总（按 dispatchId 精确匹配）
      const calls = [...(m.toolCalls ?? [])];
      const idx = calls.findIndex(
        (c) => c.isDispatch && c.dispatchId === chunk.dispatch_id
      );
      if (idx >= 0) {
        const failed = Boolean(chunk.error);
        calls[idx] = {
          ...calls[idx],
          status: failed ? "failed" : "done",
          ...(chunk.output ? { output: chunk.output } : {}),
          ...(chunk.error ? { result: chunk.error } : {}),
        };
      }
      return { ...m, toolCalls: calls };
    }
    case "step_complete": {
      if (!isSub) return m;
      // 子分组头置完成，存 output；并做运行态联动：
      // 同派发下全部子分组结束 → 父派发卡置完成（设计文档 6.3）
      const calls = [...(m.toolCalls ?? [])];
      const group = findSubGroup(calls, chunk);
      if (group) {
        // 拷贝 group 替换槽位，不原地 mutate（保持 updater 纯函数）
        const gIdx = calls.indexOf(group);
        calls[gIdx] = {
          ...group,
          status: "done",
          ...(chunk.output ? { output: chunk.output } : {}),
        };
        const dId = group.dispatchId;
        if (dId) {
          const subs = calls.filter(
            (c) => c.subKind === "group" && c.dispatchId === dId
          );
          const allSettled =
            subs.length > 0 &&
            subs.every((c) => c.status === "done" || c.status === "failed");
          const dIdx = calls.findIndex(
            (c) => c.isDispatch && c.dispatchId === dId
          );
          if (allSettled && dIdx >= 0 && calls[dIdx].status === "calling") {
            calls[dIdx] = {
              ...calls[dIdx],
              status: subs.some((c) => c.status === "failed")
                ? "failed"
                : "done",
            };
          }
        }
      }
      return { ...m, toolCalls: calls };
    }
    case "error": {
      if (isSub) {
        // 子分组标记失败（不设全局 errorMessage，不中断根流）
        const calls = [...(m.toolCalls ?? [])];
        const group = findSubGroup(calls, chunk);
        if (group) {
          // 拷贝 group 替换槽位，不原地 mutate（保持 updater 纯函数）
          calls[calls.indexOf(group)] = {
            ...group,
            status: "failed",
            ...(chunk.error ? { result: chunk.error } : {}),
          };
        }
        return { ...m, toolCalls: calls };
      }
      const errText =
        chunk.message ?? chunk.error ?? chunk.content ?? "发生未知错误";
      return {
        ...m,
        errorMessage: m.errorMessage
          ? `${m.errorMessage}\n${errText}`
          : errText,
      };
    }
    case "completion_call": {
      // 后台统计 token 用量（debug 面板展示；子代理消耗同样累加）
      const inT = chunk.input_tokens ?? 0;
      const outT = chunk.output_tokens ?? 0;
      return {
        ...m,
        tokenUsage: {
          inputTokens: (m.tokenUsage?.inputTokens ?? 0) + inT,
          outputTokens: (m.tokenUsage?.outputTokens ?? 0) + outT,
        },
      };
    }
    // stream_chunk sub：仅服务端开启 forward-stream-chunks 时到达，
    // 不进正文、不建卡（保持降噪）
    default:
      return m;
  }
}

/**
 * 解析后端落库时间（本地时区 "YYYY-MM-DD HH:MM:SS"）为毫秒时间戳。
 * 无法解析时返回 null，由调用方兜底。
 */
function parseDbTime(s?: string): number | null {
  if (!s) return null;
  const t = Date.parse(s.replace(" ", "T"));
  return Number.isFinite(t) ? t : null;
}

/**
 * 将会话历史记录（后端 query_session_history 返回，按时间正序）
 * 转换为前端 ChatMessage 列表，完全复刻实时流的聚合语义：
 * 一轮对话（user 行到下一个 user 行之间）只渲染一个 user 消息 +
 * 一个 assistant 消息（正文累加 + 工具卡数组 + 思考折叠卡）。
 *
 * 行处理规则：
 *  - { role: "user", content }                  → 开新轮，push 用户消息
 *  - { role: "assistant", content }             → 正文经思考分离后累加进本轮 assistant
 *  - { role: "assistant", toolName, toolArgs }  → 本轮 assistant 追加 calling 工具卡
 *  - { role: "tool", toolName, toolResult }     → 轮末合并结果（见下）
 *  - { role: "trace", content }                 → 轮末回放（AgentEvent JSON 走 applySinkEvent）
 *
 * 轮末三阶段回放（对齐实时流事件顺序，且对落库顺序鲁棒）：
 *  1. 先回放 trace 行——此时 calling 工具卡已建成且未置 done，
 *     sub_agent_start 能正确打标 isDispatch，子分组/嵌套卡按序重建；
 *  2. 再合并 tool 结果——派发卡多已被 sub_agent_complete 置 done/failed，
 *     走吞掉兜底（结果已由生命周期事件写入），与实时流 ToolResult
 *     晚于 sub_agent_complete 到达时的处理一致；
 *  3. 收尾——根级 error 事件置 status=error（红色错误条由 applySinkEvent 写入），
 *     与实时流“出错收尾”一致。
 *
 * 时间戳取各条记录的 `createdAt`（落库时间），与实时流消息头一致。
 */
function historyToMessages(items: SessionHistoryItem[]): ChatMessage[] {
  const messages: ChatMessage[] = [];
  // 当前条目的落库时间（历史渲染时间戳）：缺失时沿用上一条/加载时刻
  let itemTs = Date.now();

  // 当前轮正在聚合的 assistant 消息（与实时流同一轮一个 assistant 对应）
  let current: ChatMessage | null = null;
  // 轮内收集：trace 事件（轮末回放）与工具结果（轮末合并）
  let pendingTraces: StreamChunk[] = [];
  let pendingResults: { toolName: string; result: string }[] = [];

  const ensureCurrent = (): ChatMessage => {
    if (!current) {
      current = {
        id: uid(),
        role: "assistant",
        content: "",
        timestamp: itemTs,
        status: "done",
      };
      messages.push(current);
    }
    return current;
  };

  // 轮末闭合：trace 回放 → 工具结果合并 → 有根级错误则置 error（与实时流收尾一致）
  const flushTurn = () => {
    // 无 assistant 行的轮若含根级错误（模型调用直接失败），仍建空 assistant
    // 承载红色错误条——实时流在请求开始时即建消息，故历史回放保持一致
    if (
      !current &&
      pendingTraces.some((c) => c.agent_kind !== "sub" && c.kind === "error")
    ) {
      ensureCurrent();
    }
    if (current) {
      let m = current;
      let hadRootError = false;
      for (const chunk of pendingTraces) {
        if (chunk.agent_kind !== "sub" && chunk.kind === "error") {
          hadRootError = true;
        }
        m = applySinkEvent(m, chunk);
      }
      for (const { toolName, result } of pendingResults) {
        // 与实时流 tool_result 根分支共用合并逻辑（含 cleanToolResult 清洗）
        m = {
          ...m,
          toolCalls: mergeRootToolResult(m.toolCalls ?? [], toolName, result),
        };
      }
      if (hadRootError) m = { ...m, status: "error" };
      const idx = messages.indexOf(current);
      if (idx >= 0) messages[idx] = m;
    }
    pendingTraces = [];
    pendingResults = [];
    current = null;
  };

  for (const item of items) {
    // 每条记录刷新时间戳：assistant 消息头取本轮首条落库时间
    itemTs = parseDbTime(item.createdAt) ?? itemTs;
    if (item.role === "user") {
      // user 行 = 轮边界：闭合上一轮后开新轮
      flushTurn();
      const content = item.content ?? "";
      if (!content) continue;
      messages.push({ id: uid(), role: "user", content, timestamp: itemTs });
      continue;
    }
    if (item.role === "trace") {
      // 子代理事件回放：content 为单条 AgentEvent JSON，
      // 复用实时流的消费逻辑（applySinkEvent）重建派发卡/子分组/嵌套工具卡；
      // 收集到轮末统一回放，保证 calling 卡就绪（见 flushTurn 注释）
      let chunk: StreamChunk | null = null;
      try {
        chunk = JSON.parse(item.content ?? "null");
      } catch {
        chunk = null;
      }
      if (!chunk || !chunk.kind) continue;
      pendingTraces.push(chunk);
      continue;
    }
    if (item.role === "tool") {
      // 工具结果：收集到轮末合并（避免提前置 done 影响 sub_agent_start 打标）
      pendingResults.push({
        toolName: item.toolName ?? "",
        result: item.toolResult ?? "",
      });
      continue;
    }
    // role === "assistant"
    if (item.toolName) {
      // 工具调用行：追加 calling 卡进本轮 assistant 消息（content 通常为空）；
      // 补 agentKind=root 与流式建卡口径一致（mergeRootToolResult 依赖其过滤 sub）
      const m = ensureCurrent();
      m.toolCalls = [
        ...(m.toolCalls ?? []),
        {
          id: uid(),
          toolName: item.toolName,
          toolArgs: item.toolArgs ?? "",
          status: "calling",
          agentKind: "root",
        },
      ];
      continue;
    }
    // 纯文本行：思考分离后正文累加（与实时流 token 解析同语义）
    const raw = item.content ?? "";
    if (!raw) continue;
    const m = ensureCurrent();
    const { reasoning, content: visible, summary } = splitHistoryContent(raw);
    if (reasoning) m.reasoning = (m.reasoning ?? "") + reasoning;
    if (visible) m.content = m.content + visible;
    if (summary !== null) m.reasoningSummary = summary;
  }
  flushTurn();
  return messages;
}

function App() {
  const [connections, setConnections] = useState<SshConnection[]>([]);
  const [selectedConnectionId, setSelectedConnectionId] = useState<string | null>(
    null
  );
  // 当前已建立连接的 connectionId 列表（支持同时连接多个 SSH）
  const [connectedConnectionIds, setConnectedConnectionIds] = useState<
    string[]
  >([]);
  const [connectionsLoading, setConnectionsLoading] = useState(false);
  const [connectionsError, setConnectionsError] = useState<string | null>(null);

  const [agents, setAgents] = useState<Agent[]>([]);
  const [sessions, setSessions] = useState<ChatSession[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);

  // 历史会话面板：数据源为后端 /api/v1/query_session_list
  const [historySessions, setHistorySessions] = useState<SessionListItem[]>([]);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [historyError, setHistoryError] = useState<string | null>(null);

  // sessions 的 ref 副本，供异步流式回调中读取最新会话（避免闭包陈旧）
  const sessionsRef = useRef<ChatSession[]>(sessions);
  useEffect(() => {
    sessionsRef.current = sessions;
  }, [sessions]);

  // 当前流式对话的 AbortController，用于「停止」按钮中断请求
  const abortRef = useRef<AbortController | null>(null);
  // 是否正在流式接收 AI 回复：流式期间禁止发送新消息，发送按钮切换为红色终止按钮
  const [isStreaming, setIsStreaming] = useState(false);
  // 正在流式接收中的本地会话 ID 集合：切换会话再切换回来时，
  // 后端可能尚未落库（历史查询返回空），需跳过覆盖以保留本地最新消息
  const streamingSessionIds = useRef<Set<string>>(new Set());

  // 后端通过 UI 工具 WebSocket 下发的待选择方案（choose_request），
  // 用户确认后回传 choose_response 并从列表移除
  const [chooseRequests, setChooseRequests] = useState<ChooseRequest[]>([]);

  // 命令拦截模式（前端选择，localStorage 持久化，随 chat 请求上传）
  const [guardMode, setGuardMode] = useState<GuardMode>(() => {
    const saved = localStorage.getItem(STORAGE_GUARD_MODE_KEY);
    return saved === "confirm_all" || saved === "rules" || saved === "allow_all"
      ? saved
      : "rules";
  });

  // 命令拦截模式变更：写回 localStorage
  function handleGuardModeChange(mode: GuardMode): void {
    setGuardMode(mode);
    localStorage.setItem(STORAGE_GUARD_MODE_KEY, mode);
  }

  // 左侧区域视图：连接信息 / 服务器性能状态（localStorage 持久化）
  const [leftView, setLeftView] = useState<LeftView>(() =>
    localStorage.getItem(STORAGE_LEFT_VIEW_KEY) === "stats"
      ? "stats"
      : "connections"
  );

  useEffect(() => {
    localStorage.setItem(STORAGE_LEFT_VIEW_KEY, leftView);
  }, [leftView]);

  // 后端命令守卫命中拦截策略时下发的待审批命令
  // （command_approval_request），用户批准/拒绝后回传并从列表移除
  const [approvalRequests, setApprovalRequests] = useState<CommandApprovalRequest[]>([]);

  const [termSessions, setTermSessions] = useState<TerminalSession[]>([]);
  const [activeTermId, setActiveTermId] = useState<string | null>(null);

  // 三栏布局尺寸（左 SSH / 右 AI 对话），中间自适应
  const [panelSizes, setPanelSizes] = useState<PanelSizes>(() =>
    loadPanelSizes()
  );

  // 左右面板可见性（受自定义标题栏切换按钮控制）
  const [leftVisible, setLeftVisible] = useState<boolean>(() =>
    loadPanelVisibility().left
  );
  const [rightVisible, setRightVisible] = useState<boolean>(() =>
    loadPanelVisibility().right
  );

  // 中间区域下方文件资源管理器：高度 + 折叠状态
  const [explorerHeight, setExplorerHeight] = useState<number>(() =>
    loadExplorerHeight()
  );
  const [explorerCollapsed, setExplorerCollapsed] = useState<boolean>(() =>
    loadExplorerCollapsed()
  );
  const middleStackRef = useRef<HTMLDivElement | null>(null);

  // 开始拖拽终端 / 资源管理器之间的水平分隔条
  function startExplorerDrag(e: React.MouseEvent) {
    e.preventDefault();
    const startY = e.clientY;
    const startHeight = explorerHeight;
    const containerH = middleStackRef.current?.clientHeight ?? 600;
    const maxHeight = Math.max(
      EXPLORER_MIN_HEIGHT + 1,
      containerH - 200
    );

    function onMove(ev: MouseEvent) {
      // 向上拖动 => 资源管理器变高
      const next = Math.min(
        maxHeight,
        Math.max(EXPLORER_MIN_HEIGHT, startHeight + (startY - ev.clientY))
      );
      setExplorerHeight(next);
    }
    function onUp() {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      document.body.classList.remove("vdragging");
    }
    document.body.classList.add("vdragging");
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  }

  // 加载 SSH 连接列表
  async function loadConnectionsList() {
    setConnectionsLoading(true);
    setConnectionsError(null);
    try {
      const list = await listConnections();
      setConnections(list);
    } catch (e) {
      setConnectionsError(
        e instanceof Error ? e.message : String(e)
      );
    } finally {
      setConnectionsLoading(false);
    }
  }

  // 初始化加载
  useEffect(() => {
    void loadConnectionsList();
    // 智能体配置：优先从后端接口拉取，失败或返回空时回退本地预设
    void (async () => {
      let loaded: Agent[] = [];
      try {
        const list = await queryAiAgentConfigList();
        if (list && list.length > 0) {
          // 后端 DTO 字段 agentId/agentName/agentDesc → 前端 Agent.id/name/description
          // 后端未返回 model 字段，前端沿用默认模型名占位（保持现有 UI 不变）
          loaded = list.map((item) => ({
            id: item.agentId,
            name: item.agentName,
            description: item.agentDesc,
            model: "glm-4.6",
          }));
        }
      } catch (e) {
        // 接口异常时回退本地预设（保持应用可用）
        console.warn(
          "[agent] query_ai_agent_config_list 调用失败，回退本地预设智能体:",
          e instanceof Error ? e.message : String(e)
        );
      }
      if (loaded.length === 0) {
        // 后端返回空列表时同样回退本地预设
        console.warn(
          "[agent] query_ai_agent_config_list 返回为空，回退本地预设智能体"
        );
        loaded = listAgents();
      }
      setAgents(loaded);

      const ses = listSessions();
      // 清理旧 session 中已失效的 agentId(切换后端或 agent 改名时 localStorage 残留)
      const validIds = new Set(loaded.map((a) => a.id));
      const cleaned = ses.map((s) => {
        if (validIds.has(s.agentId)) return s;
        const fixed = { ...s, agentId: loaded[0]?.id ?? s.agentId };
        saveSession(fixed);
        return fixed;
      });
      setSessions(cleaned);
      if (loaded.length > 0 && ses.length === 0) {
        const fresh: ChatSession = {
          id: uid(),
          title: "新对话",
          agentId: loaded[0].id,
          messages: [],
          createdAt: Date.now(),
          updatedAt: Date.now(),
        };
        saveSession(fresh);
        setSessions([fresh]);
        setActiveSessionId(fresh.id);
      } else if (ses.length > 0) {
        setActiveSessionId(ses[0].id);
      }
    })();
  }, []);

  // 持久化面板尺寸
  useEffect(() => {
    localStorage.setItem(STORAGE_PANEL_KEY, JSON.stringify(panelSizes));
  }, [panelSizes]);

  // 持久化面板可见性
  useEffect(() => {
    localStorage.setItem(
      STORAGE_PANEL_VIS_KEY,
      JSON.stringify({ left: leftVisible, right: rightVisible })
    );
  }, [leftVisible, rightVisible]);

  // 持久化资源管理器高度 / 折叠状态
  useEffect(() => {
    localStorage.setItem(
      STORAGE_EXPLORER_HEIGHT_KEY,
      String(Math.round(explorerHeight))
    );
  }, [explorerHeight]);

  useEffect(() => {
    localStorage.setItem(
      STORAGE_EXPLORER_COLLAPSED_KEY,
      explorerCollapsed ? "1" : "0"
    );
  }, [explorerCollapsed]);

  // ===== SSH 连接 CRUD（接入后端 API）=====
  async function handleSaveConnection(
    payload: SshConnectionPayload,
    isEdit: boolean
  ) {
    const saved = isEdit
      ? await updateConnection(payload)
      : await createConnection(payload);
    // 重新拉取列表以保证与后端一致
    const refreshed = await listConnections();
    setConnections(refreshed);
    setSelectedConnectionId(saved.connectionId);
  }

  async function handleDeleteConnection(id: string) {
    try {
      await deleteConnection(id);
      const refreshed = await listConnections();
      setConnections(refreshed);
      if (selectedConnectionId === id) setSelectedConnectionId(null);
    if (connectedConnectionIds.includes(id)) {
      setConnectedConnectionIds((prev) => prev.filter((cid) => cid !== id));
      setTermSessions((prev) => prev.filter((s) => s.serverId !== id));
    }
      setConnectionsError(null);
    } catch (e) {
      setConnectionsError(e instanceof Error ? e.message : String(e));
    }
  }

  // ===== SSH 连接 / 断开 命令操作 =====
  async function handleConnectConnection(id: string) {
    const conn = connections.find((c) => c.connectionId === id);
    if (!conn) return;
    try {
      await connectConnection(id);
      // 打开后端终端会话，获取 sessionId 与首屏输出
      const termResp = await openTerminal({ connectionId: id });
      const session: TerminalSession = {
        id: uid(),
        serverId: conn.connectionId,
        serverName: conn.connectionName,
        connected: true,
        sessionId: termResp.sessionId,
        initialOutput: termResp.initialOutput,
      };
      setTermSessions((prev) => {
        const without = prev.filter((s) => s.serverId !== id);
        return [...without, session];
      });
      setActiveTermId(session.id);
      // 多连接场景：将已连接的 ID 累加进列表，不去除其它连接
      setConnectedConnectionIds((prev) =>
        prev.includes(id) ? prev : [...prev, id]
      );
      setConnectionsError(null);
    } catch (e) {
      setConnectionsError(e instanceof Error ? e.message : String(e));
    }
  }

  async function handleDisconnectConnection(id: string) {
    // 先关闭该连接下的所有终端会话，再断开 SSH 连接
    const toClose = termSessions.filter((s) => s.serverId === id);
    await Promise.all(
      toClose.map((s) =>
        s.sessionId
          ? closeTerminal(s.sessionId).catch(() => {})
          : Promise.resolve()
      )
    );
    try {
      await disconnectConnection(id);
    } catch (e) {
      setConnectionsError(e instanceof Error ? e.message : String(e));
      return;
    }
    let next: TerminalSession[] = [];
    setTermSessions((prev) => {
      next = prev.filter((s) => s.serverId !== id);
      if (activeTermId && !next.some((s) => s.id === activeTermId)) {
        setActiveTermId(
          next.length > 0 ? next[next.length - 1].id : null
        );
      }
      return next;
    });
    if (connectedConnectionIds.includes(id)) {
      setConnectedConnectionIds((prev) => prev.filter((cid) => cid !== id));
    }
  }

  async function handleCloseTerm(id: string) {
    const closed = termSessions.find((s) => s.id === id);
    if (closed?.sessionId) {
      try {
        await closeTerminal(closed.sessionId);
      } catch {
        /* 忽略关闭错误 */
      }
    }
    // 注意：关闭终端会话不等于断开 SSH 连接，保留 connectedConnectionIds，
    // 用户可通过"打开终端"按钮重新打开终端会话。
    let next: TerminalSession[] = [];
    setTermSessions((prev) => {
      next = prev.filter((s) => s.id !== id);
      if (activeTermId === id) {
        setActiveTermId(next.length > 0 ? next[next.length - 1].id : null);
      }
      return next;
    });
  }

  // ===== 打开/重新打开终端会话 =====
  // 已连接则只调用 openTerminal（不重复建立 SSH 连接），未连接则走完整连接流程
  // 单连接单终端：若该连接已有终端会话，则仅激活已有终端，不再新开
  async function handleOpenTerminal(id: string) {
    const conn = connections.find((c) => c.connectionId === id);
    if (!conn) return;
    const existing = termSessions.find((s) => s.serverId === id);
    if (existing) {
      setActiveTermId(existing.id);
      return;
    }
    const alreadyConnected = connectedConnectionIds.includes(id);
    try {
      if (!alreadyConnected) {
        await connectConnection(id);
        setConnectedConnectionIds((prev) =>
          prev.includes(id) ? prev : [...prev, id]
        );
      }
      // 打开后端终端会话，获取 sessionId 与首屏输出
      const termResp = await openTerminal({ connectionId: id });
      const session: TerminalSession = {
        id: uid(),
        serverId: conn.connectionId,
        serverName: conn.connectionName,
        connected: true,
        sessionId: termResp.sessionId,
        initialOutput: termResp.initialOutput,
      };
      setTermSessions((prev) => [...prev, session]);
      setActiveTermId(session.id);
      setConnectionsError(null);
    } catch (e) {
      setConnectionsError(e instanceof Error ? e.message : String(e));
    }
  }

  // ===== 对话会话管理 =====
  // 拉取后端会话列表（历史会话面板打开时调用）
  async function loadHistorySessions() {
    setHistoryLoading(true);
    setHistoryError(null);
    try {
      const list = await querySessionList(DEFAULT_USER_ID);
      setHistorySessions(list ?? []);
    } catch (e) {
      setHistoryError(e instanceof Error ? e.message : String(e));
      setHistorySessions([]);
    } finally {
      setHistoryLoading(false);
    }
  }

  /**
   * 打开历史会话：调用 /api/v1/query_session_history 拉取该会话的后端历史消息，
   * 转换为前端消息结构后渲染到聊天区域。
   * - 本地已有对应 backendSessionId 的会话时，复用并刷新其消息
   * - 否则新建本地会话并缓存 backendSessionId（后续发送消息自动续接该后端会话）
   * - 本地会话正在流式对话中时跳过历史查询，仅激活本地会话保留最新消息
   *   （流式期间后端未落库，历史查询返回空会把本轮对话清空）
   */
  async function handleOpenHistorySession(item: SessionListItem) {
    setHistoryLoading(true);
    setHistoryError(null);
    try {
      const existing = sessionsRef.current.find(
        (s) => s.backendSessionId === item.sessionId
      );
      // 该本地会话正在流式对话中：后端尚未落库，历史查询会返回空。
      // 直接激活本地会话，保留本地最新消息，避免本轮对话被清空
      if (existing && streamingSessionIds.current.has(existing.id)) {
        setActiveSessionId(existing.id);
        return;
      }
      const history = await querySessionHistory(item.sessionId);
      const messages = historyToMessages(history);
      if (existing) {
        // 后端历史为空但本地有消息时保留本地消息（兜底防切换竞态清空会话）
        const nextMessages =
          messages.length === 0 && existing.messages.length > 0
            ? existing.messages
            : messages;
        const updated: ChatSession = {
          ...existing,
          title: item.title || existing.title,
          messages: nextMessages,
          updatedAt: Date.now(),
        };
        saveSession(updated);
        setSessions((prev) =>
          prev.map((s) => (s.id === updated.id ? updated : s))
        );
        setActiveSessionId(updated.id);
      } else {
        const loaded: ChatSession = {
          id: uid(),
          title: item.title || "新对话",
          agentId: item.agentId || agents[0]?.id || "",
          backendSessionId: item.sessionId,
          messages,
          createdAt: Date.now(),
          updatedAt: Date.now(),
        };
        saveSession(loaded);
        setSessions((prev) => [loaded, ...prev]);
        setActiveSessionId(loaded.id);
      }
    } catch (e) {
      setHistoryError(e instanceof Error ? e.message : String(e));
    } finally {
      setHistoryLoading(false);
    }
  }

  function handleNewSession() {
    if (agents.length === 0) return;
    const fresh: ChatSession = {
      id: uid(),
      title: "新对话",
      agentId: agents[0].id,
      messages: [],
      createdAt: Date.now(),
      updatedAt: Date.now(),
    };
    saveSession(fresh);
    setSessions((prev) => [fresh, ...prev]);
    setActiveSessionId(fresh.id);
  }

  /**
   * 用户发送消息入口：
   * 1. 将用户消息追加到当前会话（同时按首条用户消息更新会话标题）
   * 2. 触发后端流式对话：若当前会话尚无 backendSessionId，
   *    则自动调用 /api/v1/create_session 创建，并缓存到会话上
   * 3. 流式接收 AI 回复，逐段更新 assistant 消息内容
   *
   * 注意：本函数只接收"用户消息"。AI 回复由 streamAssistantReply 内部追加并更新。
   */
  function handleSendMessage(sessionId: string, message: ChatMessage) {
    if (message.role !== "user") return;
    // 防御性兜底：UI 层应已拦截，但若直接调用本函数而无激活终端，直接拒绝
    if (!activeTerminalSessionId) return;

    setSessions((prev) => {
      const next = prev.map((s) => {
        if (s.id !== sessionId) return s;
        const updated: ChatSession = {
          ...s,
          messages: [...s.messages, message],
          updatedAt: Date.now(),
          title:
            s.messages.length === 0 && message.role === "user"
              ? message.content.slice(0, 24)
              : s.title,
        };
        saveSession(updated);
        return updated;
      });
      return next;
    });

    // 异步触发流式 AI 回复（不阻塞 UI），携带当前激活终端 sessionId
    void streamAssistantReply(
      sessionId,
      message.content,
      activeTerminalSessionId
    );
  }

  /**
   * 调用后端流式对话接口并逐段渲染 AI 回复。
   * - 首次发送：先调用 createChatSession 获取真实 sessionId，并缓存到会话
   * - 后续发送：复用缓存的 sessionId 直接 chat_stream
   * - 出错时将 assistant 消息标记为 error，并在内容为空时展示错误文本
   *
   * @param sessionId        前端 ChatSession ID
   * @param userText         用户输入文本
   * @param terminalSessionId 当前激活的终端会话 ID（由 /terminal/open 返回），
   *                          作为 terminalSessionId 字段传给 chat_stream
   */
  async function streamAssistantReply(
    sessionId: string,
    userText: string,
    terminalSessionId: string
  ): Promise<void> {
    const session = sessionsRef.current.find((s) => s.id === sessionId);
    if (!session) return;
    const agentId = session.agentId;

    // 先插入一条 pending 的空 assistant 消息，随后逐段填充
    const assistantMsg: ChatMessage = {
      id: uid(),
      role: "assistant",
      content: "",
      timestamp: Date.now(),
      agentId,
      status: "pending",
    };
    setSessions((prev) =>
      prev.map((s) => {
        if (s.id !== sessionId) return s;
        const updated: ChatSession = {
          ...s,
          messages: [...s.messages, assistantMsg],
          updatedAt: Date.now(),
        };
        saveSession(updated);
        return updated;
      })
    );

    // 标记进入流式接收状态：发送按钮切换为红色终止按钮，禁止发送新消息
    setIsStreaming(true);
    streamingSessionIds.current.add(sessionId);
    try {
      // 1. 首次发送：自动创建后端会话
      let backendSessionId = session.backendSessionId;
      if (!backendSessionId) {
        const resp = await createChatSession({
          agentId,
          userId: DEFAULT_USER_ID,
        });
        backendSessionId = resp.sessionId;
        setSessions((prev) =>
          prev.map((s) => {
            if (s.id !== sessionId) return s;
            const updated: ChatSession = {
              ...s,
              backendSessionId,
              updatedAt: Date.now(),
            };
            saveSession(updated);
            return updated;
          })
        );
      }

      // 2. 流式接收 AI 回复（携带 terminalSessionId 供后端关联终端上下文）
      // 后端以标准 SSE 流式返回，按 event 分发：
      //  - token: 累积 content，打字机追加到 assistant 消息（复用 MD 渲染）
      //  - sink/step_start: 标记「正在启动…」状态
      //  - sink/tool_call: 追加工具调用卡片（调用中）
      //  - sink/tool_result: 工具卡片变绿/灰，折叠显示结果摘要
      //  - sink/completion_call: 累加 token 用量（debug）
      //  - done: 标记完成（token 已累积为完整 Markdown）
      //  - error: 红色错误提示，标记本次回复出错
      const ac = new AbortController();
      abortRef.current = ac;

      // 更新当前 assistant 消息的工具方法，避免重复 setSessions/saveSession 模板
      const updateMsg = (updater: (m: ChatMessage) => ChatMessage): void => {
        setSessions((prev) =>
          prev.map((s) => {
            if (s.id !== sessionId) return s;
            const updated: ChatSession = {
              ...s,
              messages: s.messages.map((m) =>
                m.id === assistantMsg.id ? updater(m) : m
              ),
              updatedAt: Date.now(),
            };
            saveSession(updated);
            return updated;
          })
        );
      };

      let hadError = false;
      // token 解析模式（跨 token 保持）：初始为可见，
      // 遇 [reasoning-delta] / 裸 [reasoning] 切思考态
      let tokenMode: "reasoning" | "visible" = "visible";
      await chatStream(
        {
          agentId,
          userId: DEFAULT_USER_ID,
          sessionId: backendSessionId,
          message: userText,
          terminalSessionId,
          guardMode,
        },
        (chunk: StreamChunk) => {
          switch (chunk.event) {
            case "token": {
              // 解析 [reasoning-delta] / 裸 [reasoning] / [reasoning]Summary 标记，
              // 与后端 strip_reasoning_segments 同口径：思考段累积进 reasoning
              // （流式实时渲染「思考过程」卡），可见输出累积为正文（打字机，复用 MD 渲染）
              const raw = chunk.content ?? "";
              if (!raw) break;
              const { reasoning, content: visible, summary, mode: newMode } =
                routeTokenContent(raw, tokenMode);
              tokenMode = newMode;
              if (!reasoning && !visible && summary === null) break;
              updateMsg((m) => ({
                ...m,
                content: m.content + visible,
                ...(reasoning ? { reasoning: (m.reasoning ?? "") + reasoning } : {}),
                ...(summary !== null ? { reasoningSummary: summary } : {}),
              }));
              break;
            }
            case "sink": {
              // 事件消费逻辑统一收敛到 applySinkEvent（与历史 trace 回放共用）
              if (chunk.agent_kind !== "sub" && chunk.kind === "error") {
                hadError = true;
              }
              updateMsg((m) => applySinkEvent(m, chunk));
              break;
            }
            case "done": {
              // 标记对话完成：以 final_output 为权威完整回答（无思考标记）；
              // 若无 final_output，则兜底清洗累积内容中残留的思考标记
              const finalText = chunk.final_output;
              updateMsg((m) => ({
                ...m,
                content: finalText
                  ? finalText
                  : stripReasoningMarkers(m.content),
              }));
              break;
            }
            case "error": {
              // 红色错误提示 + 停止按钮
              hadError = true;
              const errText =
                chunk.message ?? chunk.error ?? chunk.content ?? "发生未知错误";
              updateMsg((m) => ({
                ...m,
                errorMessage: m.errorMessage
                  ? `${m.errorMessage}\n${errText}`
                  : errText,
              }));
              break;
            }
            default:
              break;
          }
        },
        ac.signal
      );

      abortRef.current = null;

      // 3. 流式结束：根据是否中途出错标记为 done / error
      setSessions((prev) =>
        prev.map((s) => {
          if (s.id !== sessionId) return s;
          const updated: ChatSession = {
            ...s,
            messages: s.messages.map((m) =>
              m.id === assistantMsg.id
                ? {
                    ...m,
                    status: hadError ? ("error" as const) : ("done" as const),
                  }
                : m
            ),
            updatedAt: Date.now(),
          };
          saveSession(updated);
          return updated;
        })
      );
    } catch (e) {
      // 用户主动「停止」：不作为错误处理，按完成结束
      const aborted =
        e instanceof Error &&
        (e.name === "AbortError" || /aborted/i.test(e.message));
      const errMsg = e instanceof Error ? e.message : String(e);
      setSessions((prev) =>
        prev.map((s) => {
          if (s.id !== sessionId) return s;
          const updated: ChatSession = {
            ...s,
            messages: s.messages.map((m) =>
              m.id === assistantMsg.id
                ? aborted
                  ? { ...m, status: "done" as const }
                  : {
                      ...m,
                      errorMessage: m.errorMessage ?? `请求失败：${errMsg}`,
                      status: "error" as const,
                    }
                : m
            ),
            updatedAt: Date.now(),
          };
          saveSession(updated);
          return updated;
        })
      );
    } finally {
      abortRef.current = null;
      streamingSessionIds.current.delete(sessionId);
      setIsStreaming(false);
    }
  }

  // 停止当前流式对话（由 error 提示区的「停止」按钮触发）
  function stopStream(): void {
    abortRef.current?.abort();
    abortRef.current = null;
  }

  // ===== UI 工具 WebSocket（选方案 choose_request / choose_response）=====
  // 当前激活会话的后端 sessionId：作为 WS 连接的 sessionId 参数
  const activeBackendSessionId = useMemo(
    () =>
      sessions.find((s) => s.id === activeSessionId)?.backendSessionId ?? null,
    [sessions, activeSessionId]
  );

  // 为当前激活会话建立连接；切换会话时断开旧连接并清空上一会话待选方案
  useEffect(() => {
    if (activeBackendSessionId) {
      uiToolSocket.connect(activeBackendSessionId, DEFAULT_USER_ID);
    }
    setChooseRequests([]);
    setApprovalRequests([]);
    return () => uiToolSocket.disconnect();
  }, [activeBackendSessionId]);

  // 订阅后端下发的 choose_request（去重后加入待选列表）
  useEffect(() => {
    const handler = (req: ChooseRequest) => {
      setChooseRequests((prev) =>
        prev.some((r) => r.taskId === req.taskId) ? prev : [...prev, req]
      );
    };
    uiToolSocket.onChoose(handler);
    return () => uiToolSocket.offChoose(handler);
  }, []);

  // 订阅后端下发的 command_approval_request（去重后加入待审批列表）
  useEffect(() => {
    const handler = (req: CommandApprovalRequest) => {
      setApprovalRequests((prev) =>
        prev.some((r) => r.taskId === req.taskId) ? prev : [...prev, req]
      );
    };
    uiToolSocket.onApproval(handler);
    return () => uiToolSocket.offApproval(handler);
  }, []);

  // 用户确认方案：回传 choose_response，成功发送后移除该待选项
  function handleChooseResponse(
    taskId: string,
    selectedIndex: number,
    customInput?: string
  ): void {
    const sent = uiToolSocket.sendChooseResponse({
      type: "choose_response",
      taskId,
      selectedIndex,
      customInput,
    });
    if (sent) {
      setChooseRequests((prev) => prev.filter((r) => r.taskId !== taskId));
    }
  }

  // 用户命令审批：回传 command_approval_response，成功发送后移除该待审批项
  function handleApprovalResponse(taskId: string, approved: boolean): void {
    const sent = uiToolSocket.sendApprovalResponse({
      type: "command_approval_response",
      taskId,
      approved,
    });
    if (sent) {
      setApprovalRequests((prev) => prev.filter((r) => r.taskId !== taskId));
    }
  }

  function handleSwitchAgent(sessionId: string, agentId: string) {
    setSessions((prev) => {
      const next = prev.map((s) => {
        if (s.id !== sessionId) return s;
        const updated: ChatSession = {
          ...s,
          agentId,
          // 切换 agent 时清空后端会话 ID,下次发消息会为新 agent 重新创建后端会话
          backendSessionId: undefined,
          updatedAt: Date.now(),
        };
        saveSession(updated);
        return updated;
      });
      return next;
    });
  }

  const currentAgent = useMemo(
    () =>
      agents.find(
        (a) =>
          a.id ===
          sessions.find((s) => s.id === activeSessionId)?.agentId
      ) ?? agents[0],
    [agents, sessions, activeSessionId]
  );

  // 当前激活终端对应的连接（用于状态栏显示），无激活终端时取第一个已连接
  const activeConnection = useMemo(() => {
    const activeTerm = termSessions.find((s) => s.id === activeTermId);
    if (activeTerm) {
      return (
        connections.find((c) => c.connectionId === activeTerm.serverId) ?? null
      );
    }
    if (connectedConnectionIds.length > 0) {
      return (
        connections.find((c) =>
          connectedConnectionIds.includes(c.connectionId)
        ) ?? null
      );
    }
    return null;
  }, [connections, termSessions, activeTermId, connectedConnectionIds]);

  // 文件资源管理器跟随当前激活终端的连接；无激活终端时回退到首个已连接连接
  const explorerConnectionId = useMemo(() => {
    const activeTerm = termSessions.find((s) => s.id === activeTermId);
    if (activeTerm) return activeTerm.serverId;
    return connectedConnectionIds[0] ?? null;
  }, [termSessions, activeTermId, connectedConnectionIds]);

  // 服务器性能状态面板采集目标：与文件资源管理器同口径
  // （优先当前激活终端的连接，回退首个已连接连接）
  const statsConnectionId = explorerConnectionId;

  // 当前激活终端的后端 sessionId（由 /terminal/open 返回），
  // 作为 terminalSessionId 字段传给 chat_stream；无激活终端时为 null
  const activeTerminalSessionId = useMemo(() => {
    const activeTerm = termSessions.find((s) => s.id === activeTermId);
    return activeTerm?.sessionId ?? null;
  }, [termSessions, activeTermId]);

  // 已有终端会话的 connectionId 列表（用于禁用"打开终端"按钮，避免多开）
  const termServerIds = useMemo(
    () => Array.from(new Set(termSessions.map((s) => s.serverId))),
    [termSessions]
  );

  return (
    <div className={styles.appRoot}>
      <TitleBar
        leftVisible={leftVisible}
        rightVisible={rightVisible}
        onToggleLeft={() => setLeftVisible((v) => !v)}
        onToggleRight={() => setRightVisible((v) => !v)}
      />
      <SplitView
        sizes={panelSizes}
        minLeft={200}
        maxLeft={520}
        minRight={280}
        maxRight={640}
        onChange={setPanelSizes}
        leftVisible={leftVisible}
        rightVisible={rightVisible}
        left={
          <div className={styles.leftArea}>
            <LeftRail view={leftView} onChange={setLeftView} />
            {leftView === "stats" ? (
              <ServerStatsPanel
                connectionId={statsConnectionId}
                connectionName={activeConnection?.connectionName ?? null}
              />
            ) : (
              <SshPanel
                connections={connections}
                selectedId={selectedConnectionId}
                connectedIds={connectedConnectionIds}
                terminalServerIds={termServerIds}
                loading={connectionsLoading}
                error={connectionsError}
                onSelect={setSelectedConnectionId}
                onConnect={handleConnectConnection}
                onOpenTerminal={handleOpenTerminal}
                onDisconnect={handleDisconnectConnection}
                onSave={handleSaveConnection}
                onDelete={handleDeleteConnection}
                onRefresh={() => void loadConnectionsList()}
              />
            )}
          </div>
        }
        middle={
          <div className={styles.middleStack} ref={middleStackRef}>
            <div className={styles.middleTerminal}>
              <TerminalPanel
                sessions={termSessions}
                activeId={activeTermId}
                onSelect={setActiveTermId}
                onClose={handleCloseTerm}
              />
            </div>
            {explorerCollapsed ? (
              <button
                className={styles.explorerReopen}
                onClick={() => setExplorerCollapsed(false)}
                title="展开文件资源管理器"
              >
                文件资源管理器
              </button>
            ) : (
              <>
                <div
                  className={styles.vsash}
                  onMouseDown={startExplorerDrag}
                  title="拖拽调整高度"
                />
                <div
                  className={styles.middleExplorer}
                  style={{ height: explorerHeight }}
                >
                  <FileExplorerPanel
                    connectionId={explorerConnectionId}
                    connectionName={activeConnection?.connectionName}
                    collapsed={explorerCollapsed}
                    onToggleCollapse={() => setExplorerCollapsed(true)}
                  />
                </div>
              </>
            )}
          </div>
        }
        right={
          <AIChat
            agents={agents}
            sessions={sessions}
            activeSessionId={activeSessionId}
            activeTerminalSessionId={activeTerminalSessionId}
            isStreaming={isStreaming}
            historySessions={historySessions}
            historyLoading={historyLoading}
            historyError={historyError}
            onNewSession={handleNewSession}
            onSendMessage={handleSendMessage}
            onSwitchAgent={handleSwitchAgent}
            onStopStream={stopStream}
            onRefreshHistory={() => void loadHistorySessions()}
            onOpenHistorySession={(item) =>
              void handleOpenHistorySession(item)
            }
            chooseRequests={chooseRequests}
            onChooseResponse={handleChooseResponse}
            guardMode={guardMode}
            onGuardModeChange={handleGuardModeChange}
            approvalRequests={approvalRequests}
            onApprovalResponse={handleApprovalResponse}
          />
        }
      />
      <StatusBar
        connectedServer={activeConnection?.connectionName}
        agentName={currentAgent?.name}
        termCount={termSessions.length}
        connectedCount={connectedConnectionIds.length}
      />
    </div>
  );
}

function loadPanelSizes(): PanelSizes {
  const raw = localStorage.getItem(STORAGE_PANEL_KEY);
  if (raw) {
    try {
      const parsed = JSON.parse(raw) as Partial<PanelSizes>;
      if (typeof parsed.left === "number" && typeof parsed.right === "number") {
        return { left: parsed.left, right: parsed.right };
      }
    } catch {
      /* 忽略损坏数据 */
    }
  }
  return { left: 280, right: 360 };
}

function loadPanelVisibility(): { left: boolean; right: boolean } {
  const raw = localStorage.getItem(STORAGE_PANEL_VIS_KEY);
  if (raw) {
    try {
      const parsed = JSON.parse(raw) as {
        left?: boolean;
        right?: boolean;
      };
      return {
        left: parsed.left !== false,
        right: parsed.right !== false,
      };
    } catch {
      /* 忽略损坏数据 */
    }
  }
  return { left: true, right: true };
}

// 资源管理器高度（px）：校验 120~2000，非法值回退默认值
function loadExplorerHeight(): number {
  const raw = localStorage.getItem(STORAGE_EXPLORER_HEIGHT_KEY);
  if (raw) {
    const parsed = Number(raw);
    if (Number.isFinite(parsed) && parsed >= EXPLORER_MIN_HEIGHT && parsed <= 2000) {
      return parsed;
    }
  }
  return EXPLORER_DEFAULT_HEIGHT;
}

function loadExplorerCollapsed(): boolean {
  return localStorage.getItem(STORAGE_EXPLORER_COLLAPSED_KEY) === "1";
}

export default App;
