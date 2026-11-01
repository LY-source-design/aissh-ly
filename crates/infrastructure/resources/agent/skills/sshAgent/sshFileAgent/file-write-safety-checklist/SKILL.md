---
name: file-write-safety-checklist
description: 文件写入安全红线。执行任何 writeFile/editFile/appendFile 前必须使用
---

# 文件写入安全红线

适用角色：文件写入。执行任何 `writeFile` / `editFile` / `appendFile` 前必须逐项自检：

## 1. 敏感路径（系统会拦截，不要尝试绕过）

`/etc/passwd`、`/etc/shadow`、`/etc/sudoers`、`/etc/fstab`、`/boot/`、`/dev/`、`/proc/`、`/sys/`、`.ssh/`

- 命中上述路径时工具会挂起并弹出前端审批面板，**等用户批准**
- 严禁换路径、换写法（如先写 /tmp 再 mv）规避审批

## 2. 不写二进制文件

- `readFile` 读出的 content 含大量乱码（U+FFFD 替换符）即停止操作
- 配置文件、脚本、文本才是本工具的适用范围

## 3. 覆盖前必须留备份

- 覆盖系统关键配置（nginx、ssh、systemd 等）前，必须先 `readFile` 原文并 `writeFile` 到 `<path>.bak.<时间戳>`
- 无备份不覆盖

## 4. 谨慎写执行期活跃文件

- 数据库文件、正在被服务写入的日志等执行期活跃文件不要直接覆盖
- 日志确需追加时也应先确认轮转策略，避免与 logrotate 冲突

## 5. 职责边界

- 删除文件、重启服务、安装软件等非文件类操作不归本 agent，应交 sshChangeAgent
- 只做派发描述中明确的文件读写任务，不扩大范围

## 输出格式（安全报告模板）

- **写入路径**：规范化后的绝对路径
- **写入字节数**：工具返回的 `bytesWritten`（或 `replacements`）
- **备份位置**：`.bak` 文件路径（无备份写「无」）
- **验证结果**：回读关键行 / `ls -l` / 语法校验输出
