//! 仓库列表缓存存储：数据库 `repo_cache` 表为主数据，Redis / Valkey 为可选同步缓存。
//!
//! - 写路径（刷新仓库、更新详情、删除仓库、更新镜像列表、删除平台）：先写数据库
//!   `repo_cache` 表（入库），再同步更新 Redis / Valkey Hash `mirgit:repo_cache`；
//!   未配置缓存 URL 时跳过第二步。Redis 写失败仅记警告，不回滚已入库的数据。
//! - 启动读路径：从数据库全量加载（真源）；配置 Redis / Valkey 时把数据库内容
//!   回填到 Hash（清除陈旧字段），回填失败仅记警告。
//!
//! 进程内 `AppStateHolder.repos_cache` 始终是读热缓存；本模块只负责持久快照与
//! 外部缓存的读写。

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Context as _;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};

use crate::db::{self, DbPool};
use crate::models::RepoSummary;

/// Redis / Valkey Hash 键：field = platform_id，value = 仓库列表 JSON。
pub const REDIS_KEY: &str = "mirgit:repo_cache";

/// 仓库列表缓存：数据库为主数据，可选同步 Redis / Valkey。
#[derive(Clone)]
pub struct RepoCache {
    db: DbPool,
    redis: Option<RedisCache>,
}

#[derive(Clone)]
struct RedisCache {
    manager: ConnectionManager,
    key: String,
}

impl RepoCache {
    /// 按配置连接缓存后端：`cache_url` 为空时仅使用数据库；否则连接 Redis / Valkey。
    /// 已配置但连接失败时返回错误（启动失败，配置错误应显式暴露）。
    pub async fn connect(pool: &DbPool, cache_url: Option<&str>) -> anyhow::Result<Self> {
        let Some(url) = cache_url.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(Self {
                db: pool.clone(),
                redis: None,
            });
        };
        let normalized = normalize_cache_url(url)?;
        let client = redis::Client::open(normalized.as_str()).context("解析缓存 URL 失败")?;
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(Duration::from_secs(5)))
            .set_number_of_retries(2);
        let manager = ConnectionManager::new_with_config(client, config)
            .await
            .map_err(|e| anyhow::anyhow!("连接缓存服务（Redis / Valkey）失败：{e}"))?;
        Ok(Self {
            db: pool.clone(),
            redis: Some(RedisCache {
                manager,
                key: REDIS_KEY.to_string(),
            }),
        })
    }

    /// 后端类型名（用于启动日志，不含含密码的 URL）。
    pub fn backend(&self) -> &'static str {
        if self.redis.is_some() {
            "database+redis"
        } else {
            "database"
        }
    }

    /// 从数据库全量加载（真源）；配置 Redis / Valkey 时回填其内容（清除陈旧字段）。
    pub async fn load_all(&self) -> anyhow::Result<HashMap<String, Vec<RepoSummary>>> {
        let map = db::repo_cache::load_all(&self.db).await?;
        if let Some(redis) = &self.redis
            && let Err(e) = sync_redis_all(redis, &map).await
        {
            tracing::warn!("同步仓库缓存到 Redis / Valkey 失败：{e:#}");
        }
        Ok(map)
    }

    /// 保存仓库列表缓存：先写数据库（入库），再同步更新 Redis / Valkey。
    pub async fn save(&self, platform_id: &str, repos: &[RepoSummary]) -> anyhow::Result<()> {
        let json = serde_json::to_string(repos).context("序列化仓库缓存失败")?;
        db::repo_cache::save_json(&self.db, platform_id, &json).await?;
        if let Some(redis) = &self.redis
            && let Err(e) = redis_hset(redis, platform_id, &json).await
        {
            tracing::warn!(%platform_id, "同步仓库缓存到 Redis / Valkey 失败：{e:#}");
        }
        Ok(())
    }

    /// 删除指定平台的缓存：先删数据库行，再删 Redis / Valkey 字段。
    pub async fn delete(&self, platform_id: &str) -> anyhow::Result<()> {
        db::repo_cache::delete(&self.db, platform_id).await?;
        if let Some(redis) = &self.redis
            && let Err(e) = redis_hdel(redis, platform_id).await
        {
            tracing::warn!(%platform_id, "从 Redis / Valkey 删除仓库缓存失败：{e:#}");
        }
        Ok(())
    }
}

/// 用数据库全量内容原子覆盖 Redis Hash（`DEL` + 全部 `HSET` 在一个事务内）。
async fn sync_redis_all(
    redis: &RedisCache,
    map: &HashMap<String, Vec<RepoSummary>>,
) -> anyhow::Result<()> {
    let mut pipe = redis::pipe();
    pipe.atomic();
    pipe.cmd("DEL").arg(redis.key.as_str()).ignore();
    for (platform_id, repos) in map {
        let json = serde_json::to_string(repos).context("序列化仓库缓存失败")?;
        pipe.cmd("HSET")
            .arg(redis.key.as_str())
            .arg(platform_id)
            .arg(json)
            .ignore();
    }
    let mut conn = redis.manager.clone();
    pipe.query_async::<()>(&mut conn)
        .await
        .context("同步缓存失败")?;
    Ok(())
}

async fn redis_hset(redis: &RedisCache, platform_id: &str, json: &str) -> anyhow::Result<()> {
    let mut conn = redis.manager.clone();
    redis::cmd("HSET")
        .arg(redis.key.as_str())
        .arg(platform_id)
        .arg(json)
        .query_async::<()>(&mut conn)
        .await
        .with_context(|| format!("写入平台 {platform_id} 缓存失败"))?;
    Ok(())
}

async fn redis_hdel(redis: &RedisCache, platform_id: &str) -> anyhow::Result<()> {
    let mut conn = redis.manager.clone();
    redis::cmd("HDEL")
        .arg(redis.key.as_str())
        .arg(platform_id)
        .query_async::<()>(&mut conn)
        .await
        .with_context(|| format!("删除平台 {platform_id} 缓存失败"))?;
    Ok(())
}

/// 归一化缓存 URL：Valkey scheme 映射到 Redis 协议；仅接受 Redis 兼容协议。
pub fn normalize_cache_url(url: &str) -> anyhow::Result<String> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("valkey://") {
        return Ok(format!("redis://{rest}"));
    }
    if let Some(rest) = url.strip_prefix("valkeys://") {
        return Ok(format!("rediss://{rest}"));
    }
    if url.starts_with("redis://") || url.starts_with("rediss://") {
        return Ok(url.to_string());
    }
    anyhow::bail!("不支持的缓存 URL（支持 redis:// / rediss:// / valkey:// / valkeys://）")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_repos(description: &str) -> Vec<RepoSummary> {
        vec![RepoSummary {
            owner: "o".to_string(),
            name: "r".to_string(),
            path: String::new(),
            full_name: "o/r".to_string(),
            description: Some(description.to_string()),
            website: None,
            private: true,
            web_url: None,
            push_mirrors: Vec::new(),
            updated_at: Some("2026-01-01T00:00:00Z".to_string()),
        }]
    }

    async fn hgetall(redis: &RedisCache) -> HashMap<String, String> {
        let mut conn = redis.manager.clone();
        redis::cmd("HGETALL")
            .arg(redis.key.as_str())
            .query_async(&mut conn)
            .await
            .expect("读取 Redis Hash 失败")
    }

    #[test]
    fn normalize_cache_url_accepts_redis_and_valkey_schemes() {
        assert_eq!(
            normalize_cache_url("valkey://127.0.0.1:6379/0").expect("valkey 应可用"),
            "redis://127.0.0.1:6379/0",
            "valkey:// 应映射为 redis://"
        );
        assert_eq!(
            normalize_cache_url("valkeys://cache.example.com:6380").expect("valkeys 应可用"),
            "rediss://cache.example.com:6380",
            "valkeys:// 应映射为 rediss://"
        );
        assert_eq!(
            normalize_cache_url("redis://127.0.0.1:6379").expect("redis 应可用"),
            "redis://127.0.0.1:6379",
            "redis:// 原样保留"
        );
        assert_eq!(
            normalize_cache_url(" rediss://user:pass@host:6379 ").expect("rediss 应可用"),
            "rediss://user:pass@host:6379",
            "应去除首尾空白"
        );
        assert!(
            normalize_cache_url("memcached://127.0.0.1:11211").is_err(),
            "不支持的 scheme 应报错"
        );
    }

    #[tokio::test]
    async fn database_backend_roundtrip_without_cache_url() {
        let dir = std::env::temp_dir().join(format!("mirgit-cache-db-{}", uuid::Uuid::new_v4()));
        let pool = db::init_pool(&dir, None).await.expect("初始化测试库失败");
        let cache = RepoCache::connect(&pool, None)
            .await
            .expect("未配置缓存 URL 应直接使用数据库");
        assert_eq!(cache.backend(), "database", "未配置缓存 URL 应仅用数据库");

        let repos = sample_repos("仅数据库");
        cache.save("p1", &repos).await.expect("保存缓存失败");
        assert_eq!(
            db::repo_cache::load_all(&pool)
                .await
                .expect("读取数据库缓存失败")
                .get("p1"),
            Some(&repos),
            "save 应写入数据库 repo_cache 表"
        );
        assert_eq!(
            cache.load_all().await.expect("加载缓存失败").get("p1"),
            Some(&repos),
            "load_all 应从数据库读回仓库列表"
        );

        cache.delete("p1").await.expect("删除缓存失败");
        assert!(
            !cache
                .load_all()
                .await
                .expect("加载缓存失败")
                .contains_key("p1"),
            "delete 后不应再读到该平台缓存"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn redis_roundtrip_when_configured() {
        let Ok(url) = std::env::var("MIRGIT_TEST_CACHE_URL") else {
            return;
        };
        if url.trim().is_empty() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("mirgit-cache-test-{}", uuid::Uuid::new_v4()));
        let pool = db::init_pool(&dir, None).await.expect("初始化测试库失败");
        let cache = RepoCache::connect(&pool, Some(&url))
            .await
            .expect("连接测试缓存失败");
        assert_eq!(
            cache.backend(),
            "database+redis",
            "配置缓存 URL 后应为数据库 + Redis"
        );
        let redis = cache.redis.as_ref().expect("应已连接 Redis");

        // 预置数据库主数据与 Redis 陈旧字段：启动加载应以数据库为准并回填 Redis。
        let db_pid = format!("test-db-{}", uuid::Uuid::new_v4());
        let db_repos = sample_repos("数据库主数据");
        let db_json = serde_json::to_string(&db_repos).expect("序列化");
        db::repo_cache::save_json(&pool, &db_pid, &db_json)
            .await
            .expect("预置数据库缓存失败");
        let stale_pid = format!("test-stale-{}", uuid::Uuid::new_v4());
        let mut conn = redis.manager.clone();
        let _: () = redis::cmd("HSET")
            .arg(redis.key.as_str())
            .arg(&stale_pid)
            .arg("[]")
            .query_async(&mut conn)
            .await
            .expect("预置陈旧字段失败");

        let loaded = cache.load_all().await.expect("加载缓存失败");
        assert_eq!(
            loaded.get(&db_pid),
            Some(&db_repos),
            "load_all 应从数据库加载主数据"
        );
        assert!(
            !loaded.contains_key(&stale_pid),
            "陈旧 Redis 字段不应进入加载结果"
        );
        let synced = hgetall(redis).await;
        assert!(
            !synced.contains_key(&stale_pid),
            "load_all 回填应清除 Redis 陈旧字段"
        );
        assert!(
            synced.contains_key(&db_pid),
            "load_all 回填应把数据库缓存写入 Redis"
        );

        // save：先入库，再同步 Redis。
        let platform_id = format!("test-{}", uuid::Uuid::new_v4());
        let repos = sample_repos("入库并同步 Redis");
        cache
            .save(&platform_id, &repos)
            .await
            .expect("保存缓存失败");
        assert_eq!(
            db::repo_cache::load_all(&pool)
                .await
                .expect("读取数据库缓存失败")
                .get(&platform_id),
            Some(&repos),
            "save 应先把仓库列表写入数据库"
        );
        let expected_json = serde_json::to_string(&repos).expect("序列化");
        assert_eq!(
            hgetall(redis).await.get(&platform_id),
            Some(&expected_json),
            "save 应同步更新 Redis 缓存"
        );

        // delete：数据库行与 Redis 字段一并删除。
        cache.delete(&platform_id).await.expect("删除缓存失败");
        assert!(
            !db::repo_cache::load_all(&pool)
                .await
                .expect("读取数据库缓存失败")
                .contains_key(&platform_id),
            "delete 应删除数据库缓存行"
        );
        assert!(
            !hgetall(redis).await.contains_key(&platform_id),
            "delete 应删除 Redis 缓存字段"
        );

        cache.delete(&db_pid).await.expect("清理预置数据库缓存失败");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
