---
name: network-diagnosis
description: 网络连通性、DNS、路由、端口与连接状态诊断。当用户反馈网络不通、访问超时、连接异常时使用
---

# 网络连通与性能诊断

适用角色：只读诊断。`<host>`、`<domain>`、`<port>`、`<url>` 为参数化占位，按任务替换。按分层自上而下定位，每步通过 executeCommand 工具执行并分析输出：

1. **DNS**：`dig +short <domain>`（无 dig 用 `nslookup <domain>`），确认域名解析是否正常
2. **出网 / 时延**：`ping -c 3 <host>`，确认主机在线与网络时延
3. **端口 / 应用层**：`nc -zv <host> <port>`；HTTP 场景用 `curl -sS -o /dev/null -w "%{http_code} %{time_total}\n" <url>` 看状态码与总耗时
4. **路由**：`ip route`、`traceroute -m 10 <host>`，定位路由断点
5. **连接状态**：`ss -s`、`ss -nt | awk '{print $1}' | sort | uniq -c | sort -rn`，关注 TIME_WAIT / CLOSE_WAIT 堆积
6. **网卡与防火墙**：`ip -s link`（看收发包与丢包）、`iptables -L -n | head -30`

## 输出格式

- **结论**：分层定位结果（DNS → 路由 → 端口 → 应用，哪一层断开）
- **关键证据**：各层命令输出的时延、状态码、连接数等数据
- **风险**：如丢包、CLOSE_WAIT 堆积预示的连接泄漏
- **建议下一步**：针对性动作（改 DNS、放行防火墙、重启异常服务等；变更类操作说明应交由 sshChangeAgent 执行）
