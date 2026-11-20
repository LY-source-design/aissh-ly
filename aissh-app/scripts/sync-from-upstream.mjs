#!/usr/bin/env node
// sync-from-upstream.mjs — 从 ../aissh-client、../aissh-server-rust 刷新 aissh-app 内部快照
//
// 快照口径（初始化后 aissh-app 与上游目录无任何路径/构建依赖）：
//   web/    ← ../aissh-client 的 src/ public/ *.json *.ts *.html .gitignore
//             （排除 src-tauri/ dist/ node_modules/ .git/ .idea/ .vscode/）
//   server/ ← ../aissh-server-rust 的 Cargo.toml Cargo.lock crates/ .gitignore
//             （排除 target/ .git/ .idea/ .trae/ data/）
//
// 覆盖式拷贝，幂等；上游不存在时明确报错提示手动放置。

import { cpSync, existsSync, readdirSync, rmSync, statSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const APP_ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const CLIENT_DIR = join(APP_ROOT, "..", "aissh-client");
const SERVER_DIR = join(APP_ROOT, "..", "aissh-server-rust");

const fail = (msg) => {
  console.error(`❌ ${msg}`);
  process.exit(1);
};

/** 递归拷贝目录，exclude 命中路径任一片段即跳过 */
function copyDirFiltered(src, dest, exclude) {
  if (!existsSync(src)) fail(`源目录不存在: ${src}`);
  cpSync(src, dest, {
    recursive: true,
    force: true,
    filter: (from) => {
      const rel = from.slice(src.length).replace(/\\/g, "/");
      if (rel === "") return true;
      const segments = rel.split("/").filter(Boolean);
      return !segments.some((s) => exclude.includes(s));
    },
  });
}

/** 拷贝单文件（存在才拷） */
function copyFile(src, dest) {
  if (!existsSync(src)) {
    console.warn(`⚠️ 跳过不存在的文件: ${src}`);
    return;
  }
  cpSync(src, dest);
}

/** 清空目标目录（不存在则创建） */
function resetDir(dir) {
  rmSync(dir, { recursive: true, force: true });
}

// ---------- web/ ← aissh-client ----------
console.log("==> 同步 web/ ← ../aissh-client");
if (!existsSync(CLIENT_DIR)) {
  fail(
    `未找到上游前端目录 ${CLIENT_DIR}\n` +
      `   请手动将 aissh-client 的快照内容放置到 ${join(APP_ROOT, "web")}：\n` +
      `   需要 src/ public/ index.html package.json package-lock.json tsconfig*.json vite.config.ts`
  );
}
{
  const dest = join(APP_ROOT, "web");
  resetDir(dest);
  copyDirFiltered(join(CLIENT_DIR, "src"), join(dest, "src"), [
    "node_modules",
    ".git",
  ]);
  copyDirFiltered(join(CLIENT_DIR, "public"), join(dest, "public"), [
    "node_modules",
    ".git",
  ]);
  // 顶层文件：*.json（package/package-lock/tsconfig）*.ts *.html .gitignore
  for (const name of readdirSync(CLIENT_DIR)) {
    const full = join(CLIENT_DIR, name);
    if (!statSync(full).isFile()) continue;
    if (
      name.endsWith(".json") ||
      name.endsWith(".ts") ||
      name.endsWith(".html") ||
      name === ".gitignore"
    ) {
      copyFile(full, join(dest, name));
    }
  }
}

// ---------- server/ ← aissh-server-rust ----------
console.log("==> 同步 server/ ← ../aissh-server-rust");
if (!existsSync(SERVER_DIR)) {
  fail(
    `未找到上游后端目录 ${SERVER_DIR}\n` +
      `   请手动将 aissh-server-rust 的快照内容放置到 ${join(APP_ROOT, "server")}：\n` +
      `   需要 Cargo.toml Cargo.lock crates/（含 infrastructure/resources）`
  );
}
{
  const dest = join(APP_ROOT, "server");
  resetDir(dest);
  copyDirFiltered(join(SERVER_DIR, "crates"), join(dest, "crates"), [
    "target",
    ".git",
    ".idea",
    ".trae",
  ]);
  for (const name of ["Cargo.toml", "Cargo.lock", ".gitignore"]) {
    copyFile(join(SERVER_DIR, name), join(dest, name));
  }
}

console.log("✅ 快照同步完成：web/ 与 server/ 已脱离上游独立存在");
