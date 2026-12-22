-- mirgit 初始 schema：平台条目、全局设置、认证口令、仓库缓存。
-- 平台敏感字段（令牌）存于本库；库文件位于数据目录（容器内 /app/data）。

CREATE TABLE IF NOT EXISTS platforms (
    id            TEXT PRIMARY KEY,
    sort_order    INTEGER NOT NULL DEFAULT 0,
    name          TEXT NOT NULL,
    username      TEXT NOT NULL DEFAULT '',
    base_url      TEXT NOT NULL DEFAULT '',
    web_url       TEXT NOT NULL DEFAULT '',
    token         TEXT NOT NULL DEFAULT '',
    web_token     TEXT NOT NULL DEFAULT '',
    proxy_id      TEXT,
    team_prefix   TEXT NOT NULL DEFAULT '',
    org_map       TEXT NOT NULL DEFAULT '[]',
    platform_type TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS auth (
    id            INTEGER PRIMARY KEY CHECK (id = 1),
    password_hash TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS repo_cache (
    platform_id TEXT NOT NULL,
    repos       TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (platform_id)
);
