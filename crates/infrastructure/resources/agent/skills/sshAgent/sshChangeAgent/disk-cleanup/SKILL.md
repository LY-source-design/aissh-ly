---
name: disk-cleanup
description: 磁盘空间清理。当巡检发现磁盘使用率过高、用户要求清理磁盘时使用。含前后对比与验证
---

# 磁盘空间清理

适用角色：变更执行（低危，需谨慎）。按「前置检查 → 逐项清理 → 验证」执行，每步通过 executeCommand 工具执行并分析输出：

## 1. 前置检查（只读）

- `df -h`、`df -i`：记录清理前容量与 inode 基线
- `journalctl --disk-usage`：看日志占用
- `du -xh --max-depth=1 / 2>/dev/null | sort -rh | head -15`：定位根目录大户
- `du -sh /var/log /var/cache /tmp 2>/dev/null`：重点目录占用

## 2. 清理动作（按风险从低到高，逐项执行并报告释放量）

1. `journalctl --vacuum-size=200M`：日志瘦身
2. 包管理器缓存：`apt-get clean`（Debian/Ubuntu）或 `yum clean all`（RHEL/CentOS）
3. 陈旧临时文件：先 `find /tmp -type f -mtime +7` 列出确认，再 `-delete`
4. 旧轮转日志：`find /var/log -name "*.gz" -mtime +30` 列出确认后删除

## 3. 需用户确认后才执行

- `docker system prune -f`、大范围 `find ... -delete`、删除任何业务数据目录
- 以上必须经父 agent 走 choose 工具推送选项、用户确认后再执行

## 4. 红线

- 不执行 `rm -rf /`，不删除活跃文件（正被进程打开、正在写入的日志）
- 不删除业务数据目录

## 5. 验证

- 再次执行 `df -h`，输出清理前后对比表

## 输出格式

- **结论**：清理完成情况与总释放空间
- **关键证据**：清理前后磁盘对比表、各项释放量
- **风险**：不可逆事项说明（已删除内容无法恢复）
- **建议下一步**：若仍空间不足，建议扩容或迁移数据
