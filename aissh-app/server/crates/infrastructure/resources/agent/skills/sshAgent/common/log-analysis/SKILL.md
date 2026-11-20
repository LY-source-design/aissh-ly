---
name: log-analysis
description: 服务器日志采集与错误模式分析。当用户要求看日志、分析报错、排查异常记录时使用
---

# 日志采集与错误分析

适用角色：只读诊断。`<日志路径>` 为参数化占位，按任务替换（如 `/var/log/nginx/error.log`、应用日志路径）。每步通过 executeCommand 工具执行并分析输出：

1. **定位日志文件**：`ls -lth /var/log/ | head -20`，确认目标日志路径与更新时间
2. **系统日志**：`journalctl --since "2 hours ago" -p warning --no-pager | tail -100`，看近期警告及以上级别
3. **应用错误聚合**：`grep -iE "error|exception|fatal" <日志路径> | tail -50`，抽取错误行
4. **上下文时间线**：`tail -n 200 <日志路径>`，还原错误发生前后的完整上下文
5. **Web 访问日志状态码统计**（nginx/apache）：`awk '{print $9}' /var/log/nginx/access.log | sort | uniq -c | sort -rn | head`，看 5xx / 4xx 占比
6. **认证安全**：`grep -E "Failed password|Invalid user" /var/log/secure | tail -20`（CentOS/RHEL；Ubuntu/Debian 用 `journalctl -u ssh`），排查暴力破解

## 输出格式

- **结论**：错误 Top 模式及可疑根因
- **关键证据**：首次 / 末次出现时间、关键堆栈或报错行摘录
- **风险**：错误影响面推断（如 5xx 突增 → 服务不可用；Failed password 激增 → 爆破风险）
- **建议下一步**：针对性动作（修复配置、封禁 IP、扩容、重启服务等；变更类操作说明应交由 sshChangeAgent 执行）
