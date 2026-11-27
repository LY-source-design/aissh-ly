# AISsh

AI 驱动的 SSH 智能管理平台：Rust 服务端 + Tauri 桌面客户端，提供 SSH 连接管理、Web 终端、远程文件管理，以及内置的 AI 对话代理（ReAct 责任链 + MCP 工具 + 子代理 + 长期记忆）。

## 目录结构

```
aissh-server-rust
├── crates/                    # Rust 服务端（workspace）
│   ├── app/                   # 启动入口：配置加载 → 装配 → axum serve (0.0.0.0:8080)
│   ├── tigger/                # HTTP/WS 路由层、UiSocketHub
│   ├── domain/                # 领域层：agent(armory/matter/mcp 工具)、ssh、memory
│   ├── infrastructure/        # 基础设施：russh/SFTP 适配、SQLite 仓储、LLM 网关
│   ├── agent_runtime/         # AI Agent ReAct 执行节点/责任链
│   ├── api/                   # API 定义
│   └── types/                 # 公共类型
├── aissh-client/              # Tauri 2 + React 桌面终端客户端（xterm.js）
└── aissh-app/                 # Tauri 2 桌面应用（内嵌 server/ + web UI + bridge）
    ├── server/                # 内嵌的 Rust 服务端副本
    ├── web/                   # React 前端
    ├── src/                   # bridge（Tauri IPC WebSocket 通道）
    └── src-tauri/             # Tauri 壳
```

## 功能特性

- **SSH 管理**：连接配置 SQLite 持久化，凭据 AES-256-GCM 加密存储
- **Web 终端**：xterm.js 实时终端，SFTP 远程文件管理器
- **AI Agent**：ReAct 执行链，MCP 工具集（SSH 执行、文件读写/编辑、方案选择 choose、审批 approval）、子代理调度、skills 加载
- **记忆体系**：会话记忆 + 长期记忆（embedding 召回 + jieba 分词）
- **上下文工程**：意图判断、里程碑、最近输入、系统信息等 context provider
- **安全防护**：命令执行与文件操作拦截规则（CommandGuard / FileGuard）
- **UI 交互**：工具执行中的人机选择通道（UiChoiceChannel）

## 技术栈

- **服务端**：Rust + axum + tokio + russh + rusqlite(bundled) + aes-gcm + rig/rmcp
- **客户端**：TypeScript + React 19 + Vite + Tauri 2 + xterm.js

## 快速开始

### 1. 启动服务端

```bash
cargo run --release -p app
# Server running at http://localhost:8080
```

### 2. 启动桌面客户端（连接服务端）

```bash
cd aissh-client
npm install
npm run tauri dev
```

客户端默认连接 `http://localhost:8080`（见 `src/lib/api.ts`），请先启动服务端。

### 3. 启动桌面应用（内嵌服务端，独立运行）

```bash
cd aissh-app
npm install
npm --prefix web install
npm run dev            # 构建前端 + bridge 并启动 tauri dev
# 或打包 release（不带 bundle）
npm run build:release
```

## 环境变量配置

仓库与配置文件（`crates/infrastructure/resources/*.yml`）中不存放任何明文密钥，统一以 `${VAR}` 占位符引用环境变量，运行前请在环境中提供真实值：

| 环境变量 | 用途 | 引用位置 |
|---|---|---|
| `AISSH_MAIN_LLM_API_KEY` | SSH Agent 主模型 API 密钥 | `ssh-agent.yml`（ai-api） |
| `AISSH_SUB_LLM_API_KEY` | 子智能体 / 工作流 / embedding 模型 API 密钥 | `ssh-agent.yml`（embedding-api）、`sub-agent-demo.yml`、`sequential-blog-workflow.yml`、`parallel-blog-workflow.yml`、`loop-code-workflow.yml`、`crates/domain/tests/test_rig_api.rs` |
| `AISSH_SKILLS_LLM_API_KEY` | Skills Agent 模型 API 密钥 | `skills-agent.yml` |
| `AISSH_QIANFAN_MCP_TOKEN` | 百度千帆 web-search MCP 鉴权 Token | `ssh-agent.yml`、`sequential-blog-workflow.yml`、`parallel-blog-workflow.yml`、`loop-code-workflow.yml` |

配置示例：

```bash
# Windows (PowerShell)
$env:AISSH_MAIN_LLM_API_KEY = "sk-..."
$env:AISSH_QIANFAN_MCP_TOKEN = "bce-v3/..."

# Linux / macOS
export AISSH_MAIN_LLM_API_KEY="sk-..."
export AISSH_QIANFAN_MCP_TOKEN="bce-v3/..."
```

> 本地含明文密钥的调试配置请使用 `*.local.yml`（已被 `.gitignore` 忽略），切勿提交。

## 说明

- `data/`（SQLite 数据库、密钥）与 `.trae/`、`*.pem` 均为运行时/本地文件，已加入 `.gitignore`，请勿提交
- SSH 私钥支持 OpenSSH 与 PKCS#1/PKCS#8 PEM 格式
- Agent 配置通过 YAML 加载，LLM 网关与 embedding 由 `infrastructure` 层实现
