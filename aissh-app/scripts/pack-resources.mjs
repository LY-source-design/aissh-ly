// 打包 resources 为可分发 zip（aissh-resources.zip），并同步到 release 产物目录（若已存在）。
// 应用首次启动会把它解压到 app_data_dir/resources；之后每次启动都读磁盘，用户可自行修改。
import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, statSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const src = resolve(root, "server/crates/infrastructure/resources");
const out = resolve(root, "aissh-resources.zip");

if (!existsSync(src)) {
  console.error(`❌ 未找到资源目录: ${src}`);
  process.exit(1);
}

if (process.platform === "win32") {
  execFileSync(
    "powershell",
    [
      "-NoProfile",
      "-Command",
      `Compress-Archive -Path '${src}\\*' -DestinationPath '${out}' -Force`,
    ],
    { stdio: "inherit" },
  );
} else {
  execFileSync("zip", ["-r", "-q", out, "."], { cwd: src, stdio: "inherit" });
}

console.log(`✅ 资源包: ${out} (${(statSync(out).size / 1024).toFixed(1)} KB)`);

// release 产物目录已存在时顺带同步，分发时 exe 与 zip 放同一目录即可
const releaseDir = resolve(root, "src-tauri/target/release");
if (existsSync(releaseDir)) {
  const dst = resolve(releaseDir, "aissh-resources.zip");
  copyFileSync(out, dst);
  console.log(`✅ 已同步到: ${dst}`);
}
