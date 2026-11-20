import type { JSX } from "react";

type IconProps = {
  size?: number;
  className?: string;
};

const base = (size: number, className?: string) => ({
  width: size,
  height: size,
  className,
  viewBox: "0 0 16 16",
  fill: "currentColor",
  xmlns: "http://www.w3.org/2000/svg",
});

// 服务器图标（资源管理器）
export function ServerIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M2 3.5A1.5 1.5 0 0 1 3.5 2h9A1.5 1.5 0 0 1 14 3.5v2A1.5 1.5 0 0 1 12.5 7h-9A1.5 1.5 0 0 1 2 5.5v-2zm1 2a.5.5 0 0 0 .5.5h9a.5.5 0 0 0 .5-.5v-2a.5.5 0 0 0-.5-.5h-9a.5.5 0 0 0-.5.5v2zm0 4A1.5 1.5 0 0 1 3.5 8h9A1.5 1.5 0 0 1 14 9.5v2a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 11.5v-2zm1 2a.5.5 0 0 0 .5.5h9a.5.5 0 0 0 .5-.5v-2a.5.5 0 0 0-.5-.5h-9a.5.5 0 0 0-.5.5v2zM3.5 9a.5.5 0 1 0 0 1 .5.5 0 0 0 0-1zm0 5a.5.5 0 1 0 0 1 .5.5 0 0 0 0-1z" />
    </svg>
  );
}

// 对话气泡图标
export function ChatIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 1.5c-3.6 0-6.5 2.4-6.5 5.4 0 1.7.9 3.2 2.4 4.2v3l2.7-1.8c.4.1.9.1 1.4.1 3.6 0 6.5-2.4 6.5-5.4S11.6 1.5 8 1.5zm0 9.9c-.5 0-1 0-1.5-.1l-.2-.1L4.6 12v-1.5l-.3-.2C3 9.6 2.3 8.4 2.3 7c0-2.3 2.5-4.2 5.7-4.2s5.7 1.9 5.7 4.2-2.6 4.4-5.7 4.4z" />
    </svg>
  );
}

// 加号图标
export function PlusIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M7.5 1a.5.5 0 0 1 .5.5V7h5.5a.5.5 0 0 1 0 1H8v5.5a.5.5 0 0 1-1 0V8H1.5a.5.5 0 0 1 0-1H7V1.5a.5.5 0 0 1 .5-.5z" />
    </svg>
  );
}

// 编辑/铅笔图标
export function PencilIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M11.03 1.94a1.5 1.5 0 0 1 2.12 2.12l-8.5 8.5a.5.5 0 0 1-.24.13l-3 .7a.5.5 0 0 1-.6-.6l.7-3a.5.5 0 0 1 .13-.24l8.39-8.61zm1.41 1.41a.5.5 0 0 0-.7 0L3.97 10.1l-.45 1.95 1.95-.45 7.97-7.78a.5.5 0 0 0 0-.47z" />
    </svg>
  );
}

// 删除/垃圾桶图标
export function TrashIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M5.5 1a.5.5 0 0 0-.5.5V2H2.5a.5.5 0 0 0 0 1H3v10.5A1.5 1.5 0 0 0 4.5 15h7a1.5 1.5 0 0 0 1.5-1.5V3h.5a.5.5 0 0 0 0-1H11v-.5a.5.5 0 0 0-.5-.5h-5zm.5 1h4v.5a.5.5 0 0 0 .5.5h.5v10.5a.5.5 0 0 1-.5.5h-7a.5.5 0 0 1-.5-.5V3h.5a.5.5 0 0 0 .5-.5V2zM6 5v8h1V5H6zm3 0v8h1V5H9z" />
    </svg>
  );
}

// 连接/插头图标
export function ConnectIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M11.5 1.5a.5.5 0 0 1 .35.15l2.5 2.5a.5.5 0 0 1 0 .71l-2 2a.5.5 0 0 1-.71 0l-.65-.65-3.5 3.5.65.65a.5.5 0 0 1 0 .71l-2 2a.5.5 0 0 1-.71 0l-2.5-2.5a.5.5 0 0 1 0-.71l2-2a.5.5 0 0 1 .71 0l.65.65 3.5-3.5-.65-.65a.5.5 0 0 1 0-.71l2-2a.5.5 0 0 1 .36-.15zm-3.5 8.5L4.85 6.85 3.5 8.21l3.15 3.15L11.5 6.5 9.79 4.79 6.5 8l1.5 1.5z" />
    </svg>
  );
}

// 断开图标
export function DisconnectIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 1.5A6.5 6.5 0 0 0 1.5 8 6.5 6.5 0 0 0 8 14.5 6.5 6.5 0 0 0 14.5 8 6.5 6.5 0 0 0 8 1.5zm0 1.2A5.3 5.3 0 0 1 13.3 8 5.3 5.3 0 0 1 8 13.3 5.3 5.3 0 0 1 2.7 8 5.3 5.3 0 0 1 8 2.7zM5 7h6v1H5V7z" />
    </svg>
  );
}

// 关闭图标（X）
export function CloseIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 7.3 4.7 4 4 4.7 7.3 8 4 11.3l.7.7L8 8.7l3.3 3.3.7-.7L8.7 8 12 4.7 11.3 4 8 7.3z" />
    </svg>
  );
}

// 终端图标（命令行窗口：外框 + 提示符 > + 光标 _）
export function TerminalIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      width={size}
      height={size}
      className={className}
      viewBox="0 0 16 16"
      fill="currentColor"
      fillRule="evenodd"
      xmlns="http://www.w3.org/2000/svg"
    >
      <path d="M2 1.5h12a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H2a1 1 0 0 1-1-1v-11a1 1 0 0 1 1-1zm0 1.5a.5.5 0 0 0-.5.5v9.5a.5.5 0 0 0 .5.5h12a.5.5 0 0 0 .5-.5v-9.5a.5.5 0 0 0-.5-.5H2zM3.2 6L6 8L3.2 10L4 8zM7 9.5h3v1H7z" />
    </svg>
  );
}

// 设置/齿轮图标
export function SettingsIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 5.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5zm0 1a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3zM6.5 1l-.4 1.5a4.5 4.5 0 0 0-.9.5L3.7 2.5l-1.4 1.4 1.5 1.5c-.2.3-.4.6-.5.9L1.5 6.5v2l1.5.4c.1.3.3.6.5.9l-1.5 1.5 1.4 1.4 1.5-1.5c.3.2.6.4.9.5l.4 1.5h2l.4-1.5c.3-.1.6-.3.9-.5l1.5 1.5 1.4-1.4-1.5-1.5c.2-.3.4-.6.5-.9l1.5-.4v-2l-1.5-.4a4.5 4.5 0 0 0-.5-.9l1.5-1.5-1.4-1.4-1.5 1.5c-.3-.2-.6-.4-.9-.5L8.5 1h-2z" />
    </svg>
  );
}

// 发送图标（纸飞机）
export function SendIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M14.5 1.5a.5.5 0 0 1 .04.7l-7 12a.5.5 0 0 1-.9-.05L4.7 9.3 1.5 7.05a.5.5 0 0 1 .05-.85l12-4.5a.5.5 0 0 1 .45-.2zM5.3 8.85 6.6 11.3l4.7-8.05-6 5.6zm5.95-4.7-8.05 4.7 2.45 1.3 5.6-6z" />
    </svg>
  );
}

// 新建对话图标
export function NewChatIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 1.5c-3.6 0-6.5 2.4-6.5 5.4 0 1.7.9 3.2 2.4 4.2v3l2.7-1.8c.4.1.9.1 1.4.1 3.6 0 6.5-2.4 6.5-5.4S11.6 1.5 8 1.5zm.5 8.5H7.5V8H5.5V7h2V5h1v2h2v1h-2v2z" />
    </svg>
  );
}

// 下拉箭头
export function ChevronDownIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 9.5 4.5 6 5.2 5.3 8 7.85l2.8-2.55.7.7L8 9.5z" />
    </svg>
  );
}

// 用户图标
export function UserIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 1.5a3 3 0 1 1 0 6 3 3 0 0 1 0-6zm0 1a2 2 0 1 0 0 4 2 2 0 0 0 0-4zM3 14.5c0-2.8 2.2-5 5-5s5 2.2 5 5h-1c0-2.2-1.8-4-4-4s-4 1.8-4 4H3z" />
    </svg>
  );
}

// AI 机器人图标
export function AiIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 1a1.5 1.5 0 0 1 1.5 1.5v.6a4.5 4.5 0 0 1 3 4.2v1.7l1 .6v2.8h-2v-1H4.5v1h-2V8.4l1-.6V6.1A4.5 4.5 0 0 1 6.5 1.9V2.5A1.5 1.5 0 0 1 8 1zm0 6a.7.7 0 1 0 0 1.4A.7.7 0 0 0 8 7zm-2.5 0a.7.7 0 1 0 0 1.4A.7.7 0 0 0 5.5 7zm5 0a.7.7 0 1 0 0 1.4A.7.7 0 0 0 10.5 7z" />
    </svg>
  );
}

// 左侧面板切换图标（VSCode codicon panel-left）
export function PanelLeftIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M2.5 2h11A1.5 1.5 0 0 1 15 3.5v9a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 1 12.5v-9A1.5 1.5 0 0 1 2.5 2zm0 1A.5.5 0 0 0 2 3.5v9a.5.5 0 0 0 .5.5h11a.5.5 0 0 0 .5-.5v-9a.5.5 0 0 0-.5-.5h-11zM6 3h1v10H6V3z" />
    </svg>
  );
}

// 右侧面板切换图标（VSCode codicon panel-right）
export function PanelRightIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M2.5 2h11A1.5 1.5 0 0 1 15 3.5v9a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 1 12.5v-9A1.5 1.5 0 0 1 2.5 2zm0 1A.5.5 0 0 0 2 3.5v9a.5.5 0 0 0 .5.5h11a.5.5 0 0 0 .5-.5v-9a.5.5 0 0 0-.5-.5h-11zM9 3h1v10H9V3z" />
    </svg>
  );
}

// 信息图标（用于查看连接详情）
export function InfoIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 1.5A6.5 6.5 0 1 0 14.5 8 6.5 6.5 0 0 0 8 1.5zm0 1.2A5.3 5.3 0 1 1 2.7 8 5.3 5.3 0 0 1 8 2.7zm-.5 2.3h1.6v1.5H7.5V5zm0 2.3h1.6v4.4H7.5V7.3z" />
    </svg>
  );
}

// 刷新图标（用于重载连接列表）
export function RefreshIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 2a6 6 0 0 1 5.66 4.02l.7-.7a.5.5 0 0 1 .71.71l-1.65 1.65a.5.5 0 0 1-.71 0L11.06 6a.5.5 0 1 1 .71-.71l.62.62A5 5 0 1 0 12.5 8h1.07A6 6 0 1 1 8 2z" />
    </svg>
  );
}

// 最小化图标（横线）
export function MinimizeIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M3 8h10v1H3V8z" />
    </svg>
  );
}

// 最大化图标（方框，顶部加粗表示窗口）
export function MaximizeIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M3.5 3h9A1.5 1.5 0 0 1 14 4.5v7A1.5 1.5 0 0 1 12.5 13h-9A1.5 1.5 0 0 1 2 11.5v-7A1.5 1.5 0 0 1 3.5 3zm0 1a.5.5 0 0 0-.5.5v7a.5.5 0 0 0 .5.5h9a.5.5 0 0 0 .5-.5v-7a.5.5 0 0 0-.5-.5h-9z" />
    </svg>
  );
}

// 还原图标（两个重叠方框，表示还原窗口大小）
export function RestoreIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M5.5 1.5A1.5 1.5 0 0 0 4 3v1H3a1.5 1.5 0 0 0-1.5 1.5v7A1.5 1.5 0 0 0 3 14h7a1.5 1.5 0 0 0 1.5-1.5V11.5h1A1.5 1.5 0 0 0 14 10V5.5A1.5 1.5 0 0 0 12.5 4H8V3a1.5 1.5 0 0 0-1.5-1.5h-1zm0 1h1A.5.5 0 0 1 7 3v1H5V3a.5.5 0 0 1 .5-.5zM3 5h9a.5.5 0 0 1 .5.5V10a.5.5 0 0 1-.5.5h-1V6.5A1.5 1.5 0 0 0 9.5 5H2.5V5.5A.5.5 0 0 1 3 5zm6.5 0H12a.5.5 0 0 1 .5.5V10a.5.5 0 0 1-.5.5h-1V6.5A1.5 1.5 0 0 0 9.5 5zM3 6.5h6.5a.5.5 0 0 1 .5.5v5.5a.5.5 0 0 1-.5.5H3a.5.5 0 0 1-.5-.5V7a.5.5 0 0 1 .5-.5z" />
    </svg>
  );
}

// 用户头像图标（圆形人像，用于标题栏用户按钮占位）
export function UserAvatarIcon({
  size = 16,
  className,
}: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 1.5a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13zM5 11.2c.5-1.5 1.7-2.4 3-2.4s2.5.9 3 2.4a5.5 5.5 0 0 1-6 0zm1.5-4.2a1.5 1.5 0 1 1 3 0 1.5 1.5 0 0 1-3 0z" />
    </svg>
  );
}

// 复制图标（用于复制对话消息内容）
export function CopyIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M11.5 1H2.5A1.5 1.5 0 0 0 1 2.5v9a.5.5 0 0 0 1 0v-9a.5.5 0 0 1 .5-.5h9a.5.5 0 0 0 0-1zM13.5 3.5H4A.5.5 0 0 0 3.5 4v9a.5.5 0 0 0 .5.5h9.5a.5.5 0 0 0 .5-.5V4a.5.5 0 0 0-.5-.5zM13 13H4.5V4.5H13V13z" />
    </svg>
  );
}

// 停止（方块）图标：错误提示区「停止」按钮
export function StopIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <rect x="3.5" y="3.5" width="9" height="9" rx="1.5" />
    </svg>
  );
}

// 复制成功图标（对勾）
export function CheckIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M13.5 4.5a.5.5 0 0 1 0 .7l-7 7a.5.5 0 0 1-.7 0l-3-3a.5.5 0 0 1 .7-.7L6 11.3l6.8-6.8a.5.5 0 0 1 .7 0z" />
    </svg>
  );
}

// 文件夹图标（闭合样式）
export function FolderIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M1.5 3.5A1.5 1.5 0 0 1 3 2h2.6c.4 0 .8.2 1 .5l.9 1H13a1.5 1.5 0 0 1 1.5 1.5v7A1.5 1.5 0 0 1 13 13.5H3A1.5 1.5 0 0 1 1.5 12v-8.5zm1.5.5v8.5c0 .3.2.5.5.5h10c.3 0 .5-.2.5-.5V5c0-.3-.2-.5-.5-.5H7.9a1 1 0 0 1-.8-.4l-.9-1.2a.5.5 0 0 0-.4-.3H3.5a.5.5 0 0 0-.5.5z" />
    </svg>
  );
}

// 通用文件图标（文档 + 折角）
export function FileIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M3.5 1.5A1.5 1.5 0 0 0 2 3v10a1.5 1.5 0 0 0 1.5 1.5h9a1.5 1.5 0 0 0 1.5-1.5V5.5c0-.4-.2-.8-.4-1.1L9.9 1.9a1.5 1.5 0 0 0-1.1-.4H3.5zM3 3c0-.3.2-.5.5-.5h5v3a.5.5 0 0 0 .5.5h3v7a.5.5 0 0 1-.5.5H3.5a.5.5 0 0 1-.5-.5V3zm6.5.2 1.8 1.8h-1.8V3.2z" />
    </svg>
  );
}

// 后退箭头（←）
export function ArrowLeftIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8.4 1.9a.5.5 0 0 1 0 .7L4.4 6.6h9a.5.5 0 0 1 0 1h-9l4 4a.5.5 0 0 1-.7.7l-4.8-4.8a.5.5 0 0 1 0-.7l4.8-4.8a.5.5 0 0 1 .7 0z" />
    </svg>
  );
}

// 上级目录箭头（↑）
export function ArrowUpIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M8 1.9a.5.5 0 0 1 .4.2l4.7 4.7a.5.5 0 0 1-.7.7L8.5 3.6v10.4a.5.5 0 0 1-1 0V3.6L3.6 7.5a.5.5 0 0 1-.7-.7L7.6 2.1A.5.5 0 0 1 8 1.9z" />
    </svg>
  );
}

// 上传图标（托盘 + 向上箭头）
export function UploadIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M7.3 1.3a.5.5 0 0 1 .7 0l3 3a.5.5 0 0 1-.7.7L8 2.6 5.7 5a.5.5 0 0 1-.7-.7l2.3-3zM8 2v6h1V2H8z" />
      <path d="M2.5 6A1.5 1.5 0 0 0 1 7.5v6A1.5 1.5 0 0 0 2.5 15h11a1.5 1.5 0 0 0 1.5-1.5v-6A1.5 1.5 0 0 0 13.5 6H12v7.5a.5.5 0 0 1-.5.5H4.5a.5.5 0 0 1-.5-.5V6H2.5z" />
    </svg>
  );
}

// 下载图标（托盘 + 向下箭头）
export function DownloadIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M7.3 9.7a.5.5 0 0 1 .7 0l3 3a.5.5 0 0 1-.7.7L8 10.9 5.7 13.4a.5.5 0 0 1-.7-.7l2.3-3zM7 0h2v8H7V0z" />
      <path d="M2.5 6A1.5 1.5 0 0 0 1 7.5v6A1.5 1.5 0 0 0 2.5 15h11a1.5 1.5 0 0 0 1.5-1.5v-6A1.5 1.5 0 0 0 13.5 6H12v7.5a.5.5 0 0 1-.5.5H4.5a.5.5 0 0 1-.5-.5V6H2.5z" />
    </svg>
  );
}

// 新建文件夹图标（文件夹 + 加号）
export function FolderPlusIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M1.5 3.5A1.5 1.5 0 0 1 3 2h2.6c.4 0 .8.2 1 .5l.9 1H13a1.5 1.5 0 0 1 1.5 1.5v3.9a4 4 0 0 0-1-.5V5c0-.3-.2-.5-.5-.5H7.9a1 1 0 0 1-.8-.4l-.9-1.2a.5.5 0 0 0-.4-.3H3.5a.5.5 0 0 0-.5.5v8.9c0 .3.2.5.5.5h2.6a4 4 0 0 0 .3 1H3A1.5 1.5 0 0 1 1.5 12v-8.5z" />
      <path d="M11.5 8a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7zm0 1a.5.5 0 0 1 .5.5V11h1.5a.5.5 0 0 1 0 1H12v1.5a.5.5 0 0 1-1 0V12H9.5a.5.5 0 0 1 0-1H11V9.5a.5.5 0 0 1 .5-.5z" />
    </svg>
  );
}

// 右向箭头（目录树展开指示，展开态由 CSS 旋转）
export function ChevronRightIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M5.9 2.1a.5.5 0 0 1 .7 0l5 5c.2.2.2.5 0 .7l-5 5a.5.5 0 0 1-.7-.7L10.6 7.5 5.9 2.8a.5.5 0 0 1 0-.7z" />
    </svg>
  );
}

// 向上小箭头（展开面板提示）
export function ChevronUpIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg {...base(size, className)}>
      <path d="M13.1 11.1a.5.5 0 0 1-.7 0L8 6.7l-4.4 4.4a.5.5 0 0 1-.7-.7l4.8-4.8a.5.5 0 0 1 .7 0l4.7 4.8a.5.5 0 0 1 0 .7z" />
    </svg>
  );
}

// 活动/脉搏图标（性能状态视图）
export function ActivityIcon({ size = 16, className }: IconProps): JSX.Element {
  return (
    <svg
      width={size}
      height={size}
      className={className}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.5}
      strokeLinecap="round"
      strokeLinejoin="round"
      xmlns="http://www.w3.org/2000/svg"
    >
      <path d="M1.5 8h3l1.5-4.5 3 9 1.5-4.5h4" />
    </svg>
  );
}
