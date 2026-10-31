---
name: service-troubleshooting
description: 系统服务（nginx/docker/mysql/redis 等）故障排查。当用户反馈服务无法访问、启动失败、状态异常时使用
---

# 系统服务故障排查

适用角色：只读诊断。`<svc>` 为参数化服务名（如 nginx、docker、mysql、redis），按任务替换。每步通过 executeCommand 工具执行并分析输出：

1. **服务状态**：`systemctl status <svc> --no-pager`，看 active/failed/inactive 及日志尾部
2. **单元日志**：`journalctl -u <svc> -n 100 --no-pager`，定位报错行与 ExitCode
3. **启动失败详情**：`systemctl cat <svc>` + `journalctl -u <svc> -b --no-pager | tail -50`，确认单元定义与本次启动失败原因
4. **配置校验**（按服务类型选用）：`nginx -t`、`apachectl configtest`、`sshd -t`
5. **端口监听**：`ss -lntp | grep :<port>`，确认进程与端口绑定、端口是否被其他进程占用
6. **进程与依赖**：`ps aux | grep <svc>`、`systemctl list-dependencies <svc> --no-pager`

## 常见结论映射

- failed → 看 journal 中的 ExitCode / 报错堆栈，定位失败原因
- inactive → 未启动（启动类修复应交由 sshChangeAgent 执行）
- 端口已被占 → 端口冲突，找出占用进程再决定处理方案
- config 语法错 → 定位到具体配置行，给出修正建议

## 输出格式

- **结论**：服务故障点（如"配置语法错误导致启动失败"）
- **关键证据**：status / journal / 端口绑定的关键输出摘录
- **风险**：当前不可用影响面（如网站 502、数据库无法连接）
- **建议下一步**：修复类操作明确说明应交由 sshChangeAgent 执行，并给出具体修复命令建议
