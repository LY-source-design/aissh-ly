import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkBreaks from "remark-breaks";
import remarkGfm from "remark-gfm";
import type {
  Agent,
  ChatMessage,
  ChatSession,
  ChooseRequest,
  CommandApprovalRequest,
  GuardMode,
  ToolCallRecord,
} from "../types";
import type { SessionListItem } from "../lib/api";
import { uid } from "../lib/storage";
import {
  AiIcon,
  CheckIcon,
  ChevronDownIcon,
  CopyIcon,
  NewChatIcon,
  SendIcon,
  StopIcon,
} from "./Icons";
import styles from "./AIChat.module.css";

// 可供快速填入输入框的测试用例提示词
const TEST_CASES = [
  {
    id: "status",
    label: "查看服务器运行状态",
    prompt: "查看当前服务器的运行状态",
  },
  {
    id: "install-docker",
    label: "安装 Docker",
    prompt: "根据当前服务器的版本安装docker",
  },
];

type Props = {
  agents: Agent[];
  sessions: ChatSession[];
  activeSessionId: string | null;
  /** 当前激活终端的后端 sessionId（由 /terminal/open 返回）；
   *  为 null 表示未打开任何终端，此时禁止发送对话 */
  activeTerminalSessionId: string | null;
  /** 是否正在流式接收 AI 回复：流式期间禁止发送，发送按钮切换为红色终止按钮 */
  isStreaming: boolean;
  /** 历史会话面板数据源（后端 /api/v1/query_session_list） */
  historySessions: SessionListItem[];
  /** 历史会话列表/详情加载中 */
  historyLoading: boolean;
  /** 历史会话加载错误信息 */
  historyError: string | null;
  onNewSession: () => void;
  onSendMessage: (sessionId: string, message: ChatMessage) => void;
  /** 切换当前会话使用的智能体 */
  onSwitchAgent?: (sessionId: string, agentId: string) => void;
  /** 停止当前流式对话（由 error 提示区「停止」按钮触发） */
  onStopStream?: () => void;
  /** 打开历史会话面板时刷新后端会话列表 */
  onRefreshHistory: () => void;
  /** 点击历史会话：拉取并渲染该会话的后端历史消息 */
  onOpenHistorySession: (item: SessionListItem) => void;
  /** 后端通过 UI 工具 WebSocket 下发的待选择方案列表（choose_request） */
  chooseRequests: ChooseRequest[];
  /** 用户确认方案选择后回传后端（choose_response） */
  onChooseResponse: (
    taskId: string,
    selectedIndex: number,
    customInput?: string
  ) => void;
  /** 当前命令拦截模式（前端选择，随 chat 请求上传） */
  guardMode: GuardMode;
  /** 切换命令拦截模式 */
  onGuardModeChange: (mode: GuardMode) => void;
  /** 后端命令守卫命中拦截策略时下发的待审批命令（command_approval_request） */
  approvalRequests: CommandApprovalRequest[];
  /** 用户审批结果回传后端（command_approval_response） */
  onApprovalResponse: (taskId: string, approved: boolean) => void;
};

export default function AIChat({
  agents,
  sessions,
  activeSessionId,
  activeTerminalSessionId,
  isStreaming,
  historySessions,
  historyLoading,
  historyError,
  onNewSession,
  onSendMessage,
  onSwitchAgent,
  onStopStream,
  onRefreshHistory,
  onOpenHistorySession,
  chooseRequests,
  onChooseResponse,
  guardMode,
  onGuardModeChange,
  approvalRequests,
  onApprovalResponse,
}: Props) {
  const active = useMemo(
    () => sessions.find((s) => s.id === activeSessionId) ?? null,
    [sessions, activeSessionId]
  );
  const [input, setInput] = useState("");
  const [selectedCase, setSelectedCase] = useState("");
  const [agentMenuOpen, setAgentMenuOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [copiedAll, setCopiedAll] = useState(false);
  const messagesRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);

  const currentAgent = useMemo(
    () => agents.find((a) => a.id === active?.agentId) ?? agents[0],
    [agents, active]
  );

  // 自动滚动到底部
  useEffect(() => {
    const el = messagesRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [active?.messages.length, activeSessionId]);

  // 自适应 textarea 高度
  useEffect(() => {
    const ta = textareaRef.current;
    if (!ta) return;
    ta.style.height = "auto";
    ta.style.height = Math.min(ta.scrollHeight, 500) + "px";
  }, [input]);

  // 点击外部关闭菜单
  useEffect(() => {
    function onDocClick() {
      setAgentMenuOpen(false);
      setHistoryOpen(false);
    }
    if (agentMenuOpen || historyOpen) {
      document.addEventListener("mousedown", onDocClick);
      return () => document.removeEventListener("mousedown", onDocClick);
    }
  }, [agentMenuOpen, historyOpen]);

  function handleSend() {
    const text = input.trim();
    if (!text || !active || isStreaming) return;
    // 未打开任何终端会话时不允许发送对话，弹出提示引导用户先打开终端
    if (!activeTerminalSessionId) {
      window.alert(
        "请先在左侧 SSH 连接列表中点击「打开终端」，建立终端会话后再发送对话。"
      );
      return;
    }
    const userMsg: ChatMessage = {
      id: uid(),
      role: "user",
      content: text,
      timestamp: Date.now(),
    };
    onSendMessage(active.id, userMsg);
    setInput("");
    // AI 回复由父组件 App.tsx 通过后端 /api/v1/chat_stream 流式接收，
    // 此处不再本地模拟。
  }

  function handleKeyDown(e: React.KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      if (!isStreaming) handleSend();
    }
  }

  function handleCaseChange(name: string) {
    const c = TEST_CASES.find((t) => t.label === name);
    if (c) setInput(c.prompt);
    setSelectedCase("");
  }

  function handleSwitchAgent(agentId: string) {
    if (active && onSwitchAgent) {
      onSwitchAgent(active.id, agentId);
    }
    setAgentMenuOpen(false);
  }

  // 复制当前会话全部对话内容（用户提问 + AI 回复）
  async function handleCopyAll() {
    if (!active || active.messages.length === 0) return;
    const text = active.messages
      .map((m) => {
        const role = m.role === "user" ? "用户" : currentAgent?.name ?? "AI";
        return `【${role}】\n${m.content}`;
      })
      .join("\n\n");
    try {
      await navigator.clipboard.writeText(text);
      setCopiedAll(true);
      window.setTimeout(() => setCopiedAll(false), 1500);
    } catch {
      // 剪贴板不可用时静默失败
    }
  }

  return (
    <div className={styles.aiChat}>
      <header className={styles.header}>
        <span className={styles.title}>AI 对话</span>
        <div className={styles.actions}>
          <button
            className={styles.iconBtn}
            title={copiedAll ? "已复制" : "复制全部对话"}
            onClick={handleCopyAll}
            disabled={!active || active.messages.length === 0}
          >
            {copiedAll ? <CheckIcon size={14} /> : <CopyIcon size={14} />}
          </button>
          <button
            className={styles.iconBtn}
            title="历史会话"
            onClick={(e) => {
              e.stopPropagation();
              const next = !historyOpen;
              setHistoryOpen(next);
              setAgentMenuOpen(false);
              // 打开面板时拉取后端会话列表
              if (next) onRefreshHistory();
            }}
          >
            <ChevronDownIcon size={16} />
          </button>
          <button
            className={styles.iconBtn}
            title="新建对话"
            onClick={onNewSession}
          >
            <NewChatIcon size={16} />
          </button>
        </div>
        {historyOpen ? (
          <div
            className={styles.historyPanel}
            onClick={(e) => e.stopPropagation()}
            // 阻止 mousedown 冒泡到 document，避免面板先于 click 被关闭
            onMouseDown={(e) => e.stopPropagation()}
          >
            <div className={styles.historyTitle}>历史会话</div>
            {historyLoading ? (
              <div className={styles.historyEmpty}>加载中…</div>
            ) : historyError ? (
              <div className={styles.historyError}>{historyError}</div>
            ) : historySessions.length === 0 ? (
              <div className={styles.historyEmpty}>暂无会话</div>
            ) : (
              historySessions.map((item) => (
                <div
                  key={item.sessionId}
                  className={`${styles.historyItem}${
                    active?.backendSessionId === item.sessionId
                      ? " " + styles.active
                      : ""
                  }`}
                  onClick={() => {
                    // 点击会话：拉取后端历史消息并渲染到聊天区域
                    onOpenHistorySession(item);
                    setHistoryOpen(false);
                  }}
                >
                  <div className={styles.historyItemTitle}>
                    {item.title || "新对话"}
                  </div>
                  <div className={styles.historyItemMeta}>
                    {agents.find((a) => a.id === item.agentId)?.name ??
                      item.agentId}{" "}
                    · {item.updatedAt}
                  </div>
                </div>
              ))
            )}
          </div>
        ) : null}
      </header>

      <div className={styles.messages} ref={messagesRef}>
        {!active || active.messages.length === 0 ? (
          <div className={styles.empty}>
            <AiIcon size={56} className={styles.emptyIcon} />
            <p className={styles.emptyTitle}>向 AI 智能体提问</p>
            <p className={styles.emptySub}>
              当前提问会使用 <b>{currentAgent?.name ?? "通用助手"}</b>
            </p>
          </div>
        ) : (
          active.messages.map((m) => (
            <MessageRow
              key={m.id}
              message={m}
              agentName={currentAgent?.name}
              onStopStream={onStopStream}
            />
          ))
        )}
      </div>

      <div className={styles.inputArea}>
        {approvalRequests.length > 0 ? (
          <div className={styles.approvalStack}>
            {approvalRequests.map((req) => (
              <CommandApprovalPanel
                key={req.taskId}
                request={req}
                onDecide={(approved) =>
                  onApprovalResponse(req.taskId, approved)
                }
              />
            ))}
          </div>
        ) : null}
        {chooseRequests.length > 0 ? (
          <div className={styles.chooseStack}>
            {chooseRequests.map((req) => (
              <ChoosePanel
                key={req.taskId}
                request={req}
                onConfirm={(selectedIndex, customInput) =>
                  onChooseResponse(req.taskId, selectedIndex, customInput)
                }
              />
            ))}
          </div>
        ) : null}
        <div className={styles.inputBox}>
          <textarea
            ref={textareaRef}
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder={
              activeTerminalSessionId
                ? "输入问题，Enter 发送，Shift+Enter 换行"
                : "请先在左侧 SSH 连接列表中点击「打开终端」，建立终端会话后再发送对话"
            }
            rows={1}
          />
          <div className={styles.inputBar}>
            <button
              className={styles.agentSelector}
              onClick={(e) => {
                e.stopPropagation();
                setAgentMenuOpen((v) => !v);
                setHistoryOpen(false);
              }}
              title="选择智能体"
            >
              <AiIcon size={14} />
              <span className={styles.agentName}>
                {currentAgent?.name ?? "选择智能体"}
              </span>
              <ChevronDownIcon size={12} />
            </button>
            <div className={styles.rightActions}>
              <select
                className={styles.caseSelect}
                value={guardMode}
                onChange={(e) => onGuardModeChange(e.target.value as GuardMode)}
                title="命令拦截模式"
              >
                <option value="rules">规则审查</option>
                <option value="confirm_all">全量审查</option>
                <option value="allow_all">全部放行</option>
              </select>
              <select
                className={styles.caseSelect}
                value={selectedCase}
                onChange={(e) => handleCaseChange(e.target.value)}
                title="选择测试用例"
              >
                <option value="">测试用例</option>
                {TEST_CASES.map((c) => (
                  <option key={c.id} value={c.label}>
                    {c.label}
                  </option>
                ))}
              </select>
              <button
                className={`${styles.iconBtn} ${styles.send}${isStreaming ? " " + styles.sendStop : ""}`}
                title={isStreaming ? "停止生成" : "发送"}
                onClick={isStreaming ? onStopStream : handleSend}
                disabled={!isStreaming && (!input.trim() || !active)}
              >
                {isStreaming ? <StopIcon size={16} /> : <SendIcon size={16} />}
              </button>
            </div>
          </div>
          {agentMenuOpen ? (
            <div
              className={styles.agentMenu}
              onClick={(e) => e.stopPropagation()}
              onMouseDown={(e) => e.stopPropagation()}
            >
              {agents.map((a) => (
                <div
                  key={a.id}
                  className={`${styles.agentItem}${a.id === active?.agentId ? " " + styles.active : ""}`}
                  onClick={() => handleSwitchAgent(a.id)}
                >
                  <div className={styles.agentItemName}>{a.name}</div>
                  <div className={styles.agentItemModel}>{a.model}</div>
                  {a.description ? (
                    <div className={styles.agentItemDesc}>{a.description}</div>
                  ) : null}
                </div>
              ))}
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );
}

// 方案选择面板：后端下发多方案（choose_request）时展示在发送区上方，
// 顶部展示本次选择要解决的问题（question），用户点选列表项或「其他」
// 自定义输入后点击确认，回传 choose_response。
function ChoosePanel({
  request,
  onConfirm,
}: {
  request: ChooseRequest;
  onConfirm: (selectedIndex: number, customInput?: string) => void;
}) {
  const { options, question } = request;
  // 选中项下标；options.length 表示选中「其他」（自定义输入）
  const [selected, setSelected] = useState<number | null>(null);
  const [customText, setCustomText] = useState("");
  const isOther = selected === options.length;

  const canConfirm =
    selected !== null && (!isOther || customText.trim().length > 0);

  function handleConfirm() {
    if (selected === null || !canConfirm) return;
    onConfirm(selected, isOther ? customText.trim() : undefined);
  }

  return (
    <div className={styles.choosePanel}>
      <div className={styles.chooseTitle}>请选择一个方案</div>
      {question.trim().length > 0 ? (
        <div className={styles.chooseQuestion}>{question}</div>
      ) : null}
      <div className={styles.chooseList}>
        {options.map((opt, i) => (
          <button
            key={i}
            type="button"
            className={`${styles.chooseItem}${
              selected === i ? " " + styles.chooseItemActive : ""
            }`}
            onClick={() => setSelected(i)}
          >
            <span className={styles.chooseIndex}>
              {String.fromCharCode(65 + i)}
            </span>
            <span className={styles.chooseText}>{opt}</span>
          </button>
        ))}
        {/* 其他：允许自行输入 */}
        <button
          type="button"
          className={`${styles.chooseItem}${
            isOther ? " " + styles.chooseItemActive : ""
          }`}
          onClick={() => setSelected(options.length)}
        >
          <span className={styles.chooseIndex}>+</span>
          <span className={styles.chooseText}>其他</span>
        </button>
        {isOther ? (
          <input
            className={styles.chooseInput}
            value={customText}
            autoFocus
            placeholder="请输入自定义方案…"
            onChange={(e) => setCustomText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                handleConfirm();
              }
            }}
          />
        ) : null}
      </div>
      <div className={styles.chooseActions}>
        <button
          type="button"
          className={styles.chooseConfirm}
          disabled={!canConfirm}
          onClick={handleConfirm}
        >
          确认
        </button>
      </div>
    </div>
  );
}

// 命令审批模式徽标文案
const APPROVAL_MODE_LABEL: Record<string, string> = {
  confirm_all: "全量审查",
  rules: "规则审查",
  allow_all: "全部放行",
};

// 命令执行审批面板：后端命令守卫命中拦截策略（command_approval_request）时
// 展示在发送区上方，等宽字体展示待执行命令 + 拦截原因，
// 用户点「允许执行 / 拒绝」后回传 command_approval_response。
function CommandApprovalPanel({
  request,
  onDecide,
}: {
  request: CommandApprovalRequest;
  onDecide: (approved: boolean) => void;
}) {
  return (
    <div className={styles.approvalPanel}>
      <div className={styles.approvalTitle}>
        <span>命令执行审批</span>
        <span className={styles.approvalModeBadge}>
          {APPROVAL_MODE_LABEL[request.mode] ?? request.mode}
        </span>
      </div>
      <div className={styles.approvalCommand}>{request.command}</div>
      <div className={styles.approvalReason}>{request.reason}</div>
      <div className={styles.approvalActions}>
        <button
          type="button"
          className={styles.approvalReject}
          onClick={() => onDecide(false)}
        >
          拒绝
        </button>
        <button
          type="button"
          className={styles.approvalApprove}
          onClick={() => onDecide(true)}
        >
          允许执行
        </button>
      </div>
    </div>
  );
}

// 工具调用结果摘要：取首行并截断，折叠展示
function summarizeResult(result: string, max = 80): string {
  const firstLine = result.split("\n").find((l) => l.trim()) ?? "";
  return firstLine.length > max ? firstLine.slice(0, max) + "…" : firstLine;
}

// 思考过程卡片（token 中 [reasoning-delta] / [reasoning]Summary 分离出的推理）
function ReasoningCard({
  reasoning,
  summary,
}: {
  reasoning?: string;
  summary?: string;
}) {
  const [open, setOpen] = useState(false);
  if (!reasoning && !summary) return null;
  return (
    <div className={styles.toolCard}>
      <div
        className={styles.toolCardHead}
        onClick={() => setOpen((v) => !v)}
        role="button"
        tabIndex={0}
      >
        <span className={styles.toolIcon}>💭</span>
        <span className={styles.toolName}>思考过程</span>
        <ChevronDownIcon
          size={12}
          className={`${styles.toolChev}${open ? " " + styles.toolChevOpen : ""}`}
        />
      </div>
      {open ? (
        <div className={styles.toolBody}>
          {summary ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>摘要</span>
              <div className={styles.reasoningSummary}>{summary}</div>
            </div>
          ) : null}
          {reasoning ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>详情</span>
              <pre className={styles.toolPre}>{reasoning}</pre>
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

// 工具调用卡片（sink: tool_call / tool_result）
// nested=true 时为子代理分组内的嵌套卡：缩进 + 字号降级（设计文档 6.3）
function ToolCallCard({
  toolCall,
  nested,
}: {
  toolCall: ToolCallRecord;
  nested?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const done = toolCall.status === "done";
  return (
    <div
      className={`${styles.toolCard}${done ? " " + styles.toolCardDone : ""}${
        nested ? " " + styles.nestedTool : ""
      }`}
    >
      <div
        className={styles.toolCardHead}
        onClick={() => setOpen((v) => !v)}
        role="button"
        tabIndex={0}
      >
        <span className={styles.toolIcon}>🔧</span>
        <span className={styles.toolName}>{toolCall.toolName}</span>
        <span className={styles.toolStatus}>
          {done ? "完成" : "调用中…"}
        </span>
        <ChevronDownIcon
          size={12}
          className={`${styles.toolChev}${open ? " " + styles.toolChevOpen : ""}`}
        />
      </div>
      {/* 折叠态：仅展示结果摘要；展开态：展示参数与完整结果 */}
      {open ? (
        <div className={styles.toolBody}>
          {toolCall.toolArgs ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>参数</span>
              <pre className={styles.toolPre}>{toolCall.toolArgs}</pre>
            </div>
          ) : null}
          {toolCall.result ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>结果</span>
              <pre className={styles.toolPre}>{toolCall.result}</pre>
            </div>
          ) : null}
        </div>
      ) : done && toolCall.result ? (
        <div className={styles.toolSummary}>
          {summarizeResult(toolCall.result)}
        </div>
      ) : null}
    </div>
  );
}

// ===== 子代理透出三层结构（设计文档 6.3）=====
const DISPATCH_MODE_LABEL: Record<
  NonNullable<ToolCallRecord["dispatchMode"]>,
  string
> = {
  single: "子任务派发",
  batch: "批量派发",
  plan: "计划派发",
};

// 子代理分组卡（第二层）：agent 名 + 状态 + 输出摘要，展开看嵌套工具卡
function SubGroupCard({ group }: { group: ToolCallRecord }) {
  const [open, setOpen] = useState(false);
  const failed = group.status === "failed";
  const done = group.status === "done";
  const children = group.children ?? [];
  const detail = group.output ?? group.result;
  return (
    <div
      className={`${styles.subGroup}${done ? " " + styles.subGroupDone : ""}${
        failed ? " " + styles.subGroupFailed : ""
      }`}
    >
      <div
        className={styles.subGroupHead}
        onClick={() => setOpen((v) => !v)}
        role="button"
        tabIndex={0}
      >
        <span className={styles.subGroupIcon}>🧩</span>
        <span className={styles.subGroupAgent}>{group.toolName}</span>
        {group.taskId ? (
          <span className={styles.subGroupTaskId}>#{group.taskId}</span>
        ) : null}
        <span className={styles.toolStatus}>
          {failed ? "失败" : done ? "完成" : "执行中…"}
        </span>
        <ChevronDownIcon
          size={12}
          className={`${styles.toolChev}${open ? " " + styles.toolChevOpen : ""}`}
        />
      </div>
      {group.task ? (
        <div className={styles.subGroupTask}>{summarizeResult(group.task, 120)}</div>
      ) : null}
      {open ? (
        <div className={styles.subGroupBody}>
          {children.map((c) => (
            <ToolCallCard key={c.id} toolCall={c} nested />
          ))}
          {group.output ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>输出</span>
              <pre className={styles.toolPre}>{group.output}</pre>
            </div>
          ) : null}
          {group.result ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>
                {failed ? "错误" : "结果"}
              </span>
              <pre className={styles.toolPre}>{group.result}</pre>
            </div>
          ) : null}
        </div>
      ) : detail ? (
        <div className={styles.toolSummary}>{summarizeResult(detail)}</div>
      ) : null}
    </div>
  );
}

// 派发卡（第一层）：模式徽标 + 任务数 + 状态，展开看子代理分组与汇总
function DispatchCard({
  toolCall,
  groups,
}: {
  toolCall: ToolCallRecord;
  groups: ToolCallRecord[];
}) {
  const [open, setOpen] = useState(false);
  const failed = toolCall.status === "failed";
  const done = toolCall.status === "done";
  const mode = toolCall.dispatchMode ?? "single";
  const summary = toolCall.output ?? toolCall.result;
  const failedCount = groups.filter((g) => g.status === "failed").length;
  return (
    <div
      className={`${styles.dispatchCard}${
        done ? " " + styles.dispatchCardDone : ""
      }${failed ? " " + styles.dispatchCardFailed : ""}`}
    >
      <div
        className={styles.dispatchHead}
        onClick={() => setOpen((v) => !v)}
        role="button"
        tabIndex={0}
      >
        <span className={styles.dispatchIcon}>🤖</span>
        <span className={styles.toolName}>{toolCall.toolName}</span>
        <span className={styles.dispatchMode}>{DISPATCH_MODE_LABEL[mode]}</span>
        {toolCall.taskCount !== undefined ? (
          <span className={styles.dispatchCount}>
            {toolCall.taskCount} 个子任务
          </span>
        ) : null}
        {failedCount > 0 ? (
          <span className={styles.dispatchFailedCount}>
            {failedCount} 个失败
          </span>
        ) : null}
        <span className={styles.toolStatus}>
          {failed ? "失败" : done ? "完成" : "派发中…"}
        </span>
        <ChevronDownIcon
          size={12}
          className={`${styles.toolChev}${open ? " " + styles.toolChevOpen : ""}`}
        />
      </div>
      {open ? (
        <div className={styles.dispatchBody}>
          {toolCall.toolArgs ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>参数</span>
              <pre className={styles.toolPre}>{toolCall.toolArgs}</pre>
            </div>
          ) : null}
          {groups.map((g) => (
            <SubGroupCard key={g.id} group={g} />
          ))}
          {toolCall.output ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>派发汇总</span>
              <pre className={styles.toolPre}>{toolCall.output}</pre>
            </div>
          ) : null}
          {toolCall.result ? (
            <div className={styles.toolSection}>
              <span className={styles.toolLabel}>
                {failed ? "错误" : "结果"}
              </span>
              <pre className={styles.toolPre}>{toolCall.result}</pre>
            </div>
          ) : null}
        </div>
      ) : done && summary ? (
        <div className={styles.toolSummary}>{summarizeResult(summary)}</div>
      ) : null}
    </div>
  );
}

function MessageRow({
  message,
  agentName,
  onStopStream,
}: {
  message: ChatMessage;
  agentName?: string;
  onStopStream?: () => void;
}) {
  const isUser = message.role === "user";
  const [copied, setCopied] = useState(false);

  // 复制单条消息内容到剪贴板
  const handleCopy = useCallback(async () => {
    try {
      await navigator.clipboard.writeText(message.content);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // 剪贴板不可用时静默失败
    }
  }, [message.content]);

  if (isUser) {
    // 用户提问：极浅灰气泡，右对齐，圆角 12px，不抢占视觉重心
    return (
      <div className={`${styles.msgRow} ${styles.msgUser}`}>
        <div className={styles.msgBubble}>
          <div className={styles.msgContent}>{message.content}</div>
          <button
            className={styles.copyBtn}
            title={copied ? "已复制" : "复制"}
            onClick={handleCopy}
            aria-label="复制该条消息"
          >
            {copied ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
          </button>
        </div>
      </div>
    );
  }
  // AI 回复：去除气泡背景，直接以文本流形式展示
  const hasToolCalls = !!message.toolCalls && message.toolCalls.length > 0;
  // 子代理三层渲染：派发卡消费其 dispatchId 下的子分组；
  // 无对应派发卡的孤儿分组/嵌套卡按到达顺序兜底渲染
  const toolCalls = message.toolCalls ?? [];
  const dispatchIds = new Set(
    toolCalls.filter((c) => c.isDispatch && c.dispatchId).map((c) => c.dispatchId!)
  );
  return (
    <div className={`${styles.msgRow} ${styles.msgAi}`}>
      <div className={styles.msgAiHead}>
        <AiIcon size={13} className={styles.msgAiIcon} />
        <span className={styles.msgAiName}>{agentName ?? "AI"}</span>
        <span className={styles.msgMeta}>
          {new Date(message.timestamp).toLocaleTimeString()}
        </span>
      </div>
      <div className={`${styles.msgBubble} ${styles.msgBubbleAi}`}>
        {/* 思考过程（reasoning 标记分离出的推理，折叠展示） */}
        <ReasoningCard
          reasoning={message.reasoning}
          summary={message.reasoningSummary}
        />
        {/* 工具调用卡片（保序渲染，子代理按三层结构归组） */}
        {hasToolCalls
          ? toolCalls.map((tc) => {
              // 子分组头已由父派发卡渲染，跳过避免重复
              if (tc.subKind === "group") {
                return tc.dispatchId && dispatchIds.has(tc.dispatchId) ? null : (
                  <SubGroupCard key={tc.id} group={tc} />
                );
              }
              if (tc.isDispatch) {
                return (
                  <DispatchCard
                    key={tc.id}
                    toolCall={tc}
                    groups={
                      tc.dispatchId
                        ? toolCalls.filter(
                            (g) =>
                              g.subKind === "group" &&
                              g.dispatchId === tc.dispatchId
                          )
                        : []
                    }
                  />
                );
              }
              // 子代理嵌套卡兜底（分组缺失时平铺）同样走缩进降级
              return (
                <ToolCallCard
                  key={tc.id}
                  toolCall={tc}
                  nested={tc.subKind === "tool"}
                />
              );
            })
          : null}
        {message.content ? (
          // AI 回复内容按 Markdown（GFM）渲染：
          // - remarkGfm: 表格/删除线/任务列表/自动链接
          // - remarkBreaks: 让单 \n 也按行换行，避免 AI 流式输出被合并成一段
          <>
            <div className={styles.markdown}>
              <ReactMarkdown remarkPlugins={[remarkGfm, remarkBreaks]}>
                {message.content}
              </ReactMarkdown>
            </div>
            <button
              className={styles.copyBtn}
              title={copied ? "已复制" : "复制"}
              onClick={handleCopy}
              aria-label="复制该条消息"
            >
              {copied ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
            </button>
          </>
        ) : message.stepStarted && message.status === "pending" ? (
          // sink: step_start — 显示「正在启动…」状态
          <div className={styles.msgContent}>正在启动…</div>
        ) : message.status === "pending" ? (
          <div className={styles.msgContent}>思考中…</div>
        ) : null}
        {/* token 用量（debug） */}
        {message.tokenUsage ? (
          <div className={styles.tokenUsage}>
            tokens ↑{message.tokenUsage.inputTokens} ↓
            {message.tokenUsage.outputTokens}
          </div>
        ) : null}
        {/* 红色错误提示 + 停止按钮 */}
        {message.errorMessage ? (
          <div className={styles.errorBlock}>
            <span className={styles.errorText}>⚠️ {message.errorMessage}</span>
            {onStopStream ? (
              <button
                className={styles.stopBtn}
                onClick={onStopStream}
                title="停止"
              >
                <StopIcon size={12} />
                停止
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  );
}
