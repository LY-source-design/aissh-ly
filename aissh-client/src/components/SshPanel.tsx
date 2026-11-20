import { useState } from "react";
import type { SshConnection, SshConnectionPayload } from "../types";
import { getConnection, uploadPrivateKey } from "../lib/api";
import {
  CloseIcon,
  ConnectIcon,
  DisconnectIcon,
  InfoIcon,
  PencilIcon,
  PlusIcon,
  RefreshIcon,
  ServerIcon,
  TerminalIcon,
  TrashIcon,
} from "./Icons";
import styles from "./SshPanel.module.css";

type Props = {
  connections: SshConnection[];
  selectedId: string | null;
  // 当前已连接的 connectionId 列表（支持多个 SSH 同时连接）
  connectedIds: string[];
  // 已有终端会话的 connectionId 列表（用于禁用"打开终端"按钮，避免单连接多开）
  terminalServerIds: string[];
  loading?: boolean;
  error?: string | null;
  onSelect: (id: string) => void;
  onConnect: (id: string) => void | Promise<void>;
  // 打开/重新打开终端会话（已连接则只打开终端，未连接则走完整连接流程）
  onOpenTerminal: (id: string) => void | Promise<void>;
  onDisconnect: (id: string) => void | Promise<void>;
  onSave: (
    payload: SshConnectionPayload,
    isEdit: boolean
  ) => void | Promise<void>;
  onDelete: (id: string) => void | Promise<void>;
  onRefresh: () => void;
};

// 表单编辑态：包含全部后端字段
// 私钥不走表单文本：选中文件后即时上传，仅保留后端返回的保存路径（keyFilePath 状态）
interface EditingForm {
  connectionId?: string;
  connectionName: string;
  host: string;
  port: number;
  username: string;
  authType: 1 | 2;
  password: string;
  userId: string;
  connectTimeout: number;
  keepaliveInterval: number;
  startupCommand: string;
  compression: boolean;
  strictHostKeyCheck: boolean;
}

const DEFAULT_FORM: Omit<EditingForm, "connectionId"> = {
  connectionName: "",
  host: "",
  port: 22,
  username: "root",
  authType: 1,
  password: "",
  userId: "default",
  connectTimeout: 30000,
  keepaliveInterval: 60000,
  startupCommand: "",
  compression: true,
  strictHostKeyCheck: false,
};

function toForm(c: SshConnection): EditingForm {
  return {
    connectionId: c.connectionId,
    connectionName: c.connectionName,
    host: c.host,
    port: c.port,
    username: c.username,
    authType: c.authType,
    password: c.password ?? "",
    userId: c.userId ?? "default",
    connectTimeout: c.connectTimeout ?? 30000,
    keepaliveInterval: c.keepaliveInterval ?? 60000,
    startupCommand: c.startupCommand ?? "",
    compression: c.compression ?? true,
    strictHostKeyCheck: c.strictHostKeyCheck ?? false,
  };
}

export default function SshPanel({
  connections,
  selectedId,
  connectedIds,
  terminalServerIds,
  loading = false,
  error = null,
  onSelect,
  onConnect,
  onOpenTerminal,
  onDisconnect,
  onSave,
  onDelete,
  onRefresh,
}: Props) {
  const [editing, setEditing] = useState<EditingForm | null>(null);
  const [authType, setAuthType] = useState<1 | 2>(1);
  const [showForm, setShowForm] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);

  // 私钥文件上传态（authType=2）：keyFilePath 为后端返回的保存路径，随连接配置一起保存
  const [keyFilePath, setKeyFilePath] = useState("");
  const [keyFileName, setKeyFileName] = useState("");
  const [keyUploading, setKeyUploading] = useState(false);

  // 详情对话框
  const [detailId, setDetailId] = useState<string | null>(null);
  const [detail, setDetail] = useState<SshConnection | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<string | null>(null);

  // 操作中的连接ID（用于按钮禁用态）
  const [busyId, setBusyId] = useState<string | null>(null);

  function openCreate() {
    setEditing({ ...DEFAULT_FORM });
    setAuthType(DEFAULT_FORM.authType);
    setFormError(null);
    setKeyFilePath("");
    setKeyFileName("");
    setKeyUploading(false);
    setShowForm(true);
  }

  function openEdit(c: SshConnection) {
    const form = toForm(c);
    setEditing(form);
    setAuthType(form.authType);
    setFormError(null);
    // 编辑时带入已有私钥文件路径（仅展示文件名，不回显内容）
    const existingKeyPath = c.privateKey ?? "";
    setKeyFilePath(existingKeyPath);
    setKeyFileName(
      existingKeyPath ? existingKeyPath.split(/[\\/]/).pop() ?? existingKeyPath : ""
    );
    setKeyUploading(false);
    setShowForm(true);
  }

  function closeForm() {
    setEditing(null);
    setShowForm(false);
    setFormError(null);
    setSubmitting(false);
    setKeyFilePath("");
    setKeyFileName("");
    setKeyUploading(false);
  }

  async function openDetail(id: string) {
    setDetailId(id);
    setDetail(null);
    setDetailError(null);
    setDetailLoading(true);
    try {
      const data = await getConnection(id);
      setDetail(data);
    } catch (e) {
      setDetailError(e instanceof Error ? e.message : String(e));
    } finally {
      setDetailLoading(false);
    }
  }

  function closeDetail() {
    setDetailId(null);
    setDetail(null);
    setDetailError(null);
    setDetailLoading(false);
  }

  // 选择私钥文件后立即上传，成功后以后端返回的保存路径作为表单私钥值
  async function handleKeyFileChange(e: React.ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    e.target.value = ""; // 允许再次选择同一文件
    if (!file) return;
    setKeyUploading(true);
    setFormError(null);
    try {
      const { path } = await uploadPrivateKey(file);
      setKeyFilePath(path);
      setKeyFileName(file.name);
    } catch (err) {
      setKeyFilePath("");
      setKeyFileName("");
      setFormError(err instanceof Error ? err.message : String(err));
    } finally {
      setKeyUploading(false);
    }
  }

  async function handleSubmit(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault();
    if (!editing) return;
    const data = new FormData(e.currentTarget);
    const isEdit = Boolean(editing.connectionId);
    const payload: SshConnectionPayload = {
      connectionName: String(data.get("connectionName") ?? "").trim(),
      host: String(data.get("host") ?? "").trim(),
      port: Number(data.get("port") ?? 22) || 22,
      username: String(data.get("username") ?? "").trim(),
      authType: Number(data.get("authType")) === 2 ? 2 : 1,
      password: String(data.get("password") ?? ""),
      // 私钥：上传后后端返回的文件保存路径（不保存私钥内容本身）
      privateKey: keyFilePath.trim(),
      userId: String(data.get("userId") ?? "").trim() || "default",
      connectTimeout: Number(data.get("connectTimeout") ?? 30000) || 30000,
      keepaliveInterval:
        Number(data.get("keepaliveInterval") ?? 60000) || 60000,
      startupCommand: String(data.get("startupCommand") ?? "").trim(),
      compression: data.get("compression") === "on",
      strictHostKeyCheck: data.get("strictHostKeyCheck") === "on",
    };
    if (isEdit && editing.connectionId) {
      payload.connectionId = editing.connectionId;
    }
    if (!payload.connectionName || !payload.host || !payload.username) {
      setFormError("名称、主机地址、用户名为必填项");
      return;
    }
    if (payload.authType === 1 && !payload.password) {
      setFormError("密码认证方式需要填写密码");
      return;
    }
    if (payload.authType === 2 && !payload.privateKey) {
      setFormError("密钥认证方式需要上传私钥文件");
      return;
    }
    setSubmitting(true);
    setFormError(null);
    try {
      await onSave(payload, isEdit);
      closeForm();
    } catch (e) {
      setFormError(e instanceof Error ? e.message : String(e));
    } finally {
      setSubmitting(false);
    }
  }

  async function handleConnect(id: string) {
    setBusyId(id);
    try {
      await onConnect(id);
    } catch {
      /* 错误由调用方处理 */
    } finally {
      setBusyId(null);
    }
  }

  async function handleOpenTerminal(id: string) {
    setBusyId(id);
    try {
      await onOpenTerminal(id);
    } catch {
      /* 错误由调用方处理 */
    } finally {
      setBusyId(null);
    }
  }

  async function handleDisconnect(id: string) {
    setBusyId(id);
    try {
      await onDisconnect(id);
    } catch {
      /* 错误由调用方处理 */
    } finally {
      setBusyId(null);
    }
  }

  async function handleDelete(c: SshConnection) {
    if (!confirm(`确定删除连接 "${c.connectionName}" 吗？`)) return;
    setBusyId(c.connectionId);
    try {
      await onDelete(c.connectionId);
    } catch {
      /* 错误由调用方处理 */
    } finally {
      setBusyId(null);
    }
  }

  return (
    <div className={styles.sshPanel}>
      <header className={styles.header}>
        <span className={styles.title}>SSH 连接</span>
        <div className={styles.actions}>
          <button
            className={styles.iconBtn}
            title="刷新列表"
            onClick={onRefresh}
            disabled={loading}
          >
            <RefreshIcon size={14} />
          </button>
          <button
            className={styles.iconBtn}
            title="新建连接"
            onClick={openCreate}
          >
            <PlusIcon size={16} />
          </button>
        </div>
      </header>

      {error ? (
        <div className={styles.banner}>{error}</div>
      ) : null}

      <div className={styles.list}>
        {loading && connections.length === 0 ? (
          <div className={styles.empty}>
            <span className={styles.emptyText}>加载中...</span>
          </div>
        ) : connections.length === 0 ? (
          <div className={styles.empty}>
            <ServerIcon size={36} className={styles.emptyIcon} />
            <span className={styles.emptyText}>暂无 SSH 连接</span>
            <button className={styles.primary} onClick={openCreate}>
              新建连接
            </button>
          </div>
        ) : (
          connections.map((c) => {
            const isConnected = connectedIds.includes(c.connectionId);
            const hasTerminal = terminalServerIds.includes(c.connectionId);
            const busy = busyId === c.connectionId;
            return (
              <div
                key={c.connectionId}
                className={[
                  styles.item,
                  selectedId === c.connectionId ? styles.selected : "",
                  isConnected ? styles.connected : "",
                ]
                  .filter(Boolean)
                  .join(" ")}
                onClick={() => onSelect(c.connectionId)}
              >
                <span className={styles.itemStatus}>
                  {isConnected ? (
                    <ConnectIcon size={12} className={styles.statusDot} />
                  ) : (
                    <span className={styles.statusIdle} />
                  )}
                </span>
                <div className={styles.itemInfo}>
                  <div className={styles.itemName}>{c.connectionName}</div>
                  <div className={styles.itemHost}>
                    {c.username}@{c.host}:{c.port}
                  </div>
                </div>
                <div
                  className={styles.itemActions}
                  onClick={(e) => e.stopPropagation()}
                >
                  {isConnected ? (
                    <>
                      <button
                        className={styles.iconBtn}
                        title={hasTerminal ? "终端已打开" : "打开终端"}
                        onClick={() => handleOpenTerminal(c.connectionId)}
                        disabled={busy || hasTerminal}
                      >
                        <TerminalIcon size={14} />
                      </button>
                      <button
                        className={`${styles.iconBtn} ${styles.warn}`}
                        title="断开连接"
                        onClick={() => handleDisconnect(c.connectionId)}
                        disabled={busy}
                      >
                        <DisconnectIcon size={14} />
                      </button>
                    </>
                  ) : (
                    <button
                      className={styles.iconBtn}
                      title="建立连接"
                      onClick={() => handleConnect(c.connectionId)}
                      disabled={busy}
                    >
                      <ConnectIcon size={14} />
                    </button>
                  )}
                  <button
                    className={styles.iconBtn}
                    title="连接详情"
                    onClick={() => openDetail(c.connectionId)}
                    disabled={busy}
                  >
                    <InfoIcon size={14} />
                  </button>
                  <button
                    className={styles.iconBtn}
                    title="编辑"
                    onClick={() => openEdit(c)}
                    disabled={busy}
                  >
                    <PencilIcon size={14} />
                  </button>
                  <button
                    className={`${styles.iconBtn} ${styles.danger}`}
                    title="删除"
                    onClick={() => handleDelete(c)}
                    disabled={busy}
                  >
                    <TrashIcon size={14} />
                  </button>
                </div>
              </div>
            );
          })
        )}
      </div>

      {showForm && editing ? (
        <div className={styles.overlay} onClick={closeForm}>
          <div className={styles.form} onClick={(e) => e.stopPropagation()}>
            <div className={styles.formHeader}>
              <span>
                {editing.connectionId ? "编辑连接" : "新建连接"}
              </span>
              <button
                className={styles.iconBtn}
                onClick={closeForm}
                title="关闭"
              >
                <CloseIcon size={16} />
              </button>
            </div>
            <form className={styles.formBody} onSubmit={handleSubmit}>
              <div className={styles.field}>
                <label htmlFor="f-name">连接名称 *</label>
                <input
                  id="f-name"
                  name="connectionName"
                  defaultValue={editing.connectionName}
                  placeholder="我的服务器"
                  required
                  autoFocus
                />
              </div>
              <div className={styles.fieldRow}>
                <div className={styles.field}>
                  <label htmlFor="f-host">主机地址 *</label>
                  <input
                    id="f-host"
                    name="host"
                    defaultValue={editing.host}
                    placeholder="192.168.1.10"
                    required
                  />
                </div>
                <div className={styles.field} style={{ flex: "0 0 100px" }}>
                  <label htmlFor="f-port">端口</label>
                  <input
                    id="f-port"
                    name="port"
                    type="number"
                    min={1}
                    max={65535}
                    defaultValue={editing.port}
                  />
                </div>
              </div>
              <div className={styles.fieldRow}>
                <div className={styles.field}>
                  <label htmlFor="f-username">用户名 *</label>
                  <input
                    id="f-username"
                    name="username"
                    defaultValue={editing.username}
                    required
                  />
                </div>
                <div className={styles.field}>
                  <label htmlFor="f-userId">用户 ID</label>
                  <input
                    id="f-userId"
                    name="userId"
                    defaultValue={editing.userId}
                    placeholder="default"
                  />
                </div>
              </div>
              <div className={styles.field}>
                <label htmlFor="f-authType">认证方式</label>
                <select
                  id="f-authType"
                  name="authType"
                  value={String(authType)}
                  onChange={(e) =>
                    setAuthType(e.target.value === "2" ? 2 : 1)
                  }
                >
                  <option value="1">密码</option>
                  <option value="2">私钥</option>
                </select>
              </div>
              {authType === 1 ? (
                <div className={styles.field}>
                  <label htmlFor="f-password">密码 *</label>
                  <input
                    id="f-password"
                    name="password"
                    type="password"
                    defaultValue={editing.password}
                    placeholder="留空可后续填写"
                  />
                </div>
              ) : (
                <div className={styles.field}>
                  <label htmlFor="f-privateKeyFile">私钥文件 *</label>
                  <input
                    id="f-privateKeyFile"
                    name="privateKeyFile"
                    type="file"
                    onChange={handleKeyFileChange}
                    disabled={keyUploading || submitting}
                  />
                  {keyUploading ? (
                    <span className={styles.fieldHint}>上传中...</span>
                  ) : keyFileName ? (
                    <span className={styles.fieldHint}>
                      当前私钥文件：{keyFileName}
                      {editing.connectionId ? "（重新上传将替换）" : ""}
                    </span>
                  ) : (
                    <span className={styles.fieldHint}>
                      选择 OpenSSH PEM 格式私钥文件，仅保存文件路径、不保存私钥内容
                    </span>
                  )}
                </div>
              )}
              <div className={styles.field}>
                <label htmlFor="f-startup">启动命令</label>
                <input
                  id="f-startup"
                  name="startupCommand"
                  defaultValue={editing.startupCommand}
                  placeholder="连接后自动执行的命令（可选）"
                />
              </div>
              <div className={styles.fieldRow}>
                <div className={styles.field}>
                  <label htmlFor="f-ct">连接超时(ms)</label>
                  <input
                    id="f-ct"
                    name="connectTimeout"
                    type="number"
                    min={1000}
                    step={1000}
                    defaultValue={editing.connectTimeout}
                  />
                </div>
                <div className={styles.field}>
                  <label htmlFor="f-ka">心跳间隔(ms)</label>
                  <input
                    id="f-ka"
                    name="keepaliveInterval"
                    type="number"
                    min={0}
                    step={1000}
                    defaultValue={editing.keepaliveInterval}
                  />
                </div>
              </div>
              <div className={styles.checkRow}>
                <label className={styles.check}>
                  <input
                    type="checkbox"
                    name="compression"
                    defaultChecked={editing.compression}
                  />
                  <span>启用压缩</span>
                </label>
                <label className={styles.check}>
                  <input
                    type="checkbox"
                    name="strictHostKeyCheck"
                    defaultChecked={editing.strictHostKeyCheck}
                  />
                  <span>严格主机密钥校验</span>
                </label>
              </div>
              {formError ? (
                <div className={styles.formError}>{formError}</div>
              ) : null}
              <div className={styles.formFooter}>
                <button type="button" onClick={closeForm} disabled={submitting}>
                  取消
                </button>
                <button
                  type="submit"
                  className={styles.primary}
                  disabled={submitting}
                >
                  {submitting ? "保存中..." : "保存"}
                </button>
              </div>
            </form>
          </div>
        </div>
      ) : null}

      {detailId ? (
        <div className={styles.overlay} onClick={closeDetail}>
          <div
            className={styles.form}
            onClick={(e) => e.stopPropagation()}
          >
            <div className={styles.formHeader}>
              <span>连接详情</span>
              <button
                className={styles.iconBtn}
                onClick={closeDetail}
                title="关闭"
              >
                <CloseIcon size={16} />
              </button>
            </div>
            <div className={styles.detailBody}>
              {detailLoading ? (
                <div className={styles.emptyText}>加载中...</div>
              ) : detailError ? (
                <div className={styles.formError}>{detailError}</div>
              ) : detail ? (
                <DetailGrid data={detail} />
              ) : null}
            </div>
            <div className={styles.formFooter}>
              <button type="button" onClick={closeDetail}>
                关闭
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}

function DetailGrid({ data }: { data: SshConnection }) {
  const rows: Array<[string, React.ReactNode]> = [
    ["连接ID", data.connectionId],
    ["连接名称", data.connectionName],
    ["主机地址", `${data.host}:${data.port}`],
    ["用户名", data.username],
    ["认证方式", data.authType === 2 ? "密钥" : "密码"],
    ...(data.authType === 2
      ? ([["私钥文件", data.privateKey ?? "-"]] as Array<
          [string, React.ReactNode]
        >)
      : []),
    ["用户ID", data.userId ?? "-"],
    ["连接状态", data.status === 1 ? "已连接" : "未连接"],
    ["已加密", data.encrypted ? "是" : "否"],
    ["连接超时", data.connectTimeout != null ? `${data.connectTimeout}ms` : "-"],
    [
      "心跳间隔",
      data.keepaliveInterval != null ? `${data.keepaliveInterval}ms` : "-",
    ],
    ["启动命令", data.startupCommand || "-"],
    ["启用压缩", data.compression ? "是" : "否"],
    ["严格主机密钥校验", data.strictHostKeyCheck ? "是" : "否"],
    ["创建时间", data.createdAt ?? "-"],
    ["更新时间", data.updatedAt ?? "-"],
  ];
  return (
    <div className={styles.detailGrid}>
      {rows.map(([k, v]) => (
        <div key={k} className={styles.detailRow}>
          <span className={styles.detailKey}>{k}</span>
          <span className={styles.detailVal}>{v}</span>
        </div>
      ))}
    </div>
  );
}
