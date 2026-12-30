/**
 * 线缆类型：与 Rust 侧 serde 结构一一对应（snake_case 字段名以 Rust 为准）。
 * Rust 定义见 src/models.rs / src/commands.rs / src/events.rs。
 */

export type PlatformType =
  | "github"
  | "gitea"
  | "forgejo"
  | "atomgit"
  | "cnb"
  | "codeup"
  | "gitlab";

/** 平台类型的中文显示名（与 models::PlatformType::display_name 对齐）。 */
export const PLATFORM_TYPE_DISPLAY: Record<PlatformType, string> = {
  github: "GitHub",
  gitea: "Gitea",
  forgejo: "Forgejo",
  atomgit: "AtomGit",
  cnb: "CNB",
  codeup: "Codeup",
  gitlab: "GitLab",
};

/** 平台视图（commands::PlatformView）：不含明文令牌，仅 masked_token。 */
export interface PlatformView {
  id: string;
  name: string;
  username: string;
  base_url: string;
  web_url: string;
  team_prefix: string;
  /** 组织名映射规则（该平台的源组织 → 目标组织；批量镜像目标路径推导用）。 */
  org_map: { from: string; to: string }[];
  masked_token: string;
  has_web_token: boolean;
  platform_type: PlatformType;
}

/** 配置快照（commands::ConfigView）。 */
export interface ConfigView {
  platforms: PlatformView[];
}

/** 平台保存草稿（commands::PlatformDraft；编辑令牌留空表示沿用原值）。 */
export interface PlatformDraft {
  id?: string | null;
  name: string;
  platform_type: PlatformType;
  base_url: string;
  web_url: string;
  username: string;
  team_prefix: string;
  token: string;
  web_token: string;
  /** 组织名映射规则（该平台的源组织 → 目标组织；整体覆盖保存）。 */
  org_map: { from: string; to: string }[];
}

/** 平台地址预设（commands::OfficialUrls）：`fixed=true` 固定只读，否则为可编辑默认值。 */
export interface OfficialUrls {
  api: string;
  web: string;
  fixed: boolean;
}

/** 推送镜像（models::PushMirrorInfo）。 */
export interface PushMirrorInfo {
  id: number;
  url: string;
  force: boolean;
  is_private: boolean;
  number_of_failures: number;
  created_at: string | null;
  last_update_at: string | null;
  remote_name: string | null;
}

/** 仓库列表行（models::RepoSummary）。 */
export interface RepoSummary {
  owner: string;
  name: string;
  path: string;
  full_name: string;
  description: string | null;
  website: string | null;
  private: boolean;
  web_url: string | null;
  /** 后端空列表不序列化（skip_serializing_if），可能缺省。 */
  push_mirrors?: PushMirrorInfo[];
  updated_at: string | null;
}

/** 仓库详情（models::RepoDetails）。 */
export interface RepoDetails {
  owner: string;
  name: string;
  full_name: string;
  description: string | null;
  website: string | null;
  private: boolean;
  default_branch: string | null;
  html_url: string | null;
  updated_at: string | null;
}

/** 仓库元数据更新载荷（models::RepoMetadataUpdate）。 */
export interface RepoMetadataUpdate {
  description: string | null;
  website: string | null;
  private: boolean;
}

/** 仓库同步映射（models::RepoSyncConfig）。 */
export interface RepoSyncConfig {
  target_platform_id: string;
  target_owner: string;
  target_repo: string;
  auto_create: boolean;
  target_private: boolean;
}

// ----- 事件载荷（events.rs；事件名 snake_case 字段） -----

export interface ProgressEvent {
  message: string;
}

export interface ReposLoadedEvent {
  platform_id: string;
  repos: RepoSummary[];
}

export interface RepoDetailsLoadedEvent {
  platform_id: string;
  details: RepoDetails;
}

export interface RepoUpdatedEvent {
  platform_id: string;
  details: RepoDetails;
}

export interface RepoDeletedEvent {
  platform_id: string;
  owner: string;
  name: string;
}

export interface RepoTransferredEvent {
  platform_id: string;
  /** 迁移前的归属与仓库名（用于定位行）。 */
  owner: string;
  name: string;
  new_owner: string;
  new_full_name: string;
}

export type MirrorRefreshSource = "list" | "action";

export interface MirrorsLoadedEvent {
  platform_id: string;
  owner: string;
  repo_path: string;
  mirrors: PushMirrorInfo[];
  source: MirrorRefreshSource;
}

export interface TargetRepoCheckedEvent {
  target_platform_id: string;
  path: string;
  exists: boolean;
  description: string;
}

export interface OperationResultEvent {
  ok: boolean;
  message: string;
}

// ----- MCP 令牌管理（web/mod.rs 的 /api/mcp* 端点） -----

/** MCP 令牌生效来源（与 src/mcp/token.rs 的 TokenSource::as_str 对齐）。 */
export type McpTokenSource = "env" | "config" | "settings" | "none";

/** MCP 服务状态（GET /api/mcp）：令牌仅脱敏展示。 */
export interface McpStatus {
  enabled: boolean;
  source: McpTokenSource;
  masked_token: string;
}

/** 新生成的 MCP 令牌（POST /api/mcp/token）：明文仅本次响应返回一次。 */
export interface McpTokenGenerated {
  token: string;
  masked_token: string;
  source: McpTokenSource;
}

/** 事件名常量（与 events.rs 的 EV_* 常量对齐）。 */
export const EVENTS = {
  progress: "progress",
  reposLoaded: "repos-loaded",
  repoDetailsLoaded: "repo-details-loaded",
  repoUpdated: "repo-updated",
  repoDeleted: "repo-deleted",
  repoTransferred: "repo-transferred",
  mirrorsLoaded: "mirrors-loaded",
  targetRepoChecked: "target-repo-checked",
  operationResult: "operation-result",
} as const;
