---
name: ssh-diagnosis
description: SSH 连通性诊断与登录失败排查。当用户反馈连不上服务器、登录被拒或连接超时时使用
---

# SSH 连通性诊断

按以下顺序逐步排查，每一步都通过 executeCommand 工具执行并分析输出：

1. **网络可达性**：`ping -c 3 <host>`，确认主机是否在线
2. **端口连通性**：`telnet <host> 22` 或 `nc -zv <host> 22`，确认 22 端口是否开放
3. **服务状态**：`systemctl status sshd`，确认 SSH 服务是否运行
4. **防火墙**：`iptables -L -n | grep 22`，确认防火墙未拦截
5. **认证日志**：`tail -n 50 /var/log/secure`（CentOS/RHEL）
   或 `journalctl -u ssh -n 50`（Ubuntu/Debian），定位登录失败原因

## 常见结论

- 端口不通 → 服务未启动或防火墙拦截
- 日志出现 `Connection closed by authenticating user` → 认证配置或密钥问题
- 日志出现 `Too many authentication failures` → 并发连接数超限，检查 MaxStartups
