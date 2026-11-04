//! 本地配置存储：`~/.config/mirrord/config.json`（JSON，craft-atomic 原子写，私有权限）。
//!
//! - 保存：`serde_json` pretty 序列化 → `craft_atomic` 原子替换（staging 同目录 + fsync），
//!   含令牌的配置以私有权限（0600）落地。
//! - 健壮性：损坏的配置文件移开为 `config.json.broken`（保留现场）并以默认值启动，绝不崩溃。
//! - 历史：曾短暂使用 `craft-settings`（config.toml）；本模块保留对它的**一次性读取导入**
//!   （`open_at`），保存时将 config.toml 改名为 `config.toml.bak` 完成回退。

use std::path::PathBuf;

use anyhow::Context as _;
use craft_settings::{Settings, SettingsStore};
use directories::ProjectDirs;

use crate::models::AppConfig;

/// craft-settings 的存储契约（仅用于读取历史 config.toml 的迁移数据）。
impl Settings for AppConfig {
    const APP_ID: &'static str = "mirrord";
    const SCHEMA_VERSION: u32 = 1;
}

/// 解析 `mirrord` 的配置目录（XDG/APPDATA 感知）。
pub fn config_dir() -> anyhow::Result<PathBuf> {
    ProjectDirs::from("", "", "mirrord")
        .map(|dirs| dirs.config_dir().to_path_buf())
        .ok_or_else(|| anyhow::anyhow!("无法解析 mirrord 配置目录"))
}

/// 当前生效的配置文件路径。
pub fn config_path() -> anyhow::Result<PathBuf> {
    Ok(config_dir()?.join("config.json"))
}

/// 历史 TOML 配置文件路径（craft-settings 时期的产物，读取后废弃）。
fn legacy_toml_path() -> anyhow::Result<PathBuf> {
    Ok(config_dir()?.join("config.toml"))
}

/// 读取配置（带恢复）：
/// 1. `config.toml`（craft-settings 时期）存在则导入——保存时会将其改名为 `config.toml.bak`；
/// 2. 否则读取 `config.json`；两者都缺失返回默认值；
/// 3. 任一文件损坏即移开为 `*.broken` 并回退默认，警告经 `warnings` 返回（UI 显示）。
pub fn load_config() -> anyhow::Result<(AppConfig, Vec<String>)> {
    let mut warnings = Vec::new();
    let toml_path = legacy_toml_path()?;
    if toml_path.exists() {
        // craft-settings 时期数据：由 SettingsStore 读取（内部损坏移开 + 备份）。
        let (store, report) = SettingsStore::<AppConfig>::open_at(&toml_path);
        let cfg = store.get().clone();
        // 导入后立即废弃 TOML（改名为 .bak，完成向 JSON 的回退）。
        let toml_bak = toml_path.with_extension("toml.bak");
        if !toml_bak.exists() {
            std::fs::rename(&toml_path, &toml_bak).ok();
        }
        if let Some(moved) = &report.broken_moved_to {
            warnings.push(format!(
                "配置文件损坏，已移开至 {} 并使用默认配置",
                moved.display()
            ));
        }
        for err in &report.section_errors {
            warnings.push(format!(
                "配置段 {} 解析失败（已用默认值）：{}",
                err.section, err.message
            ));
        }
        return Ok((cfg, warnings));
    }

    let json_path = config_path()?;
    match std::fs::read(&json_path) {
        Ok(bytes) => match serde_json::from_slice::<AppConfig>(&bytes) {
            Ok(cfg) => Ok((cfg, warnings)),
            Err(e) => {
                let broken = json_path.with_extension("json.broken");
                std::fs::rename(&json_path, &broken).ok();
                warnings.push(format!(
                    "配置文件损坏，已移开至 {} 并使用默认配置：{e}",
                    broken.display()
                ));
                Ok((AppConfig::default(), warnings))
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((AppConfig::default(), warnings)),
        Err(e) => {
            Err(anyhow::Error::new(e).context(format!("读取配置文件 {} 失败", json_path.display())))
        }
    }
}

/// 保存配置：JSON pretty + craft-atomic 原子写（私有权限 0600）。
/// 存在的历史 `config.toml` 同步改名为 `config.toml.bak`（完成回退到 JSON）。
pub fn save_config(cfg: &AppConfig) -> anyhow::Result<()> {
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("创建配置目录 {} 失败", dir.display()))?;
    }
    let body = serde_json::to_string_pretty(cfg).context("序列化配置失败")?;
    craft_atomic::WriteOptions::default()
        .with_new_file_permissions(craft_atomic::NewFilePermissions::Private)
        .atomic_write(&path, body.as_bytes())
        .with_context(|| format!("原子写入配置 {} 失败", path.display()))?;
    let toml_path = legacy_toml_path()?;
    let toml_bak = toml_path.with_extension("toml.bak");
    if toml_path.exists() && !toml_bak.exists() {
        std::fs::rename(&toml_path, &toml_bak).ok();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PlatformEntry, PlatformType, ProxyEntry, RepoSyncConfig};
    use std::fs;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mirrord-config-test-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).expect("创建临时目录");
        dir
    }

    fn sample() -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.platforms.push(PlatformEntry::new(
            "Main Gitea",
            "alice",
            "https://git.example.com/api/v1",
            "https://git.example.com",
            "abcdefgh1234",
            PlatformType::Gitea,
        ));
        let id = cfg.platforms[0].id.clone();
        cfg.proxies.push(ProxyEntry {
            id: "px-1".into(),
            name: "本地".into(),
            url: "socks5://127.0.0.1:1080".into(),
        });
        cfg.platforms[0].proxy_id = Some("px-1".into());
        cfg.repo_mappings.insert(
            AppConfig::mapping_key(&id, "alice", "demo"),
            RepoSyncConfig {
                target_platform_id: id,
                target_owner: "bob".into(),
                target_repo: "demo-mirror".into(),
                auto_create: true,
                target_private: true,
            },
        );
        cfg
    }

    /// 目录注入版 load（测试用）：复制 load_config 的选取逻辑。
    fn load_from_dir(dir: &PathBuf) -> (AppConfig, Vec<String>) {
        let toml_path = dir.join("config.toml");
        if toml_path.exists() {
            // open_at 接收目录（内部找 config.toml）。
            let (store, report) = SettingsStore::<AppConfig>::open_at(dir);
            let cfg = store.get().clone();
            let mut warnings = Vec::new();
            if let Some(moved) = &report.broken_moved_to {
                warnings.push(format!("配置文件损坏，已移开至 {}", moved.display()));
            }
            // 导入后立即废弃 TOML（与正式 load_config 行为一致）。
            let toml_bak = toml_path.with_extension("toml.bak");
            if !toml_bak.exists() {
                std::fs::rename(&toml_path, &toml_bak).ok();
            }
            return (cfg, warnings);
        }
        let json_path = dir.join("config.json");
        match std::fs::read(&json_path) {
            Ok(bytes) => match serde_json::from_slice::<AppConfig>(&bytes) {
                Ok(cfg) => (cfg, Vec::new()),
                Err(e) => {
                    let broken = json_path.with_extension("json.broken");
                    std::fs::rename(&json_path, &broken).ok();
                    (AppConfig::default(), vec![format!("配置文件损坏：{e}")])
                }
            },
            Err(_) => (AppConfig::default(), Vec::new()),
        }
    }

    fn save_to_dir(dir: &std::path::Path, cfg: &AppConfig) {
        let json_path = dir.join("config.json");
        let body = serde_json::to_string_pretty(cfg).expect("序列化");
        craft_atomic::WriteOptions::default()
            .with_new_file_permissions(craft_atomic::NewFilePermissions::Private)
            .atomic_write(&json_path, body.as_bytes())
            .expect("原子写");
        let toml_path = dir.join("config.toml");
        let toml_bak = dir.join("config.toml.bak");
        if toml_path.exists() && !toml_bak.exists() {
            std::fs::rename(&toml_path, &toml_bak).ok();
        }
    }

    #[test]
    fn json_roundtrip() {
        let dir = scratch_dir("roundtrip");
        let cfg = sample();
        save_to_dir(&dir, &cfg);
        let (loaded, warnings) = load_from_dir(&dir);
        assert!(warnings.is_empty());
        assert_eq!(loaded, cfg, "JSON 往返应完整还原");
        // 可读性：JSON 为 pretty 多行而非单行内联。
        let text = fs::read_to_string(dir.join("config.json")).expect("读");
        assert!(text.lines().count() > 10, "应为 pretty 多行格式");

        fs::remove_dir_all(&dir).expect("清理");
    }

    #[test]
    fn team_prefix_survives_disk_roundtrip_and_oauth_keys_are_dropped() {
        let dir = scratch_dir("team-prefix");
        let mut cfg = AppConfig::default();
        let mut entry = PlatformEntry::new(
            "Codeup",
            "jetsung",
            "https://openapi-rdc.aliyuncs.com",
            "https://codeup.aliyun.com",
            "abcdefgh1234",
            PlatformType::Codeup,
        );
        entry.team_prefix = "jetsung".into();
        cfg.platforms.push(entry);
        save_to_dir(&dir, &cfg);
        let text = fs::read_to_string(dir.join("config.json")).expect("读");
        assert!(
            text.contains("\"team_prefix\": \"jetsung\""),
            "团队前缀应落盘"
        );
        assert!(
            !text.contains("oauth_client"),
            "已退役的 OAuth 字段不应写出"
        );

        // 旧文档残留 OAuth 键：加载不报错，前缀取默认空串。
        let legacy = r#"{"platforms":[{"id":"p1","name":"ag","username":"u","base_url":"https://api.atomgit.com/api/v5","web_url":"","token":"tk","platform_type":"atomgit","oauth_client_id":"cid","oauth_client_secret":"cs"}],"proxies":[],"repo_mappings":{}}"#;
        fs::write(dir.join("config.json"), legacy).expect("写旧配置");
        let (loaded, warnings) = load_from_dir(&dir);
        assert!(warnings.is_empty());
        assert_eq!(loaded.platforms[0].team_prefix, "");
        fs::remove_dir_all(&dir).expect("清理");
    }

    #[test]
    fn toml_is_imported_then_retired() {
        let dir = scratch_dir("toml-import");
        // 先用 craft-settings 写一份 TOML（模拟历史时期数据）。
        let (mut store, _) = SettingsStore::<AppConfig>::open_at(&dir);
        let cfg = sample();
        store.set(cfg.clone());
        store.flush().expect("落盘 TOML");
        assert!(dir.join("config.toml").exists());

        // 读取：应从 TOML 导入并立即废弃 TOML。
        let (loaded, _) = load_from_dir(&dir);
        assert_eq!(loaded, cfg);
        assert!(dir.join("config.toml.bak").exists(), "TOML 应改名为 .bak");
        assert!(!dir.join("config.toml").exists());

        // 保存：写 JSON。
        save_to_dir(&dir, &cfg);
        assert!(dir.join("config.json").exists());

        // 再读：应来自 JSON。
        let (loaded2, _) = load_from_dir(&dir);
        assert_eq!(loaded2, cfg);

        fs::remove_dir_all(&dir).expect("清理");
    }

    #[test]
    fn broken_json_is_moved_aside() {
        let dir = scratch_dir("broken");
        fs::write(dir.join("config.json"), "{ not valid json").expect("写坏文件");
        let (cfg, warnings) = load_from_dir(&dir);
        assert_eq!(cfg, AppConfig::default(), "损坏文件应回退默认");
        assert!(!warnings.is_empty(), "应有警告");
        assert!(dir.join("config.json.broken").exists(), "损坏文件应被移开");
        fs::remove_dir_all(&dir).expect("清理");
    }

    #[test]
    fn missing_files_yield_defaults() {
        let dir = scratch_dir("missing");
        fs::remove_dir_all(&dir).expect("确保目录不存在");
        let (cfg, warnings) = load_from_dir(&dir);
        assert_eq!(cfg, AppConfig::default());
        assert!(warnings.is_empty());
    }
}
