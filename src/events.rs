//! SSE 事件载荷：后端异步任务 → 前端的推送消息。
//!
//! 命名对应前端 `listen` 的事件名；载荷只携带平台 id 与仓库路径等业务数据，
//! **禁止携带明文令牌**（约束见单测）。

use serde::{Deserialize, Serialize};

use crate::models::{PushMirrorInfo, RepoDetails, RepoSummary};

/// 限流等待 / 执行中提示（前端显示 sticky toast）。
pub const EV_PROGRESS: &str = "progress";
/// 仓库列表加载完成。
pub const EV_REPOS_LOADED: &str = "repos-loaded";
/// 单仓库详情加载完成。
pub const EV_REPO_DETAILS_LOADED: &str = "repo-details-loaded";
/// 仓库元数据更新完成（含同步后的最新详情）。
pub const EV_REPO_UPDATED: &str = "repo-updated";
/// 远端仓库删除完成。
pub const EV_REPO_DELETED: &str = "repo-deleted";
/// 远端仓库迁移完成（列表行就地更新新归属）。
pub const EV_REPO_TRANSFERRED: &str = "repo-transferred";
/// 推送镜像列表（加载/增删后的刷新共用）。
pub const EV_MIRRORS_LOADED: &str = "mirrors-loaded";
/// 目标仓库存在性检测结果（镜像区「创建」第一步）。
pub const EV_TARGET_REPO_CHECKED: &str = "target-repo-checked";
/// 通用操作结果（成功 Notice / 失败 Error，前端转为对应形态 toast）。
pub const EV_OPERATION_RESULT: &str = "operation-result";

/// 限流等待或长任务进行中的提示。
#[derive(Debug, Clone, Serialize)]
pub struct ProgressEvent {
    pub message: String,
}

/// 仓库列表加载完成事件。
#[derive(Debug, Clone, Serialize)]
pub struct ReposLoadedEvent {
    pub platform_id: String,
    pub repos: Vec<RepoSummary>,
}

/// 仓库详情加载完成事件。
#[derive(Debug, Clone, Serialize)]
pub struct RepoDetailsLoadedEvent {
    pub platform_id: String,
    pub details: RepoDetails,
}

/// 仓库元数据已推送上游并同步回列表。
#[derive(Debug, Clone, Serialize)]
pub struct RepoUpdatedEvent {
    pub platform_id: String,
    pub details: RepoDetails,
}

/// 远端仓库已删除。
#[derive(Debug, Clone, Serialize)]
pub struct RepoDeletedEvent {
    pub platform_id: String,
    pub owner: String,
    pub name: String,
}

/// 远端仓库已迁移（`owner`/`name` 为旧身份用于定位行；新归属见 `new_owner`/`new_full_name`）。
#[derive(Debug, Clone, Serialize)]
pub struct RepoTransferredEvent {
    pub platform_id: String,
    pub owner: String,
    pub name: String,
    pub new_owner: String,
    pub new_full_name: String,
}

/// 推送镜像列表事件：`source` 标记是主动刷新还是增删操作的收尾刷新，
/// 前端据此复位「执行中」状态（等价于旧 `mirror_applying` 的复位路径）。
#[derive(Debug, Clone, Serialize)]
pub struct MirrorsLoadedEvent {
    pub platform_id: String,
    pub owner: String,
    pub repo_path: String,
    pub mirrors: Vec<PushMirrorInfo>,
    pub source: MirrorRefreshSource,
}

/// 镜像列表刷新来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorRefreshSource {
    /// 主动刷新 / 打开弹窗加载。
    List,
    /// 「添加/移除」操作后的收尾刷新（前端据此顶替 sticky 提示）。
    Action,
}

/// 目标仓库存在性检测结果。
#[derive(Debug, Clone, Serialize)]
pub struct TargetRepoCheckedEvent {
    /// 目标平台条目 id（前端据此回查平台名/类型渲染确认窗）。
    pub target_platform_id: String,
    pub path: String,
    pub exists: bool,
    /// 源仓库描述（创建时随建仓载荷写入）。
    pub description: String,
}

/// 通用操作结果。
#[derive(Debug, Clone, Serialize)]
pub struct OperationResultEvent {
    pub ok: bool,
    pub message: String,
}

/// 镜像列表的事件载荷脱敏：剥除镜像 URL 中的 `user:token@` 凭据段
/// （数据层缓存保留原值，仅推送到前端时脱敏）。
pub fn sanitize_mirrors(mirrors: &[PushMirrorInfo]) -> Vec<PushMirrorInfo> {
    mirrors
        .iter()
        .map(|m| {
            let mut m = m.clone();
            m.url = crate::logic::sanitize_mirror_url(&m.url);
            m
        })
        .collect()
}

/// 仓库列表的事件载荷脱敏：列表行内的镜像 URL 一并剥除凭据。
pub fn sanitize_repos(repos: &[RepoSummary]) -> Vec<RepoSummary> {
    repos
        .iter()
        .map(|r| {
            let mut r = r.clone();
            r.push_mirrors = sanitize_mirrors(&r.push_mirrors);
            r
        })
        .collect()
}

/// 事件载荷脱敏约束：任何事件序列化结果不得包含平台明文令牌。
/// 以真实平台条目构造载荷样例做断言（将来新增事件字段时同步补充到本测试）。
#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PlatformEntry, PlatformType};

    fn entry() -> PlatformEntry {
        let mut e = PlatformEntry::new(
            "Secret Platform",
            "alice",
            "https://api.example.com",
            "https://example.com",
            "SUPER-SECRET-TOKEN-9f2e",
            PlatformType::Gitea,
        );
        e.web_token = "WEB-SECRET-TOKEN-ab12".to_string();
        e
    }

    /// 断言序列化文本不含两个令牌明文。
    fn assert_no_secret(json: &str) {
        assert!(
            !json.contains("SUPER-SECRET-TOKEN-9f2e"),
            "载荷泄漏 API 令牌"
        );
        assert!(!json.contains("WEB-SECRET-TOKEN-ab12"), "载荷泄漏网页令牌");
    }

    #[test]
    fn event_payloads_never_carry_raw_tokens() {
        let e = entry();
        let repos = vec![RepoSummary {
            owner: "alice".into(),
            name: "demo".into(),
            path: "demo".into(),
            full_name: "alice/demo".into(),
            description: None,
            website: None,
            private: false,
            web_url: None,
            push_mirrors: vec![PushMirrorInfo {
                id: 1,
                url: format!(
                    "https://{}:{}@git.example.com/alice/demo.git",
                    e.username, e.token
                ),
                force: false,
                is_private: false,
                number_of_failures: 0,
                created_at: None,
                last_update_at: None,
                remote_name: None,
            }],
            updated_at: None,
        }];

        let progress = serde_json::to_string(&ProgressEvent {
            message: "命中平台速率限制，3 秒后重试…".into(),
        })
        .unwrap();
        assert_no_secret(&progress);

        let loaded = serde_json::to_string(&ReposLoadedEvent {
            platform_id: e.id.clone(),
            repos: sanitize_repos(&repos),
        })
        .unwrap();
        assert_no_secret(&loaded);

        let details = serde_json::to_string(&RepoDetailsLoadedEvent {
            platform_id: e.id.clone(),
            details: RepoDetails {
                owner: "alice".into(),
                name: "demo".into(),
                full_name: "alice/demo".into(),
                description: None,
                website: None,
                private: false,
                default_branch: None,
                html_url: None,
                updated_at: None,
            },
        })
        .unwrap();
        assert_no_secret(&details);

        let mirrors = serde_json::to_string(&MirrorsLoadedEvent {
            platform_id: e.id.clone(),
            owner: "alice".into(),
            repo_path: "demo".into(),
            mirrors: sanitize_mirrors(&repos[0].push_mirrors),
            source: MirrorRefreshSource::Action,
        })
        .unwrap();
        assert_no_secret(&mirrors);

        let checked = serde_json::to_string(&TargetRepoCheckedEvent {
            target_platform_id: e.id.clone(),
            path: "alice/demo".into(),
            exists: false,
            description: String::new(),
        })
        .unwrap();
        assert_no_secret(&checked);

        let result = serde_json::to_string(&OperationResultEvent {
            ok: false,
            message: "删除仓库 alice/demo 失败：403".into(),
        })
        .unwrap();
        assert_no_secret(&result);

        let transferred = serde_json::to_string(&RepoTransferredEvent {
            platform_id: e.id.clone(),
            owner: "alice".into(),
            name: "demo".into(),
            new_owner: "acme".into(),
            new_full_name: "acme/demo".into(),
        })
        .unwrap();
        assert_no_secret(&transferred);
    }

    #[test]
    fn repo_transferred_event_serializes_snake_case_fields() {
        let value = serde_json::to_value(RepoTransferredEvent {
            platform_id: "p1".into(),
            owner: "alice".into(),
            name: "demo".into(),
            new_owner: "acme".into(),
            new_full_name: "acme/demo".into(),
        })
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "platform_id": "p1",
                "owner": "alice",
                "name": "demo",
                "new_owner": "acme",
                "new_full_name": "acme/demo",
            })
        );
    }

    #[test]
    fn mirror_refresh_source_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&MirrorRefreshSource::List).unwrap(),
            "\"list\""
        );
        assert_eq!(
            serde_json::to_string(&MirrorRefreshSource::Action).unwrap(),
            "\"action\""
        );
    }
}
