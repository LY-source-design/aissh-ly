#!/usr/bin/env node
// inject.mjs — web/dist → dist，并在 index.html 首个 module script 前注入 ipc-bridge.js
//
// 幂等：重复执行结果一致；匹配失败即报错退出，不静默产出无补丁包。

import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const APP_ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const WEB_DIST = join(APP_ROOT, "web", "dist");
const OUT_DIR = join(APP_ROOT, "dist");
const BRIDGE_JS = join(APP_ROOT, "build", "ipc-bridge.js");

const fail = (msg) => {
  console.error(`❌ ${msg}`);
  process.exit(1);
};

if (!existsSync(WEB_DIST)) fail(`未找到 ${WEB_DIST}，请先执行 npm run build:web`);
if (!existsSync(BRIDGE_JS)) fail(`未找到 ${BRIDGE_JS}，请先执行 npm run build:bridge`);

// 1) 拷贝前端产物
rmSync(OUT_DIR, { recursive: true, force: true });
mkdirSync(OUT_DIR, { recursive: true });
cpSync(WEB_DIST, OUT_DIR, { recursive: true });

// 2) 拷贝补丁脚本
cpSync(BRIDGE_JS, join(OUT_DIR, "ipc-bridge.js"));

// 3) 注入 <script src="/ipc-bridge.js">（须位于首个 module script 之前）
const INDEX_HTML = join(OUT_DIR, "index.html");
if (!existsSync(INDEX_HTML)) fail(`未找到 ${INDEX_HTML}，前端产物结构异常`);

let html = readFileSync(INDEX_HTML, "utf8");
const PATCH = '<script src="/ipc-bridge.js"></script>';
const MODULE_MARK = "<script type=\"module\"";

if (!html.includes(PATCH)) {
  const idx = html.indexOf(MODULE_MARK);
  if (idx === -1) {
    fail(`dist/index.html 中未找到 ${MODULE_MARK} 入口，无法注入补丁`);
  }
  html = html.slice(0, idx) + PATCH + html.slice(idx);
  writeFileSync(INDEX_HTML, html);
  console.log("✅ 已注入补丁 script 于 module script 之前");
} else {
  console.log("ℹ️ 补丁 script 已存在，跳过注入");
}

console.log(`✅ inject 完成：${OUT_DIR}`);
