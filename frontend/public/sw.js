// MirGit Service Worker：仅缓存同源静态资源，API 请求一律走网络。
// - 页面导航：网络优先，失败时回退缓存（离线可用，部署更新后刷新生效）；
// - 其它静态资源：缓存优先（Astro 产物带内容指纹，URL 变化即绕过旧缓存）。
// 静态资源变更时同步 bump 版本号，激活阶段会清理旧版本缓存。
const CACHE_NAME = "mirgit-static-v1";

self.addEventListener("install", () => {
  self.skipWaiting();
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((key) => key !== CACHE_NAME).map((key) => caches.delete(key))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET") return;

  const url = new URL(request.url);
  // 跨域与 API 请求不拦截：直接放行到网络，也不写入缓存
  if (url.origin !== self.location.origin || url.pathname.startsWith("/api/")) return;

  if (request.mode === "navigate") {
    event.respondWith(
      fetch(request)
        .then((response) => {
          if (response.ok) {
            const copy = response.clone();
            caches.open(CACHE_NAME).then((cache) => cache.put(request, copy));
          }
          return response;
        })
        .catch(() =>
          caches.match(request).then((cached) => {
            if (cached) return cached;
            return new Response("离线：资源不可用", {
              status: 503,
              headers: { "Content-Type": "text/plain; charset=utf-8" },
            });
          }),
        ),
    );
    return;
  }

  event.respondWith(
    caches.open(CACHE_NAME).then(async (cache) => {
      const cached = await cache.match(request);
      if (cached) return cached;
      const response = await fetch(request);
      if (response.ok) cache.put(request, response.clone());
      return response;
    }),
  );
});
