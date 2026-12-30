//! MirGit 入口：Web 服务（axum）承载仓库/镜像管理，前端静态资源内嵌。
//!
//! 启动流程：初始化日志 → 读取服务配置（config.toml + 环境变量）→ 打开数据库
//! （含迁移）→ 组装路由 → 监听。命令行子命令：`init` / `reset-password` /
//! `version` / `help`。

mod commands;
mod config;
mod db;
mod events;
mod logic;
mod mcp;
mod models;
mod providers;
mod repo_cache;
mod tasks;
mod web;

use std::io::BufRead;
use std::sync::{Arc, Mutex};

const HELP_TEXT: &str = r#"MirGit — 多平台 Git 仓库推送镜像管理服务

用法: mirgit [子命令]

不带子命令时默认启动 Web 服务。

子命令:
  init            生成示例配置文件 config.toml
  reset-password  强制重置管理员口令
  version         输出版本号
  help            打印本帮助信息

标志:
  -h, --help  等价于 help
"#;

fn main() {
    // 日志：遵循 RUST_LOG，缺省 info 级别。
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // 子命令：init / reset-password / version / help。
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("init") => std::process::exit(run_init()),
        Some("reset-password") => std::process::exit(run_reset_password()),
        Some("version") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some("help") | Some("-h") | Some("--help") => {
            println!("{HELP_TEXT}");
            return;
        }
        Some(other) => {
            eprintln!("未知子命令：{other}\n\n{HELP_TEXT}");
            std::process::exit(2);
        }
        None => {}
    }

    if let Err(e) = run_server() {
        eprintln!("服务启动失败：{e:#}");
        std::process::exit(1);
    }
}

/// `init` 子命令：生成示例配置文件，已存在时不覆盖。
fn run_init() -> i32 {
    let path = config::server_config_path();
    if path.exists() {
        eprintln!("配置文件 {} 已存在，不覆盖。", path.display());
        return 2;
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        eprintln!("创建目录 {} 失败: {e}", parent.display());
        return 2;
    }
    match std::fs::write(&path, config::EXAMPLE_SERVER_CONFIG) {
        Ok(()) => {
            println!("已生成示例配置文件: {}", path.display());
            0
        }
        Err(e) => {
            eprintln!("写入配置文件 {} 失败: {e}", path.display());
            2
        }
    }
}

/// `reset-password` 子命令：强制重置管理员口令。
///
/// 忘记口令时的运维通道：连接配置指向的数据库（`MIRGIT_DATA_DIR` /
/// `MIRGIT_CONFIG`），跳过旧口令校验，用命令行交互输入的新口令覆盖 `auth`
/// 表哈希。执行前应停止 Web 服务以避免写冲突；完成后重启服务即可用新口令登录。
fn run_reset_password() -> i32 {
    let server_cfg = match config::ServerConfig::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("加载配置失败：{e:#}");
            return 2;
        }
    };
    let runtime = match build_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("{e:#}");
            return 2;
        }
    };
    runtime.block_on(async {
        // 与 Web 服务同库：init_pool 负责建数据目录与执行迁移。
        let pool =
            match db::init_pool(&server_cfg.data_dir, server_cfg.database_url.as_deref()).await {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("连接数据库失败：{e:#}");
                    return 2;
                }
            };
        match db::auth::get_password_hash(&pool).await {
            Ok(Some(_)) => {
                eprintln!("注意：当前已设置管理员口令，将强制覆盖（无需旧口令）。");
            }
            Ok(None) => eprintln!("当前未设置管理员口令，将直接设置。"),
            Err(e) => {
                eprintln!("读取口令状态失败：{e:#}");
                return 2;
            }
        }
        let new = match read_new_password() {
            Ok(p) => p,
            Err(code) => return code,
        };
        let hash = match web::auth::hash_password(&new) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("重置口令失败：{e:#}");
                return 2;
            }
        };
        if let Err(e) = db::auth::set_password_hash(&pool, &hash).await {
            eprintln!("重置口令失败：{e:#}");
            return 2;
        }
        println!("管理员口令已重置。请重新启动服务并以新口令登录。");
        0
    })
}

/// 交互式读取新口令（从 stdin 读取一行，规则与 Web 端首次设置一致）。
fn read_new_password() -> Result<String, i32> {
    read_new_password_from(&mut std::io::stdin().lock())
}

/// 从任意 `BufRead` 读取一行口令并按口令规则校验（拆出便于单测）。
fn read_new_password_from(reader: &mut impl BufRead) -> Result<String, i32> {
    use std::io::Write;

    eprint!("输入新口令（≥{} 位）: ", web::auth::MIN_PASSWORD_LEN);
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => {
            eprintln!("未读取到口令输入");
            return Err(2);
        }
        Ok(_) => {}
        Err(e) => {
            eprintln!("读取输入失败：{e}");
            return Err(2);
        }
    }
    let pw = line.trim_end_matches(['\r', '\n']).to_string();
    if let Err(msg) = web::auth::validate_password(&pw) {
        eprintln!("{msg}");
        return Err(2);
    }
    Ok(pw)
}

/// 创建多线程 tokio 运行时（Web 服务与 `reset-password` 子命令共用）。
fn build_runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| anyhow::anyhow!("创建 tokio 运行时失败：{e}"))
}

/// 启动 Web 服务。
fn run_server() -> anyhow::Result<()> {
    let server_cfg = config::ServerConfig::load()?;
    tracing::info!(listen = %server_cfg.listen, data_dir = %server_cfg.data_dir.display(), "MirGit Web 服务启动");

    let runtime = build_runtime()?;

    runtime.block_on(async move {
        // 数据库：迁移。
        let pool = db::init_pool(&server_cfg.data_dir, server_cfg.database_url.as_deref()).await?;
        tracing::info!(database = %pool.backend(), "数据库已连接");
        let cache = repo_cache::RepoCache::connect(&pool, server_cfg.cache_url.as_deref()).await?;
        tracing::info!(cache = %cache.backend(), "仓库缓存已就绪");

        // 平台条目与全局设置从库加载到内存快照。
        let platforms = db::platforms::load_all(&pool).await.unwrap_or_default();
        let request_timeout_secs = db::settings::get(&pool, "request_timeout_secs")
            .await
            .ok()
            .flatten()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(crate::models::DEFAULT_REQUEST_TIMEOUT_SECS);
        let repos_cache = match cache.load_all().await {
            Ok(map) => map,
            Err(e) => {
                tracing::warn!("加载仓库缓存失败：{e:#}");
                std::collections::HashMap::new()
            }
        };
        crate::providers::set_request_timeout_secs(request_timeout_secs);

        let state = web::SharedState {
            holder: Arc::new(Mutex::new(commands::AppStateHolder {
                config: crate::models::AppConfig {
                    platforms,
                    request_timeout_secs,
                },
                repos_cache,
                selected_platform_id: None,
                repo_deleting: false,
                repo_transferring: false,
                mirror_applying: false,
            })),
            db: pool,
            cache,
            hub: web::EventHub::new(),
            mcp_token_env: server_cfg.mcp_token_env.clone(),
            mcp_token_file: server_cfg.mcp_token_file.clone(),
        };

        // 预置管理员口令（仅首次；环境变量或配置文件）。
        if let Some(password) = server_cfg.admin_password.clone() {
            let exists = db::auth::get_password_hash(&state.db)
                .await
                .map(|h| h.is_some())
                .unwrap_or(false);
            if !exists && let Ok(hash) = web::auth::hash_password(&password) {
                db::auth::set_password_hash(&state.db, &hash).await?;
                tracing::info!("已通过环境变量/配置文件预置管理员口令");
            }
        }

        let app = web::router(state);
        let listener = tokio::net::TcpListener::bind(&server_cfg.listen)
            .await
            .map_err(|e| anyhow::anyhow!("监听 {} 失败：{e}", server_cfg.listen))?;
        tracing::info!("HTTP 服务已就绪: http://{}", server_cfg.listen);
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .map_err(|e| anyhow::anyhow!("HTTP 服务异常退出：{e}"))
    })
}

/// 优雅停机：SIGINT/SIGTERM（Windows 无 SIGTERM，仅 Ctrl+C）。
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let ctrl_c = tokio::signal::ctrl_c();
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = ctrl_c => {}
            _ = async {
                match sigterm.as_mut() {
                    Some(sig) => { sig.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    tracing::info!("收到停止信号，开始优雅停机");
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reset_password_reads_valid_input() {
        let mut crlf = Cursor::new(b"new-secret\r\n");
        assert_eq!(
            read_new_password_from(&mut crlf),
            Ok("new-secret".to_string()),
            "应去掉 CRLF 行尾"
        );
        let mut lf = Cursor::new(b"another-secret\n");
        assert_eq!(
            read_new_password_from(&mut lf),
            Ok("another-secret".to_string()),
            "应去掉 LF 行尾"
        );
    }

    #[test]
    fn reset_password_rejects_short_or_eof() {
        let mut short = Cursor::new(b"12345\n");
        assert_eq!(
            read_new_password_from(&mut short),
            Err(2),
            "不足 6 位应被拒绝"
        );
        let mut blank = Cursor::new(b"   \n");
        assert_eq!(
            read_new_password_from(&mut blank),
            Err(2),
            "纯空白口令应被拒绝"
        );
        let mut eof = Cursor::new(b"");
        assert_eq!(read_new_password_from(&mut eof), Err(2), "EOF 应被拒绝");
    }
}
