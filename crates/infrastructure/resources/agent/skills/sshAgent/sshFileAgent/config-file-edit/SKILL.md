---
name: config-file-edit
description: 远程服务器配置文件（nginx/ssh/cron/systemd 等）的编辑规范。当需要修改配置局部项、写 crontab、调整服务参数时使用
---

# 配置文件精准编辑规范

适用角色：文件写入。修改 nginx / ssh / cron / systemd 等配置文件时遵循本规范：

## 1. 全读目标配置

1. `readFile` 读取目标配置全文，先看清现有结构与缩进风格
2. `truncated=true` 时先调大 `maxBytes` 重读，禁止基于截断内容编辑

## 2. 精准定位编辑串

1. `editFile` 的 `oldString` 必须包含**唯一上下文**（建议整行复制原配置）
2. 匹配多处时：要么补足上下文使其唯一，要么显式 `replaceAll=true`（确认所有匹配处都该被替换）
3. 保持原文件缩进与注释风格，不做无关的格式化改动

## 3. 改前备份

1. `readFile` 取原文
2. `writeFile` 将原文写入 `<path>.bak.<年月日时分秒>`（如 `/etc/nginx/nginx.conf.bak.20260101120000`）
3. 备份路径要写进最终报告

## 4. 语法校验

经 `executeCommand` 执行对应校验命令：

- nginx：`nginx -t`
- sshd：`sshd -t`
- systemd unit：`systemd-analyze verify <unit>`
- cron：`crontab -` 相关语法自查（crontab 文件本身无校验命令，改动后核对行格式）

## 5. 校验失败处置

1. 从 `.bak` 备份用 `writeFile` 恢复原文件
2. 回读确认恢复成功
3. 报告失败原因与恢复结果，不要反复试错

## 6. 校验通过后

1. 报告变更项（改了哪个配置段、生效范围）
2. 提醒用户：重启 / reload 服务等运行时操作应交由 sshChangeAgent 执行，本 agent 不越界
