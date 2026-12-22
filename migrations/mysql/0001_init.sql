-- mirgit 初始 schema：平台条目、全局设置、认证口令、仓库缓存（MySQL）。
-- 平台敏感字段（令牌）存于本库。
-- 主键列用 VARCHAR（MySQL 不允许无长度 TEXT 作主键）；非主键长文本用 TEXT/LONGTEXT
-- （MySQL 的 TEXT 列不支持 DEFAULT，写入语句始终显式给出所有值）。

CREATE TABLE IF NOT EXISTS platforms (
    id            VARCHAR(64) PRIMARY KEY,
    sort_order    BIGINT NOT NULL DEFAULT 0,
    name          VARCHAR(255) NOT NULL,
    username      VARCHAR(255) NOT NULL DEFAULT '',
    base_url      TEXT NOT NULL,
    web_url       TEXT NOT NULL,
    token         TEXT NOT NULL,
    web_token     TEXT NOT NULL,
    proxy_id      VARCHAR(255) NULL,
    team_prefix   VARCHAR(255) NOT NULL DEFAULT '',
    org_map       TEXT NOT NULL,
    platform_type VARCHAR(32) NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    `key`   VARCHAR(255) PRIMARY KEY,
    `value` TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS auth (
    id            INT PRIMARY KEY CHECK (id = 1),
    password_hash TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS repo_cache (
    platform_id VARCHAR(64) PRIMARY KEY,
    repos       LONGTEXT NOT NULL
);
