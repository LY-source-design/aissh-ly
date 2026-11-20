---
name: linux-health-check
description: Linux 服务器健康巡检。当用户要求查看服务器状态、体检、负载/内存/磁盘是否正常时使用
---

# Linux 服务器健康巡检

适用角色：只读诊断。按以下顺序逐步执行，每一步都通过 executeCommand 工具执行并分析输出：

1. **基础信息**：`cat /etc/os-release`、`uname -a`、`uptime`、`w`，确认系统版本与当前登录负载
2. **CPU**：`top -bn1 | head -20`（或 `vmstat 1 3` 看 r 队列与 io 等待），确认 CPU 是否打满
3. **内存**：`free -h`，关注 available 列而非 free 列
4. **磁盘**：`df -h` + `df -i`，容量与 inode 双查，防止 inode 耗尽误判为空间不足
5. **资源大户**：`ps aux --sort=-%cpu | head -10`、`ps aux --sort=-%mem | head -10`，定位异常进程
6. **近期系统错误**：`journalctl -p err -n 20 --no-pager`，发现隐藏故障线索

## 阈值判定

- load 持续超过 CPU 核数 → 异常，结合 `vmstat` 的 r 列与 iowait 定位是计算密集型还是 IO 等待
- 磁盘使用 > 80% → 异常，建议按 disk-cleanup 清理
- available 内存 < 总量 10% → 异常，定位内存大户进程

## 输出格式

- **结论**：整体健康度（正常 / 关注 / 异常）
- **关键证据**：指标表（load / CPU / 内存 available / 磁盘使用率 / inode）
- **风险**：触发阈值的项及可能后果
- **建议下一步**：针对异常项的具体动作（清理磁盘、重启服务、扩容等；变更类操作说明应交由 sshChangeAgent 执行）
