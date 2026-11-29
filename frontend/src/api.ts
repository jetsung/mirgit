/**
 * Tauri IPC 封装层：命令走 invoke（请求/响应），后台进展走 listen（事件订阅）。
 * 命令名与参数名以 Rust 侧 #[tauri::command] 为准（参数默认 camelCase 转换）。
 */
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ConfigView,
  MirrorsLoadedEvent,
  MirrorRefreshSource,
  OfficialUrls,
  OperationResultEvent,
  PlatformDraft,
  PlatformType,
  ProgressEvent,
  ProxyEntry,
  RepoDeletedEvent,
  RepoDetailsLoadedEvent,
  RepoMetadataUpdate,
  RepoSummary,
  RepoUpdatedEvent,
  ReposLoadedEvent,
  TargetRepoCheckedEvent,
  EVENTS,
} from "./types";

// ----- 配置读取 -----

export const getConfig = () => invoke<ConfigView>("get_config");
export const getRepos = () => invoke<RepoSummary[]>("get_repos");
export const officialUrls = (platformType: PlatformType) =>
  invoke<OfficialUrls>("official_urls", { platformType });

// ----- 平台 CRUD -----

export const savePlatform = (draft: PlatformDraft) =>
  invoke<ConfigView["platforms"][number]>("save_platform", { draft });
export const deletePlatform = (platformId: string) =>
  invoke<void>("delete_platform", { platformId });
/** 平台列表拖拽排序：按给定 id 顺序重排并落盘。 */
export const reorderPlatforms = (orderedIds: string[]) =>
  invoke<void>("reorder_platforms", { orderedIds });

// ----- 代理 CRUD -----

export const addProxy = (name: string, url: string) =>
  invoke<ProxyEntry[]>("add_proxy", { name, url });
export const deleteProxy = (proxyId: string) =>
  invoke<ProxyEntry[]>("delete_proxy", { proxyId });

// ----- 全局设置 -----

/** 全局设置（commands::GlobalSettingsView）。 */
export interface GlobalSettings {
  request_timeout_secs: number;
}

export const getGlobalSettings = () => invoke<GlobalSettings>("get_global_settings");
export const setGlobalSettings = (requestTimeoutSecs: number) =>
  invoke<GlobalSettings>("set_global_settings", { requestTimeoutSecs });

// ----- 选择与仓库任务 -----

export const selectPlatform = (platformId: string) =>
  invoke<void>("select_platform", { platformId });
/** 当前选中的源平台 id（后端状态；前端页面重载后据此恢复选中状态）。 */
export const getSelectedPlatform = () =>
  invoke<string | null>("get_selected_platform");
export const refreshRepos = (platformId: string) =>
  invoke<void>("refresh_repos", { platformId });
export const fetchRepoDetails = (owner: string, name: string) =>
  invoke<void>("fetch_repo_details", { owner, name });
export const updateRepo = (owner: string, name: string, update: RepoMetadataUpdate) =>
  invoke<void>("update_repo", { owner, name, update });
export const deleteRepo = (owner: string, name: string) =>
  invoke<void>("delete_repo", { owner, name });
export const repoDeleting = () => invoke<boolean>("repo_deleting");
export const mirrorApplying = () => invoke<boolean>("mirror_applying");

// ----- 镜像任务 -----

export const listMirrors = (owner: string, repoPath: string) =>
  invoke<void>("list_mirrors", { owner, repoPath });
export const addMirror = (
  targetPlatformId: string,
  path: string,
  sourceOwner: string,
  sourceRepo: string,
) => invoke<void>("add_mirror", { targetPlatformId, path, sourceOwner, sourceRepo });
export const removeMirror = (
  mirrorRef: string,
  sourceOwner: string,
  sourceRepo: string,
) => invoke<void>("remove_mirror", { mirrorRef, sourceOwner, sourceRepo });
export const checkTargetRepo = (
  targetPlatformId: string,
  path: string,
  description: string,
) => invoke<void>("check_target_repo", { targetPlatformId, path, description });
export const createTargetRepo = (
  targetPlatformId: string,
  path: string,
  privated: boolean,
  description: string,
) =>
  invoke<void>("create_target_repo", {
    targetPlatformId,
    path,
    private: privated,
    description,
  });

// ----- 外部跳转（唯一允许的浏览器唤起通道） -----

export const openInBrowser = (url: string) =>
  invoke<void>("open_in_browser", { url });

// ----- 事件订阅 -----

type EventName = (typeof EVENTS)[keyof typeof EVENTS];

export function onEvent<T>(
  name: EventName,
  handler: (payload: T) => void,
): Promise<UnlistenFn> {
  return listen<T>(name, (event) => handler(event.payload));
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
export const onMirrorsLoaded = (h: (p: MirrorsLoadedEvent) => void) =>
  onEvent<MirrorsLoadedEvent>("mirrors-loaded", h);
export const onTargetRepoChecked = (h: (p: TargetRepoCheckedEvent) => void) =>
  onEvent<TargetRepoCheckedEvent>("target-repo-checked", h);
export const onOperationResult = (h: (p: OperationResultEvent) => void) =>
  onEvent<OperationResultEvent>("operation-result", h);

export type { MirrorRefreshSource };
