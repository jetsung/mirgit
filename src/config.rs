//! Web 服务运行配置：`config.toml` + 环境变量（MIRGIT_LISTEN / MIRGIT_DATA_DIR /
//! MIRGIT_DATABASE_URL（兼容 `DATABASE_URL`，前者优先）/ MIRGIT_CACHE_URL（兼容
//! `REDIS_URL`，前者优先）/ MIRGIT_ADMIN_PASSWORD / MIRGIT_MCP_TOKEN）。
//! 业务数据在数据库（`db.rs`：默认 SQLite，可选 PostgreSQL / MySQL）；仓库列表缓存
//! 以数据库 `repo_cache` 表为主数据，配置缓存 URL 时额外同步到 Redis / Valkey（`repo_cache.rs`）。

use std::path::PathBuf;

use anyhow::Context as _;

/// Web 服务运行配置：默认值 <- 配置文件 <- 环境变量。
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// HTTP 监听地址（如 `0.0.0.0:18686`）。
    pub listen: String,
    /// 数据目录（默认 SQLite 数据库 `mirgit.db` 所在目录）。
    pub data_dir: PathBuf,
    /// 数据库连接 URL（`None` = 默认 SQLite `<data_dir>/mirgit.db`；支持
    /// `sqlite:` / `postgres:` / `mysql:`）。
    pub database_url: Option<String>,
    /// 仓库缓存同步 URL（`None` = 仅写数据库 `repo_cache` 表；配置后每次写库再同步
    /// 更新 Redis / Valkey，启动时从数据库加载并回填；支持
    /// `redis://` / `rediss://` / `valkey://` / `valkeys://`）。
    pub cache_url: Option<String>,
    /// 预置管理员口令（仅首次设置口令时生效）。
    pub admin_password: Option<String>,
    /// MCP 访问令牌（`None` = 由数据库设置提供或 MCP 关闭；优先级高于数据库设置）。
    pub mcp_token: Option<String>,
    /// 环境变量 `MIRGIT_MCP_TOKEN` 提供的 MCP 令牌（保留原始来源，供设置页展示与优先级解析）。
    pub mcp_token_env: Option<String>,
    /// 配置文件 `mcp_token` 提供的 MCP 令牌（保留原始来源，供设置页展示与优先级解析）。
    pub mcp_token_file: Option<String>,
}

/// 服务配置文件路径：取 `MIRGIT_CONFIG`，未设置时默认当前目录下 `config.toml`。
pub fn server_config_path() -> PathBuf {
    std::env::var("MIRGIT_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("config.toml"))
}

#[derive(Debug, Default, serde::Deserialize)]
struct ServerFileConfig {
    listen: Option<String>,
    data_dir: Option<String>,
    database_url: Option<String>,
    cache_url: Option<String>,
    admin_password: Option<String>,
    mcp_token: Option<String>,
}

impl ServerConfig {
    /// 读取服务配置：默认值 <- config.toml <- 环境变量（优先级最高）。
    pub fn load() -> anyhow::Result<Self> {
        let path = server_config_path();
        let file: ServerFileConfig = match std::fs::read(&path) {
            Ok(bytes) => toml::from_str(&String::from_utf8_lossy(&bytes))
                .with_context(|| format!("解析服务配置 {} 失败", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ServerFileConfig::default(),
            Err(e) => {
                return Err(
                    anyhow::Error::new(e).context(format!("读取服务配置 {} 失败", path.display()))
                );
            }
        };
        let mut cfg = ServerConfig {
            listen: file.listen.unwrap_or_else(|| DEFAULT_LISTEN.to_string()),
            data_dir: PathBuf::from(
                file.data_dir
                    .unwrap_or_else(|| DEFAULT_DATA_DIR.to_string()),
            ),
            database_url: file.database_url.filter(|s| !s.trim().is_empty()),
            cache_url: file.cache_url.filter(|s| !s.trim().is_empty()),
            admin_password: file.admin_password.filter(|s| !s.trim().is_empty()),
            mcp_token: file.mcp_token.filter(|s| !s.trim().is_empty()),
            mcp_token_env: None,
            mcp_token_file: None,
        };
        cfg.mcp_token_file = cfg.mcp_token.clone();
        if let Ok(v) = std::env::var("MIRGIT_LISTEN")
            && !v.trim().is_empty()
        {
            cfg.listen = v.trim().to_string();
        }
        if let Ok(v) = std::env::var("MIRGIT_DATA_DIR")
            && !v.trim().is_empty()
        {
            cfg.data_dir = PathBuf::from(v.trim());
        }
        // `DATABASE_URL` 为通用别名；`MIRGIT_DATABASE_URL` 优先（后写覆盖）。
        if let Ok(v) = std::env::var("DATABASE_URL")
            && !v.trim().is_empty()
        {
            cfg.database_url = Some(v.trim().to_string());
        }
        if let Ok(v) = std::env::var("MIRGIT_DATABASE_URL")
            && !v.trim().is_empty()
        {
            cfg.database_url = Some(v.trim().to_string());
        }
        // `REDIS_URL` 为通用别名；`MIRGIT_CACHE_URL` 优先（后写覆盖）。
        if let Ok(v) = std::env::var("REDIS_URL")
            && !v.trim().is_empty()
        {
            cfg.cache_url = Some(v.trim().to_string());
        }
        if let Ok(v) = std::env::var("MIRGIT_CACHE_URL")
            && !v.trim().is_empty()
        {
            cfg.cache_url = Some(v.trim().to_string());
        }
        if let Ok(v) = std::env::var("MIRGIT_ADMIN_PASSWORD")
            && !v.trim().is_empty()
        {
            cfg.admin_password = Some(v);
        }
        if let Ok(v) = std::env::var("MIRGIT_MCP_TOKEN")
            && !v.trim().is_empty()
        {
            cfg.mcp_token_env = Some(v.trim().to_string());
            cfg.mcp_token = cfg.mcp_token_env.clone();
        }
        Ok(cfg)
    }
}

/// 默认监听地址。
pub const DEFAULT_LISTEN: &str = "0.0.0.0:18686";
/// 默认数据目录。
pub const DEFAULT_DATA_DIR: &str = "./data";

/// 示例服务配置文件内容（`init` 子命令生成；已存在时不覆盖）。
pub const EXAMPLE_SERVER_CONFIG: &str = r#"# MirGit 服务配置文件
# 环境变量（MIRGIT_LISTEN / MIRGIT_DATA_DIR / MIRGIT_DATABASE_URL（兼容
# DATABASE_URL，MIRGIT_DATABASE_URL 优先）/ MIRGIT_CACHE_URL（兼容 REDIS_URL，
# MIRGIT_CACHE_URL 优先）/ MIRGIT_ADMIN_PASSWORD / MIRGIT_MCP_TOKEN）优先级高于本文件。

# HTTP 监听地址
#listen = "0.0.0.0:18686"

# 数据目录（默认 SQLite 数据库 mirgit.db 的存放位置）
#data_dir = "./data"

# 数据库连接 URL（不设置时使用 <data_dir>/mirgit.db 的 SQLite）
# 支持 postgres://user:pass@host:5432/mirgit、mysql://user:pass@host:3306/mirgit、
# sqlite://<路径>?mode=rwc（自定义 SQLite 文件）
#database_url = "postgres://mirgit:change-me@127.0.0.1:5432/mirgit"

# 仓库列表缓存同步 URL（不设置时仅写数据库 repo_cache 表；配置后先入库再同步
# 更新 Redis / Valkey，启动时从数据库回填）
# 支持 redis://[[user]:pass@]host:6379[/db]、rediss://…、valkey://…、valkeys://…
#cache_url = "redis://127.0.0.1:6379/0"

# 预置管理员口令（仅首次设置口令时生效；也可用环境变量 MIRGIT_ADMIN_PASSWORD）
#admin_password = "change-me"

# MCP 访问令牌（配置后启用 /mcp 端点，优先级高于全局设置中生成的令牌；
# 也可用环境变量 MIRGIT_MCP_TOKEN，环境变量优先；留空/不设置时使用设置页生成的令牌）
#mcp_token = "mgt-change-me"
"#;

#[cfg(test)]
mod server_config_tests {
    use super::*;
    use std::fs;

    /// 进程级 env 不能并发修改：全部用例串行。
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 隔离环境变量：测试内串行修改进程级 env。
    fn clear_env() {
        // SAFETY: 测试串行运行，进程级 env 修改无并发风险。
        unsafe {
            std::env::remove_var("MIRGIT_CONFIG");
            std::env::remove_var("MIRGIT_LISTEN");
            std::env::remove_var("MIRGIT_DATA_DIR");
            std::env::remove_var("DATABASE_URL");
            std::env::remove_var("MIRGIT_DATABASE_URL");
            std::env::remove_var("REDIS_URL");
            std::env::remove_var("MIRGIT_CACHE_URL");
            std::env::remove_var("MIRGIT_ADMIN_PASSWORD");
            std::env::remove_var("MIRGIT_MCP_TOKEN");
        }
    }

    #[test]
    fn defaults_when_no_file_and_no_env() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("mirgit-scfg-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        clear_env();
        unsafe { std::env::set_var("MIRGIT_CONFIG", &path) };
        let cfg = ServerConfig::load().expect("无文件应取默认值");
        assert_eq!(cfg.listen, DEFAULT_LISTEN);
        assert_eq!(cfg.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
        assert!(cfg.database_url.is_none());
        assert!(cfg.cache_url.is_none());
        assert!(cfg.admin_password.is_none());
        assert!(cfg.mcp_token.is_none());
        assert!(cfg.mcp_token_env.is_none());
        assert!(cfg.mcp_token_file.is_none());
        unsafe { std::env::remove_var("MIRGIT_CONFIG") };
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn file_values_apply() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("mirgit-scfg-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        fs::write(
            &path,
            "listen = \"127.0.0.1:9999\"\ndata_dir = \"/tmp/mirgit-data\"\ndatabase_url = \"postgres://u:p@localhost/db\"\ncache_url = \"valkey://127.0.0.1:6379\"\nadmin_password = \"from-file\"\nmcp_token = \"mgt-from-file\"\n",
        )
        .unwrap();
        clear_env();
        unsafe { std::env::set_var("MIRGIT_CONFIG", &path) };
        let cfg = ServerConfig::load().expect("文件配置应生效");
        assert_eq!(cfg.listen, "127.0.0.1:9999");
        assert_eq!(cfg.data_dir, PathBuf::from("/tmp/mirgit-data"));
        assert_eq!(
            cfg.database_url.as_deref(),
            Some("postgres://u:p@localhost/db")
        );
        assert_eq!(cfg.cache_url.as_deref(), Some("valkey://127.0.0.1:6379"));
        assert_eq!(cfg.admin_password.as_deref(), Some("from-file"));
        assert_eq!(cfg.mcp_token.as_deref(), Some("mgt-from-file"));
        assert!(cfg.mcp_token_env.is_none());
        assert_eq!(cfg.mcp_token_file.as_deref(), Some("mgt-from-file"));
        unsafe { std::env::remove_var("MIRGIT_CONFIG") };
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn env_overrides_file() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("mirgit-scfg-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        fs::write(
            &path,
            "listen = \"127.0.0.1:9999\"\nadmin_password = \"from-file\"\nmcp_token = \"mgt-from-file\"\n",
        )
        .unwrap();
        clear_env();
        unsafe { std::env::set_var("MIRGIT_CONFIG", &path) };
        unsafe { std::env::set_var("MIRGIT_LISTEN", "0.0.0.0:7777") };
        unsafe { std::env::set_var("MIRGIT_DATA_DIR", "/tmp/env-data") };
        unsafe { std::env::set_var("MIRGIT_DATABASE_URL", "mysql://u:p@localhost/db") };
        unsafe { std::env::set_var("MIRGIT_CACHE_URL", "redis://127.0.0.1:6379/1") };
        unsafe { std::env::set_var("MIRGIT_ADMIN_PASSWORD", "from-env") };
        unsafe { std::env::set_var("MIRGIT_MCP_TOKEN", "mgt-from-env") };
        let cfg = ServerConfig::load().expect("环境变量应覆盖文件");
        assert_eq!(cfg.listen, "0.0.0.0:7777");
        assert_eq!(cfg.data_dir, PathBuf::from("/tmp/env-data"));
        assert_eq!(
            cfg.database_url.as_deref(),
            Some("mysql://u:p@localhost/db")
        );
        assert_eq!(cfg.cache_url.as_deref(), Some("redis://127.0.0.1:6379/1"));
        assert_eq!(cfg.admin_password.as_deref(), Some("from-env"));
        assert_eq!(cfg.mcp_token.as_deref(), Some("mgt-from-env"));
        assert_eq!(cfg.mcp_token_env.as_deref(), Some("mgt-from-env"));
        assert_eq!(cfg.mcp_token_file.as_deref(), Some("mgt-from-file"));
        clear_env();
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn database_url_fallback_and_priority() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("mirgit-scfg-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        fs::write(&path, "database_url = \"sqlite://file.db?mode=rwc\"\n").unwrap();
        clear_env();
        unsafe { std::env::set_var("MIRGIT_CONFIG", &path) };

        // 文件值生效。
        let cfg = ServerConfig::load().expect("文件 database_url 应生效");
        assert_eq!(
            cfg.database_url.as_deref(),
            Some("sqlite://file.db?mode=rwc")
        );

        // DATABASE_URL 作为通用别名覆盖文件值。
        unsafe { std::env::set_var("DATABASE_URL", "mysql://u:p@localhost/db") };
        let cfg = ServerConfig::load().expect("DATABASE_URL 应生效");
        assert_eq!(
            cfg.database_url.as_deref(),
            Some("mysql://u:p@localhost/db")
        );

        // MIRGIT_DATABASE_URL 优先级最高。
        unsafe { std::env::set_var("MIRGIT_DATABASE_URL", "postgres://u:p@localhost/db") };
        let cfg = ServerConfig::load().expect("MIRGIT_DATABASE_URL 应优先");
        assert_eq!(
            cfg.database_url.as_deref(),
            Some("postgres://u:p@localhost/db")
        );

        // MIRGIT_DATABASE_URL 为空视为未设置，回退 DATABASE_URL。
        unsafe { std::env::set_var("MIRGIT_DATABASE_URL", "  ") };
        let cfg = ServerConfig::load().expect("空 MIRGIT_DATABASE_URL 应回退");
        assert_eq!(
            cfg.database_url.as_deref(),
            Some("mysql://u:p@localhost/db")
        );

        clear_env();
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cache_url_fallback_and_priority() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("mirgit-scfg-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        fs::write(&path, "cache_url = \"redis://file:6379\"\n").unwrap();
        clear_env();
        unsafe { std::env::set_var("MIRGIT_CONFIG", &path) };

        // 文件值生效。
        let cfg = ServerConfig::load().expect("文件 cache_url 应生效");
        assert_eq!(cfg.cache_url.as_deref(), Some("redis://file:6379"));

        // REDIS_URL 作为通用别名覆盖文件值。
        unsafe { std::env::set_var("REDIS_URL", "valkey://127.0.0.1:6379") };
        let cfg = ServerConfig::load().expect("REDIS_URL 应生效");
        assert_eq!(cfg.cache_url.as_deref(), Some("valkey://127.0.0.1:6379"));

        // MIRGIT_CACHE_URL 优先级最高。
        unsafe { std::env::set_var("MIRGIT_CACHE_URL", "redis://cache.example.com:6380") };
        let cfg = ServerConfig::load().expect("MIRGIT_CACHE_URL 应优先");
        assert_eq!(
            cfg.cache_url.as_deref(),
            Some("redis://cache.example.com:6380")
        );

        // MIRGIT_CACHE_URL 为空视为未设置，回退 REDIS_URL。
        unsafe { std::env::set_var("MIRGIT_CACHE_URL", "  ") };
        let cfg = ServerConfig::load().expect("空 MIRGIT_CACHE_URL 应回退");
        assert_eq!(cfg.cache_url.as_deref(), Some("valkey://127.0.0.1:6379"));

        clear_env();
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn broken_file_is_error_not_panic() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("mirgit-scfg-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        fs::write(&path, "listen = 12345").unwrap();
        clear_env();
        unsafe { std::env::set_var("MIRGIT_CONFIG", &path) };
        assert!(ServerConfig::load().is_err(), "非法类型应报错");
        unsafe { std::env::remove_var("MIRGIT_CONFIG") };
        fs::remove_dir_all(&dir).ok();
    }
}
