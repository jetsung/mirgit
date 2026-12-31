/**
 * Web API 封装层：命令走 fetch（请求/响应），后台进展走 EventSource（SSE 事件订阅）。
 * 路由与参数名以 Rust 侧 src/web/mod.rs 的 axum 路由为准（snake_case JSON）。
 */
import type {
  ConfigView,
  McpStatus,
  McpTokenGenerated,
  MirrorsLoadedEvent,
  MirrorRefreshSource,
  OfficialUrls,
  OperationResultEvent,
  PlatformDraft,
  PlatformType,
  ProgressEvent,
  RepoDeletedEvent,
  RepoDetailsLoadedEvent,
  RepoTransferredEvent,
  RepoMetadataUpdate,
  RepoSummary,
  RepoUpdatedEvent,
  ReposLoadedEvent,
  TargetRepoCheckedEvent,
  EVENTS,
} from "./types";

// ----- fetch 基础封装 -----

/** 统一请求：JSON 编解码 + 非 2xx 抛出后端文案（commands::biz_error 的 {"error": …}）。 */
async function call<T>(path: string, init?: RequestInit): Promise<T> {
  const resp = await fetch(path, {
    headers: { "Content-Type": "application/json" },
    credentials: "same-origin",
    ...init,
  });
  if (!resp.ok) {
    let message = `请求失败（HTTP ${resp.status}）`;
    try {
      const body = (await resp.json()) as { message?: string; error?: string };
      if (body?.message) message = body.message;
      else if (body?.error) message = body.error;
    } catch {
      // 非 JSON 错误体：保留默认文案
    }
    throw new Error(message);
  }
  if (resp.status === 204) return undefined as T;
  return (await resp.json()) as T;
}

const post = <T>(path: string, body?: unknown) =>
  call<T>(path, { method: "POST", body: body === undefined ? undefined : JSON.stringify(body) });

/** 错误统一抛 Error（message 为后端 `{"message"}` 文案）：组件层 catch 到的是 Error。 */

// ----- 认证 -----

export interface AuthStatus {
  authenticated: boolean;
  /** 首次使用需先设置口令（由后端 password_set 取反推导）。 */
  needs_setup: boolean;
}

export const authStatus = (): Promise<AuthStatus> =>
  call<{ authenticated: boolean; password_set: boolean }>("/api/auth/status").then((s) => ({
    authenticated: s.authenticated,
    needs_setup: !s.password_set,
  }));
export const authSetup = (password: string) => post<void>("/api/auth/setup", { password });
export const authLogin = (password: string) => post<void>("/api/auth/login", { password });
export const authLogout = () => post<void>("/api/auth/logout");

// ----- 版本 -----

/** 后端版本号（`GET /api/version`）：用于认证页与底部信息展示。 */

// ----- 配置与仓库读取 -----

export const getConfig = () => call<ConfigView>("/api/config");
export const getRepos = () => call<RepoSummary[]>("/api/repos");
export const officialUrls = (platformType: PlatformType) =>
  call<OfficialUrls>(`/api/official-urls/${platformType}`);

// ----- 平台 CRUD -----

export const savePlatform = (draft: PlatformDraft) =>
  post<ConfigView["platforms"][number]>("/api/platforms", draft);
export const deletePlatform = (platformId: string) =>
  call<void>(`/api/platforms/${encodeURIComponent(platformId)}`, { method: "DELETE" });
/** 平台列表拖拽排序：按给定 id 顺序重排并落盘（后端接收裸字符串数组）。 */
export const reorderPlatforms = (orderedIds: string[]) =>
  post<void>("/api/platforms/reorder", orderedIds);

// ----- 全局设置 -----

/** 全局设置（commands::GlobalSettingsView）。 */
export interface GlobalSettings {
  request_timeout_secs: number;
}

export const getGlobalSettings = () => call<GlobalSettings>("/api/settings");
export const setGlobalSettings = (requestTimeoutSecs: number) =>
  call<GlobalSettings>("/api/settings", {
    method: "PUT",
    body: JSON.stringify({ request_timeout_secs: requestTimeoutSecs }),
  });

// ----- 访问令牌（管理端点经会话或 Bearer 认证；同一令牌用于 /mcp 与 REST API） -----

/** 读取访问令牌状态：启用状态、来源与脱敏令牌。 */
export const getAccessTokenStatus = () => call<McpStatus>("/api/token");
/** 生成（重置）数据库访问令牌：响应中的明文 token 仅返回一次。 */
export const generateAccessToken = () => post<McpTokenGenerated>("/api/token");
/** 停用（清除）数据库访问令牌。 */
export const deleteAccessToken = () =>
  call<{ ok: boolean }>("/api/token", { method: "DELETE" });

// ----- 选择与仓库任务 -----

export const selectPlatform = (platformId: string) =>
  post<void>("/api/select-platform", { platform_id: platformId });
/** 当前选中的源平台 id（后端状态；返回裸字符串或 null，页面重载后据此恢复选中）。 */
export const getSelectedPlatform = () => call<string | null>("/api/selected-platform");
export const refreshRepos = (platformId: string) =>
  post<void>("/api/refresh-repos", { platform_id: platformId });
export const fetchRepoDetails = (owner: string, name: string) =>
  post<void>("/api/fetch-repo-details", { owner, name });
export const updateRepo = (owner: string, name: string, update: RepoMetadataUpdate) =>
  post<void>("/api/update-repo", { owner, name, update });
export const deleteRepo = (owner: string, name: string) =>
  post<void>("/api/delete-repo", { owner, name });
export const repoDeleting = () => call<boolean>("/api/repo-deleting");
export const transferRepo = (owner: string, name: string, newOwner: string) =>
  post<void>("/api/transfer-repo", { owner, name, new_owner: newOwner });
export const repoTransferring = () => call<boolean>("/api/repo-transferring");
export const mirrorApplying = () => call<boolean>("/api/mirror-applying");

// ----- 镜像任务 -----

export const listMirrors = (owner: string, repoPath: string) =>
  post<void>("/api/list-mirrors", { owner, repo_path: repoPath });
export const addMirror = (
  targetPlatformId: string,
  path: string,
  sourceOwner: string,
  sourceRepo: string,
) =>
  post<void>("/api/add-mirror", {
    target_platform_id: targetPlatformId,
    path,
    source_owner: sourceOwner,
    source_repo: sourceRepo,
  });
export const removeMirror = (
  mirrorRef: string,
  sourceOwner: string,
  sourceRepo: string,
) =>
  post<void>("/api/remove-mirror", {
    mirror_ref: mirrorRef,
    source_owner: sourceOwner,
    source_repo: sourceRepo,
  });
export const checkTargetRepo = (
  targetPlatformId: string,
  path: string,
  description: string,
) =>
  post<void>("/api/check-target-repo", {
    target_platform_id: targetPlatformId,
    path,
    description,
  });
export const createTargetRepo = (
  targetPlatformId: string,
  path: string,
  privated: boolean,
  description: string,
) =>
  post<void>("/api/create-target-repo", {
    target_platform_id: targetPlatformId,
    path,
    private: privated,
    description,
  });

// ----- 外部跳转（服务端只回 URL，浏览器打开由前端负责） -----

export const openInBrowser = (url: string) =>
  post<{ url: string }>("/api/open-in-browser", { url }).then((v) => {
    window.open(v.url, "_blank", "noopener");
  });

// ----- 事件订阅（SSE） -----

type EventName = (typeof EVENTS)[keyof typeof EVENTS];

/** 单例 EventSource：所有事件共用一条 /api/events 连接。 */
let source: EventSource | null = null;

function ensureSource(): EventSource {
  if (!source || source.readyState === EventSource.CLOSED) {
    source = new EventSource("/api/events");
  }
  return source;
}

export type UnlistenFn = () => void;

export function onEvent<T>(
  name: EventName,
  handler: (payload: T) => void,
): Promise<UnlistenFn> {
  const es = ensureSource();
  const listener = (event: MessageEvent) => {
    try {
      handler(JSON.parse(event.data) as T);
    } catch (err) {
      console.error(`事件 ${name} 载荷解析失败`, err);
    }
  };
  es.addEventListener(name, listener as EventListener);
  return Promise.resolve(() => {
    es.removeEventListener(name, listener as EventListener);
  });
}

export const onProgress = (h: (p: ProgressEvent) => void) => onEvent<ProgressEvent>("progress", h);
export const onReposLoaded = (h: (p: ReposLoadedEvent) => void) =>
  onEvent<ReposLoadedEvent>("repos-loaded", h);
export const onRepoDetailsLoaded = (h: (p: RepoDetailsLoadedEvent) => void) =>
  onEvent<RepoDetailsLoadedEvent>("repo-details-loaded", h);
export const onRepoUpdated = (h: (p: RepoUpdatedEvent) => void) =>
  onEvent<RepoUpdatedEvent>("repo-updated", h);
export const onRepoDeleted = (h: (p: RepoDeletedEvent) => void) =>
  onEvent<RepoDeletedEvent>("repo-deleted", h);
export const onRepoTransferred = (h: (p: RepoTransferredEvent) => void) =>
  onEvent<RepoTransferredEvent>("repo-transferred", h);
export const onMirrorsLoaded = (h: (p: MirrorsLoadedEvent) => void) =>
  onEvent<MirrorsLoadedEvent>("mirrors-loaded", h);
export const onTargetRepoChecked = (h: (p: TargetRepoCheckedEvent) => void) =>
  onEvent<TargetRepoCheckedEvent>("target-repo-checked", h);
export const onOperationResult = (h: (p: OperationResultEvent) => void) =>
  onEvent<OperationResultEvent>("operation-result", h);

export type { MirrorRefreshSource };
