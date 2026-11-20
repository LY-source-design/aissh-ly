import { fileURLToPath } from "node:url";

import { defineConfig } from "vite";

// 把 src/bridge.ts 打成单文件 IIFE，产物为 build/ipc-bridge.js。
// 经典 script 先于 module script 执行，故补丁必先于业务代码生效。
export default defineConfig({
  build: {
    outDir: "build",
    emptyOutDir: true,
    target: "es2020",
    lib: {
      entry: fileURLToPath(new URL("./src/bridge.ts", import.meta.url)),
      name: "IpcBridge",
      formats: ["iife"],
      fileName: () => "ipc-bridge.js",
    },
  },
});
