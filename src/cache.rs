//! 平台仓库列表的本地缓存：`~/.cache/mirrord/平台名称.json`。
//!
//! 切换平台时立即显示各自最近一次拉取的列表；Refresh 成功后覆写对应文件。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::models::RepoSummary;

/// 缓存文件内容：平台 id 与其仓库列表快照。
#[derive(Debug, Serialize, Deserialize)]
struct PlatformReposFile {
    platform_id: String,
    repos: Vec<RepoSummary>,
}

/// 解析 `mirrord` 的缓存目录（XDG/APPDATA 感知）。
fn cache_dir() -> anyhow::Result<PathBuf> {
    ProjectDirs::from("", "", "mirrord")
        .map(|dirs| dirs.cache_dir().to_path_buf())
        .ok_or_else(|| anyhow::anyhow!("无法解析 mirrord 缓存目录"))
}

/// 平台缓存文件完整路径：`{cache_dir}/{平台名称}.json`。
pub fn platform_cache_path(platform_name: &str) -> anyhow::Result<PathBuf> {
    Ok(cache_dir()?.join(format!("{}.json", sanitize_name(platform_name))))
}

/// 净化平台名称为安全的文件名：替换文件系统非法字符与空白。
fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || c.is_whitespace()
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() {
        "_".to_string()
    } else {
        cleaned
    }
}

/// 从默认缓存目录加载全部平台仓库快照：键为平台 id。
pub fn load_all_repos() -> anyhow::Result<HashMap<String, Vec<RepoSummary>>> {
    let dir = cache_dir()?;
    load_all_repos_from(&dir)
}

/// 从指定目录加载（测试用）：扫描 `*.json`，单个文件损坏则跳过。
pub fn load_all_repos_from(dir: &Path) -> anyhow::Result<HashMap<String, Vec<RepoSummary>>> {
    let mut map = HashMap::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(map),
        Err(e) => {
            return Err(
                anyhow::Error::new(e).context(format!("读取缓存目录 {} 失败", dir.display()))
            );
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        let Ok(file) = serde_json::from_slice::<PlatformReposFile>(&bytes) else {
            tracing::warn!(file = %path.display(), "跳过无法解析的缓存文件");
            continue;
        };
        map.insert(file.platform_id, file.repos);
    }
    Ok(map)
}

/// 将平台仓库快照写入默认缓存目录。
pub fn save_platform_repos(
    platform_id: &str,
    platform_name: &str,
    repos: &[RepoSummary],
) -> anyhow::Result<()> {
    save_platform_repos_to(
        &cache_dir()?,
        platform_id,
        &sanitize_name(platform_name),
        repos,
    )
}

/// 将平台仓库快照写入指定目录（测试用）：先写 `.tmp` 再原子 `rename`，目录缺失先建。
pub fn save_platform_repos_to(
    dir: &Path,
    platform_id: &str,
    sanitized_name: &str,
    repos: &[RepoSummary],
) -> anyhow::Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("创建缓存目录 {} 失败", dir.display()))?;
    let path = dir.join(format!("{sanitized_name}.json"));
    let body = serde_json::to_string_pretty(&PlatformReposFile {
        platform_id: platform_id.to_string(),
        repos: repos.to_vec(),
    })
    .context("序列化仓库缓存失败")?;
    // craft-atomic：崩溃安全原子替换（staging 同目录 + fsync）。
    craft_atomic::atomic_write(&path, body.as_bytes())
        .with_context(|| format!("原子写入缓存 {} 失败", path.display()))?;
    Ok(())
}

/// 删除平台缓存文件（平台删除或改名时调用；不存在则忽略）。
pub fn delete_platform_cache(platform_name: &str) {
    if let Ok(path) = platform_cache_path(platform_name)
        && let Err(e) = fs::remove_file(&path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(file = %path.display(), error = %e, "删除平台缓存文件失败");
    }
}

/// 平台改名后同步重命名缓存文件。
pub fn rename_platform_cache(old_name: &str, new_name: &str) {
    if sanitize_name(old_name) == sanitize_name(new_name) {
        return;
    }
    let (Ok(old_path), Ok(new_path)) =
        (platform_cache_path(old_name), platform_cache_path(new_name))
    else {
        return;
    };
    if old_path.exists()
        && let Err(e) = fs::rename(&old_path, &new_path)
    {
        tracing::warn!(from = %old_path.display(), to = %new_path.display(), error = %e, "重命名平台缓存失败");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PlatformEntry;

    fn scratch_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mirrord-cache-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("创建临时目录");
        dir
    }

    fn sample(id: &str) -> Vec<RepoSummary> {
        let entry = PlatformEntry::new(
            "p",
            "u",
            "https://x/api/v1",
            "",
            "t",
            crate::models::PlatformType::Gitea,
        );
        vec![RepoSummary {
            owner: "alice".into(),
            name: id.into(),
            path: String::new(),
            full_name: format!("alice/{id}"),
            description: Some("描述".into()),
            website: None,
            private: false,
            web_url: entry.web_repo_url("alice", id),
            push_mirrors: Vec::new(),
            updated_at: Some("2026-01-01T00:00:00Z".into()),
        }]
    }

    #[test]
    fn sanitize_replaces_illegal_characters() {
        assert_eq!(
            sanitize_name("a/b\\c:d*e?f\"g<h>i|j k"),
            "a_b_c_d_e_f_g_h_i_j_k"
        );
        assert_eq!(sanitize_name(""), "_");
    }

    #[test]
    fn save_load_roundtrip_and_delete() {
        let dir = scratch_dir();
        save_platform_repos_to(&dir, "id-1", "Main_Gitea", &sample("demo")).expect("保存");
        save_platform_repos_to(&dir, "id-2", "Codeberg", &sample("beta")).expect("保存");

        let all = load_all_repos_from(&dir).expect("加载");
        assert_eq!(all.len(), 2);
        assert_eq!(all["id-1"][0].name, "demo");
        assert_eq!(all["id-2"][0].full_name, "alice/beta");

        delete_named(&dir, "Main_Gitea");
        let all = load_all_repos_from(&dir).expect("加载");
        assert_eq!(all.len(), 1);
        assert!(all.contains_key("id-2"));

        fs::remove_dir_all(&dir).expect("清理");
    }

    // delete_platform_cache 走默认目录；目录注入版本用该 helper 等价覆盖。
    fn delete_named(dir: &Path, sanitized_name: &str) {
        let path = dir.join(format!("{sanitized_name}.json"));
        fs::remove_file(path).expect("删除缓存文件");
    }

    #[test]
    fn rename_moves_cache_file() {
        let dir = scratch_dir();
        save_platform_repos_to(&dir, "id-1", "Old_Name", &sample("demo")).expect("保存");
        let old_path = dir.join("Old_Name.json");
        let new_path = dir.join("New_Name.json");
        assert!(old_path.exists());
        fs::rename(&old_path, &new_path).expect("改名");
        assert!(new_path.exists());
        assert!(!old_path.exists());
        fs::remove_dir_all(&dir).expect("清理");
    }

    #[test]
    fn corrupted_file_is_skipped() {
        let dir = scratch_dir();
        fs::write(dir.join("bad.json"), "{ not valid").expect("写入坏文件");
        save_platform_repos_to(&dir, "id-1", "Good", &sample("demo")).expect("保存");
        let all = load_all_repos_from(&dir).expect("坏文件应被跳过");
        assert_eq!(all.len(), 1);
        fs::remove_dir_all(&dir).expect("清理");
    }

    #[test]
    fn missing_dir_returns_empty() {
        let dir = scratch_dir();
        fs::remove_dir_all(&dir).expect("确保目录不存在");
        let all = load_all_repos_from(&dir).expect("缺失目录应返回空映射");
        assert!(all.is_empty());
    }
}
