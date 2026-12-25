//! 数据库持久化：sqlx `Any` 连接池（SQLite / PostgreSQL / MySQL）+ 启动迁移 +
//! 平台/设置/认证/缓存存取。
//!
//! 约束：默认使用 SQLite（数据目录下的 `mirgit.db`），可用 `database_url` /
//! `MIRGIT_DATABASE_URL` 指向 PostgreSQL 或 MySQL；平台令牌等敏感字段只落库，
//! 不回传前端。
//!
//! SQL 模板统一写 `?` 占位符：SQLite / MySQL 原生支持，PostgreSQL 经
//! [`DbPool::adapt_sql`] 改写为 `$1..$n`；upsert 等方言差异按 [`DbBackend`] 分支。
//! 各后端迁移文件位于 `migrations/{sqlite,postgres,mysql}/`。

use std::borrow::Cow;
use std::path::Path;
use std::str::FromStr;

use anyhow::Context as _;
use sqlx::any::{AnyConnectOptions, AnyPoolOptions, AnyRow, install_default_drivers};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{AnyPool, ConnectOptions};

use crate::models::{PlatformEntry, PlatformType};

/// 数据库后端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbBackend {
    Sqlite,
    Postgres,
    MySql,
}

impl DbBackend {
    /// 从数据库 URL 的 scheme 判断后端。
    fn from_url(url: &str) -> Option<Self> {
        if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            Some(Self::Postgres)
        } else if url.starts_with("mysql://") || url.starts_with("mariadb://") {
            Some(Self::MySql)
        } else if url.starts_with("sqlite:") {
            Some(Self::Sqlite)
        } else {
            None
        }
    }
}

impl std::fmt::Display for DbBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
            Self::MySql => "mysql",
        })
    }
}

/// 运行期数据库连接池（sqlx `Any` 驱动）与用于方言适配的后端类型。
#[derive(Clone)]
pub struct DbPool {
    inner: AnyPool,
    backend: DbBackend,
}

impl DbPool {
    /// 当前连接的后端。
    pub fn backend(&self) -> DbBackend {
        self.backend
    }

    /// 按后端选择迁移目录并执行迁移。
    async fn migrate(&self) -> anyhow::Result<()> {
        let result = match self.backend {
            DbBackend::Sqlite => sqlx::migrate!("./migrations/sqlite").run(&self.inner).await,
            DbBackend::Postgres => {
                sqlx::migrate!("./migrations/postgres")
                    .run(&self.inner)
                    .await
            }
            DbBackend::MySql => sqlx::migrate!("./migrations/mysql").run(&self.inner).await,
        };
        result.context("执行数据库迁移失败")
    }

    /// 将 SQL 模板中的 `?` 占位符转换为当前后端语法（PostgreSQL 为 `$1..$n`）。
    ///
    /// 入参只允许本模块内的静态 SQL 字面量（不含字面问号）。
    fn adapt_sql(&self, sql: &'static str) -> Cow<'static, str> {
        if self.backend == DbBackend::Postgres {
            Cow::Owned(rewrite_placeholders(sql))
        } else {
            Cow::Borrowed(sql)
        }
    }
}

/// 把 `?` 依次改写为 PostgreSQL 位置参数 `$1`、`$2`……
fn rewrite_placeholders(sql: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(sql.len() + 8);
    let mut index = 0usize;
    for ch in sql.chars() {
        if ch == '?' {
            index += 1;
            // 写入 String 不会失败。
            let _ = write!(out, "${index}");
        } else {
            out.push(ch);
        }
    }
    out
}

/// 打开数据库连接池并执行迁移。
///
/// `database_url` 为 `None` / 空时使用 `<data_dir>/mirgit.db`（SQLite，自动创建）；
/// 支持 `sqlite:`、`postgres:`（`postgresql:`）、`mysql:`（`mariadb:`）URL。
pub async fn init_pool(data_dir: &Path, database_url: Option<&str>) -> anyhow::Result<DbPool> {
    install_default_drivers();
    let (options, backend) = match database_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(url) => {
            let backend = DbBackend::from_url(url).ok_or_else(|| {
                anyhow::anyhow!("不支持的数据库 URL（支持 sqlite: / postgres: / mysql:）")
            })?;
            let options = AnyConnectOptions::from_str(url).context("解析数据库 URL 失败")?;
            (options, backend)
        }
        None => {
            std::fs::create_dir_all(data_dir)
                .with_context(|| format!("创建数据目录 {} 失败", data_dir.display()))?;
            let db_path = data_dir.join("mirgit.db");
            // 经 SqliteConnectOptions 生成 URL，路径转义（含 Windows 盘符）由 sqlx 处理。
            let sqlite = SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(true);
            let url = sqlite.to_url_lossy();
            let options = AnyConnectOptions::from_url(&url).context("解析 SQLite 连接参数失败")?;
            (options, DbBackend::Sqlite)
        }
    };
    let inner = AnyPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .with_context(|| format!("连接数据库失败（{backend}）"))?;
    let pool = DbPool { inner, backend };
    pool.migrate().await?;
    Ok(pool)
}

/// 平台条目 ↔ platforms 表的读写。
pub mod platforms {
    use super::*;
    use sqlx::Row;

    /// 读取全部平台（按 sort_order 排序，同序按 id 稳定排序）。
    pub async fn load_all(pool: &DbPool) -> anyhow::Result<Vec<PlatformEntry>> {
        let sql = pool.adapt_sql(
            "SELECT id, name, username, base_url, web_url, token, web_token, \
             team_prefix, org_map, platform_type FROM platforms \
             ORDER BY sort_order ASC, id ASC",
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&pool.inner)
            .await
            .context("读取平台列表失败")?;
        rows.iter().map(row_to_entry).collect()
    }

    /// 覆盖式保存全部平台（保留调用方给定的顺序为 sort_order）。
    pub async fn save_all(pool: &DbPool, platforms: &[PlatformEntry]) -> anyhow::Result<()> {
        let delete_sql = pool.adapt_sql("DELETE FROM platforms");
        let insert_sql = pool.adapt_sql(
            "INSERT INTO platforms (id, sort_order, name, username, base_url, web_url, \
             token, web_token, team_prefix, org_map, platform_type) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        );
        let mut tx = pool.inner.begin().await.context("开启平台写事务失败")?;
        sqlx::query(sqlx::AssertSqlSafe(delete_sql))
            .execute(&mut *tx)
            .await
            .context("清空平台表失败")?;
        for (idx, p) in platforms.iter().enumerate() {
            let org_map = serde_json::to_string(&p.org_map).context("序列化组织映射失败")?;
            let platform_type = serde_json::to_value(p.platform_type).expect("序列化平台类型");
            let platform_type = platform_type.as_str().unwrap_or("gitea");
            sqlx::query(sqlx::AssertSqlSafe(insert_sql.clone()))
                .bind(&p.id)
                .bind(idx as i64)
                .bind(&p.name)
                .bind(&p.username)
                .bind(&p.base_url)
                .bind(&p.web_url)
                .bind(&p.token)
                .bind(&p.web_token)
                .bind(&p.team_prefix)
                .bind(&org_map)
                .bind(platform_type)
                .execute(&mut *tx)
                .await
                .with_context(|| format!("写入平台 {} 失败", p.name))?;
        }
        tx.commit().await.context("提交平台写事务失败")
    }

    fn row_to_entry(row: &AnyRow) -> anyhow::Result<PlatformEntry> {
        let platform_type: String = row.try_get("platform_type")?;
        let org_map_json: String = row.try_get("org_map")?;
        Ok(PlatformEntry {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            username: row.try_get("username")?,
            base_url: row.try_get("base_url")?,
            web_url: row.try_get("web_url")?,
            token: row.try_get("token")?,
            web_token: row.try_get("web_token")?,
            team_prefix: row.try_get("team_prefix")?,
            org_map: serde_json::from_str(&org_map_json).unwrap_or_default(),
            platform_type: serde_json::from_value(serde_json::Value::String(platform_type))
                .unwrap_or_default(),
        })
    }

    /// 平台类型与数据库字符串的往返（serde 小写命名）。
    #[allow(dead_code)]
    pub fn platform_type_roundtrip(pt: PlatformType) -> PlatformType {
        serde_json::from_value(serde_json::to_value(pt).expect("序列化平台类型"))
            .expect("平台类型应可往返")
    }
}

/// 键值设置（request_timeout_secs 等）。
pub mod settings {
    use super::*;
    use sqlx::Row;

    pub async fn get(pool: &DbPool, key: &str) -> anyhow::Result<Option<String>> {
        // `key` 是 MySQL 保留字，需反引号；SQLite / PostgreSQL 直接用列名。
        let sql = match pool.backend {
            DbBackend::MySql => pool.adapt_sql("SELECT `value` FROM settings WHERE `key` = ?"),
            DbBackend::Sqlite | DbBackend::Postgres => {
                pool.adapt_sql("SELECT value FROM settings WHERE key = ?")
            }
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(key)
            .fetch_optional(&pool.inner)
            .await
            .with_context(|| format!("读取设置 {key} 失败"))?;
        Ok(row.map(|r| r.try_get::<String, _>("value")).transpose()?)
    }

    pub async fn set(pool: &DbPool, key: &str, value: &str) -> anyhow::Result<()> {
        let sql = match pool.backend {
            DbBackend::MySql => pool.adapt_sql(
                "INSERT INTO settings (`key`, `value`) VALUES (?, ?) \
                 ON DUPLICATE KEY UPDATE `value` = VALUES(`value`)",
            ),
            DbBackend::Sqlite | DbBackend::Postgres => pool.adapt_sql(
                "INSERT INTO settings (key, value) VALUES (?, ?) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            ),
        };
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(key)
            .bind(value)
            .execute(&pool.inner)
            .await
            .with_context(|| format!("写入设置 {key} 失败"))?;
        Ok(())
    }

    pub async fn delete(pool: &DbPool, key: &str) -> anyhow::Result<()> {
        let sql = match pool.backend {
            DbBackend::MySql => pool.adapt_sql("DELETE FROM settings WHERE `key` = ?"),
            DbBackend::Sqlite | DbBackend::Postgres => {
                pool.adapt_sql("DELETE FROM settings WHERE key = ?")
            }
        };
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(key)
            .execute(&pool.inner)
            .await
            .with_context(|| format!("删除设置 {key} 失败"))?;
        Ok(())
    }
}

/// 管理员口令哈希存取（单行表）。
pub mod auth {
    use super::*;
    use sqlx::Row;

    pub async fn get_password_hash(pool: &DbPool) -> anyhow::Result<Option<String>> {
        let sql = pool.adapt_sql("SELECT password_hash FROM auth WHERE id = 1");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_optional(&pool.inner)
            .await
            .context("读取口令哈希失败")?;
        Ok(row
            .map(|r| r.try_get::<String, _>("password_hash"))
            .transpose()?)
    }

    pub async fn set_password_hash(pool: &DbPool, hash: &str) -> anyhow::Result<()> {
        let sql = match pool.backend {
            DbBackend::MySql => pool.adapt_sql(
                "INSERT INTO auth (id, password_hash) VALUES (1, ?) \
                 ON DUPLICATE KEY UPDATE password_hash = VALUES(password_hash)",
            ),
            DbBackend::Sqlite | DbBackend::Postgres => pool.adapt_sql(
                "INSERT INTO auth (id, password_hash) VALUES (1, ?) \
                 ON CONFLICT(id) DO UPDATE SET password_hash = excluded.password_hash",
            ),
        };
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(hash)
            .execute(&pool.inner)
            .await
            .context("写入口令哈希失败")?;
        Ok(())
    }
}

/// 仓库列表缓存：按平台 id 存最近一次拉取快照。
pub mod repo_cache {
    use super::*;
    use sqlx::Row;

    pub async fn load_all(
        pool: &DbPool,
    ) -> anyhow::Result<std::collections::HashMap<String, Vec<crate::models::RepoSummary>>> {
        let sql = pool.adapt_sql("SELECT platform_id, repos FROM repo_cache");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&pool.inner)
            .await
            .context("读取仓库缓存失败")?;
        let mut map = std::collections::HashMap::new();
        for r in rows {
            let pid: String = r.try_get("platform_id")?;
            let json: String = r.try_get("repos")?;
            if let Ok(repos) = serde_json::from_str(&json) {
                map.insert(pid, repos);
            }
        }
        Ok(map)
    }

    /// 保存已序列化的仓库列表 JSON（上层先序列化一次，同时供 Redis 同步复用）。
    pub(crate) async fn save_json(
        pool: &DbPool,
        platform_id: &str,
        json: &str,
    ) -> anyhow::Result<()> {
        let sql = match pool.backend {
            DbBackend::MySql => pool.adapt_sql(
                "INSERT INTO repo_cache (platform_id, repos) VALUES (?, ?) \
                 ON DUPLICATE KEY UPDATE repos = VALUES(repos)",
            ),
            DbBackend::Sqlite | DbBackend::Postgres => pool.adapt_sql(
                "INSERT INTO repo_cache (platform_id, repos) VALUES (?, ?) \
                 ON CONFLICT(platform_id) DO UPDATE SET repos = excluded.repos",
            ),
        };
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(platform_id)
            .bind(json)
            .execute(&pool.inner)
            .await
            .with_context(|| format!("写入平台 {platform_id} 仓库缓存失败"))?;
        Ok(())
    }

    pub async fn delete(pool: &DbPool, platform_id: &str) -> anyhow::Result<()> {
        let sql = pool.adapt_sql("DELETE FROM repo_cache WHERE platform_id = ?");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(platform_id)
            .execute(&pool.inner)
            .await
            .with_context(|| format!("删除平台 {platform_id} 仓库缓存失败"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_pool(tag: &str) -> DbPool {
        let dir = std::env::temp_dir().join(format!("mirgit-db-{tag}-{}", uuid::Uuid::new_v4()));
        init_pool(&dir, None).await.expect("初始化测试库失败")
    }

    #[test]
    fn backend_from_url() {
        assert_eq!(
            DbBackend::from_url("postgres://u:p@localhost:5432/db"),
            Some(DbBackend::Postgres)
        );
        assert_eq!(
            DbBackend::from_url("postgresql://localhost/db"),
            Some(DbBackend::Postgres)
        );
        assert_eq!(
            DbBackend::from_url("mysql://u:p@localhost:3306/db"),
            Some(DbBackend::MySql)
        );
        assert_eq!(
            DbBackend::from_url("mariadb://localhost/db"),
            Some(DbBackend::MySql)
        );
        assert_eq!(
            DbBackend::from_url("sqlite://data/mirgit.db?mode=rwc"),
            Some(DbBackend::Sqlite)
        );
        assert_eq!(DbBackend::from_url("oracle://localhost/db"), None);
    }

    #[test]
    fn postgres_placeholder_rewrite() {
        assert_eq!(rewrite_placeholders("SELECT 1"), "SELECT 1");
        assert_eq!(
            rewrite_placeholders("SELECT value FROM settings WHERE key = ?"),
            "SELECT value FROM settings WHERE key = $1"
        );
        assert_eq!(
            rewrite_placeholders("INSERT INTO t (a, b) VALUES (?, ?)"),
            "INSERT INTO t (a, b) VALUES ($1, $2)"
        );
    }

    #[tokio::test]
    async fn migration_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("mirgit-db-idem-{}", uuid::Uuid::new_v4()));
        let pool = init_pool(&dir, None).await.expect("首次初始化");
        drop(pool);
        // 同一目录再次初始化：迁移重复执行不应报错。
        let pool2 = init_pool(&dir, None).await.expect("重复初始化应幂等");
        let sql = pool2.adapt_sql("SELECT COUNT(*) FROM platforms");
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&pool2.inner)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    async fn exercise_platforms(pool: &DbPool) {
        let mut entry = PlatformEntry::new(
            "Gitea 主力",
            "alice",
            "https://gitea.example.com/api/v1",
            "https://gitea.example.com",
            "tk-secret",
            PlatformType::Gitea,
        );
        entry.web_token = "web-tk".to_string();
        entry.team_prefix = "abc".to_string();
        platforms::save_all(pool, std::slice::from_ref(&entry))
            .await
            .expect("写入平台");
        let loaded = platforms::load_all(pool).await.expect("读取平台");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, entry.id);
        assert_eq!(loaded[0].token, "tk-secret");
        assert_eq!(loaded[0].web_token, "web-tk");
        assert_eq!(loaded[0].team_prefix, "abc");
        assert_eq!(loaded[0].platform_type, PlatformType::Gitea);
        // 覆盖式保存：第二次写入不残留旧行。
        platforms::save_all(pool, &[]).await.expect("清空平台");
        assert!(platforms::load_all(pool).await.unwrap().is_empty());

        // 写入顺序即 sort_order：读出顺序应与写入顺序一致。
        let a = PlatformEntry::new("A", "u", "https://x", "", "t", PlatformType::Gitea);
        let b = PlatformEntry::new("B", "u", "https://x", "", "t", PlatformType::GitHub);
        let c = PlatformEntry::new("C", "u", "https://x", "", "t", PlatformType::GitLab);
        platforms::save_all(pool, &[c.clone(), a.clone(), b.clone()])
            .await
            .expect("按乱序写入");
        let loaded = platforms::load_all(pool).await.unwrap();
        assert_eq!(
            loaded.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["C", "A", "B"],
            "读出顺序应与写入顺序一致"
        );
        platforms::save_all(pool, &[]).await.expect("清空平台");
    }

    async fn exercise_settings_and_auth(pool: &DbPool) {
        settings::set(pool, "request_timeout_secs", "45")
            .await
            .unwrap();
        assert_eq!(
            settings::get(pool, "request_timeout_secs")
                .await
                .unwrap()
                .as_deref(),
            Some("45")
        );
        settings::set(pool, "request_timeout_secs", "60")
            .await
            .unwrap();
        assert_eq!(
            settings::get(pool, "request_timeout_secs")
                .await
                .unwrap()
                .as_deref(),
            Some("60"),
            "重复写入应覆盖"
        );
        assert!(settings::get(pool, "missing").await.unwrap().is_none());
        settings::set(pool, "mcp_token", "mgt-demo").await.unwrap();
        assert_eq!(
            settings::get(pool, "mcp_token").await.unwrap().as_deref(),
            Some("mgt-demo")
        );
        settings::delete(pool, "mcp_token").await.unwrap();
        assert!(
            settings::get(pool, "mcp_token").await.unwrap().is_none(),
            "删除后应读不到该设置"
        );
        // 删除不存在的键不报错。
        settings::delete(pool, "missing").await.unwrap();
        assert!(auth::get_password_hash(pool).await.unwrap().is_none());
        auth::set_password_hash(pool, "$argon2id$hash")
            .await
            .unwrap();
        assert_eq!(
            auth::get_password_hash(pool).await.unwrap().as_deref(),
            Some("$argon2id$hash")
        );
    }

    async fn exercise_repo_cache(pool: &DbPool) {
        let repo = crate::models::RepoSummary {
            owner: "org".into(),
            name: "demo".into(),
            path: String::new(),
            full_name: "org/demo".into(),
            description: Some("d".into()),
            website: None,
            private: false,
            web_url: None,
            push_mirrors: Vec::new(),
            updated_at: None,
        };
        let json = serde_json::to_string(std::slice::from_ref(&repo)).unwrap();
        repo_cache::save_json(pool, "p1", &json).await.unwrap();
        let map = repo_cache::load_all(pool).await.unwrap();
        assert_eq!(map.get("p1").unwrap().len(), 1);
        assert_eq!(map["p1"][0].full_name, "org/demo");
        repo_cache::delete(pool, "p1").await.unwrap();
        assert!(!repo_cache::load_all(pool).await.unwrap().contains_key("p1"));
    }

    #[tokio::test]
    async fn sqlite_roundtrips() {
        let pool = test_pool("crud").await;
        exercise_platforms(&pool).await;
        exercise_settings_and_auth(&pool).await;
        exercise_repo_cache(&pool).await;
    }

    /// 设置 `MIRGIT_TEST_DATABASE_URL` 后对真实 PostgreSQL / MySQL 执行同一组
    /// 读写与迁移幂等验证；未设置时直接跳过。
    #[tokio::test]
    async fn external_database_roundtrips_when_configured() {
        let Ok(url) = std::env::var("MIRGIT_TEST_DATABASE_URL") else {
            return;
        };
        let pool = init_pool(Path::new("."), Some(&url))
            .await
            .expect("初始化外部数据库失败");
        // 同一 URL 再次初始化：迁移应幂等。
        drop(
            init_pool(Path::new("."), Some(&url))
                .await
                .expect("重复初始化外部数据库应幂等"),
        );
        exercise_platforms(&pool).await;
        exercise_settings_and_auth(&pool).await;
        exercise_repo_cache(&pool).await;
    }
}
