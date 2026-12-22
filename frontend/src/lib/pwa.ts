// 注册 Service Worker（仅静态资源缓存）：仅生产构建注册，避免 Astro dev 热更新被缓存干扰；
// HTTP 等非安全上下文注册失败时静默忽略。
if (import.meta.env.PROD && "serviceWorker" in navigator) {
  window.addEventListener("load", () => {
    navigator.serviceWorker.register("/sw.js").catch(() => {});
  });
}
