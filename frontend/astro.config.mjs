// @ts-check
import { defineConfig } from "astro/config";

// 开发期 dev server 将 /api 代理到本地 axum 服务（生产由 rust-embed 同源提供）。
// astro 的 server 配置不透出 vite 的 proxy 字段，这里经 vite 兼容字段注入。
export default defineConfig({
  server: {
    // 双栈监听：浏览器对 localhost 可能解析为 ::1 或 127.0.0.1，两者都要可达。
    host: "::",
    port: 5173,
  },
  vite: {
    server: {
      proxy: {
        "/api": {
          target: "http://127.0.0.1:18686",
          changeOrigin: true,
        },
      },
    },
  },
  build: {
    inlineStylesheets: "auto",
  },
});
