/**
 * 主应用（/app 页面）：平台侧栏 + 顶栏 + 仓库表 + 弹窗群 + toast + SSE 事件订阅。
 * 纯原生 DOM + 事件委托，无框架。后端持有业务快照，前端持有 UI 草稿。
 */
import "./pwa";
import * as api from "../api";
import {
  PLATFORM_TYPE_DISPLAY,
  type PlatformDraft,
  type PlatformType,
  type PlatformView,
  type RepoDetails,
  type RepoSummary,
} from "../types";
import {
  applyCheckRange,
  applySelectAll,
  computeSelectAllState,
  repoMatchesSearch,
  sortRepos,
  toggleRepoSort,
  type RepoSortColumn,
} from "../utils/repo-filter";
import { mirrorSettingsUrl, normalizeCodeupTargetPath, splitRepoPath } from "../utils/mirror-path";
import { truncate_chars } from "../utils/display";
import {
  batchItemKey,
  openBatchMirrorDialog,
  type BatchHandle,
  type BatchItemStatus,
  type BatchRunParams,
} from "./batch";
import {
  openCreateTargetConfirm,
  openGlobalSettingsDialog,
  openPlatformDeleteConfirm,
  openPlatformDialog,
  openRepoDeleteConfirm,
  openRepoTransferConfirm,
  type CreateTargetState,
} from "./dialogs";
import { openRepoEditDialog, type RepoEditHandle } from "./repo-edit";
import {
  clearToastDom,
  closePopover,
  errText,
  esc,
  isPopoverOpen,
  openPopover,
  showToastDom,
  type ToastKind,
} from "./ui";

/** 平台类型是否支持推送镜像（与 Rust providers::supports_push_mirrors 对齐）。 */
export function supportsPushMirrors(pt: PlatformType): boolean {
  return pt === "gitea" || pt === "forgejo" || pt === "atomgit" || pt === "gitlab";
}

/** 剥除镜像 URL 中的 `user:token@` 凭据段（与 Rust logic::sanitize_mirror_url 一致）。 */
export function sanitizeMirrorUrl(url: string): string {
  const m = url.match(/^([a-z][a-z0-9+.-]*:\/\/)([^@/]*)@(.*)$/);
  return m ? `${m[1]}${m[3]}` : url;
}

interface SortState {
  column: RepoSortColumn;
  ascending: boolean;
}

interface HoverState {
  repo: RepoSummary;
  x: number;
  y: number;
}

const state = {
  platforms: [] as PlatformView[],
  selectedId: null as string | null,
  repos: [] as RepoSummary[],
  loading: false,
  repoDeleting: false,
  repoTransferring: false,
  message: null as string | null,
  search: "",
  sort: null as SortState | null,
  selectedRepo: null as RepoSummary | null,
  hover: null as HoverState | null,
  checkedRepos: {} as Record<string, boolean>,
  checkAnchor: null as number | null,
};

const SIDEBAR_MIN_WIDTH = 200;
let sidebarWidth = 260;
let maximized = false;
let repoEditHandle: RepoEditHandle | null = null;
let batchHandle: BatchHandle | null = null;
let batchRunning = false;
let batchOpResolver: ((ok: boolean) => void) | null = null;
let batchRepoCheckResolver: ((exists: boolean) => void) | null = null;

/** 顶栏消息与 toast 同步显示（原 showToast）。 */
function showToast(message: string, kind: ToastKind = "success"): void {
  state.message = message;
  renderTopBar();
  showToastDom(message, kind);
}

function showError(message: string): void {
  showToast(message, "error");
}

function doVisit(url: string): void {
  api.openInBrowser(url).catch((e) => showError(errText(e)));
}

function selectedPlatform(): PlatformView | null {
  return state.platforms.find((p) => p.id === state.selectedId) ?? null;
}

function sourcePathOf(repo: RepoSummary): string {
  return repo.path !== "" ? repo.path : repo.name;
}

function filteredRepos(): RepoSummary[] {
  const matched = state.repos.filter((r) => repoMatchesSearch(r, state.search));
  return sortRepos(matched, state.sort?.column ?? null, state.sort?.ascending ?? true);
}

// ---------- 渲染：侧栏 ----------

function renderSidebar(): void {
  const list = document.getElementById("platform-list");
  const info = document.getElementById("platform-info");
  if (!list || !info) return;
  list.innerHTML =
    state.platforms
      .map(
        (p) => `<li class="platform-item" draggable="true" data-id="${esc(p.id)}">
          <button type="button" class="platform-row${p.id === state.selectedId ? " selected" : ""}" data-platform-row="${esc(p.id)}">${esc(p.name)} (${esc(
            PLATFORM_TYPE_DISPLAY[p.platform_type],
          )})</button>
        </li>`,
      )
      .join("") +
    (state.platforms.length === 0
      ? `<li class="sidebar-empty">尚无平台，点击下方「添加平台」开始</li>`
      : "");

  const selected = selectedPlatform();
  info.innerHTML = selected
    ? `<div class="platform-info">
        <div class="info-field"><span class="info-name">站点</span><span class="info-value">${esc(selected.web_url || "（未填写）")}</span></div>
        <div class="info-field"><span class="info-name">API</span><span class="info-value">${esc(selected.base_url || "（未填写）")}</span></div>
        <div class="info-field"><span class="info-name">令牌</span><span class="info-value">${esc(selected.masked_token || "（未填写）")}</span></div>
      </div>`
    : "";
}

// ---------- 渲染：顶栏 ----------

function renderTopBar(): void {
  const platformEl = document.getElementById("top-platform");
  const refreshBtn = document.getElementById("top-refresh") as HTMLButtonElement | null;
  const msgEl = document.getElementById("top-message");
  if (!platformEl || !refreshBtn || !msgEl) return;
  const sp = selectedPlatform();
  platformEl.textContent = `平台：${sp?.name ?? "（未选择）"}`;
  refreshBtn.disabled = state.loading || state.repoDeleting || state.repoTransferring;
  refreshBtn.title = state.repoDeleting
    ? "仓库删除进行中，完成后可刷新"
    : state.repoTransferring
      ? "仓库迁移进行中，完成后可刷新"
      : "";
  if (state.message) {
    msgEl.removeAttribute("hidden");
    msgEl.textContent = state.message;
    msgEl.setAttribute("title", state.message);
  } else {
    msgEl.setAttribute("hidden", "");
    msgEl.textContent = "";
  }
}

// ---------- 渲染：仓库表与工具行 ----------

function renderRepoTable(): void {
  const wrap = document.getElementById("repo-table-wrap");
  if (!wrap) return;
  const filtered = filteredRepos();
  const countEl = document.getElementById("repo-count");
  if (countEl) {
    countEl.textContent =
      state.search.trim() === ""
        ? `${state.repos.length} 个仓库`
        : `匹配 ${filtered.length} / ${state.repos.length}`;
  }
  const batchBtn = document.getElementById("batch-mirror-btn") as HTMLButtonElement | null;
  if (batchBtn) {
    batchBtn.disabled = !Object.values(state.checkedRepos).some((v) => v);
  }

  const visibleNames = filtered.map((r) => r.full_name);
  const selectAll = computeSelectAllState(visibleNames, state.checkedRepos);
  const indicator = (key: RepoSortColumn) =>
    state.sort?.column === key ? (state.sort.ascending ? " ▲" : " ▼") : "";
  const headerCell = (key: RepoSortColumn, cls: string, label: string) =>
    `<th class="${cls} sortable" data-sort="${key}">${label}${indicator(key)}</th>`;

  const rows = filtered
    .map((repo) => {
      const checked = state.checkedRepos[repo.full_name] === true;
      const desc = repo.description ?? "";
      return `<tr class="repo-row${repo.full_name === state.selectedRepo?.full_name ? " selected" : ""}" data-full-name="${esc(repo.full_name)}">
        <td class="col-check"><input type="checkbox" class="repo-check" data-check="${esc(repo.full_name)}" aria-label="勾选 ${esc(repo.full_name)}" ${
          checked ? "checked" : ""
        } /></td>
        <td class="col-repo"><button type="button" class="repo-name" data-repo-select="1"><span data-hover-name="1">${esc(repo.full_name)}</span></button></td>
        <td class="col-desc"><span class="${maximized ? "desc-full" : "desc-truncated"}" ${
          repo.description ? `title="${esc(repo.description)}"` : ""
        }>${maximized ? esc(desc) : esc(truncate_chars(desc, 30))}</span></td>
        <td class="col-visibility"><span class="${repo.private ? "vis-private" : "vis-public"}">${repo.private ? "私有" : "公开"}</span></td>
        <td class="col-updated">${esc(repo.updated_at ?? "—")}</td>
      </tr>`;
    })
    .join("");

  wrap.innerHTML = `<table class="repo-table">
    <thead class="repo-table-head"><tr>
      <th class="col-check"><input type="checkbox" id="select-all" aria-label="全选" ${selectAll === "all" ? "checked" : ""} /></th>
      ${headerCell("path", "col-repo", "仓库")}
      ${headerCell("description", "col-desc", "描述")}
      ${headerCell("visibility", "col-visibility", "可见性")}
      ${headerCell("updated", "col-updated", "最后更新")}
    </tr></thead>
    <tbody>${
      filtered.length === 0
        ? `<tr><td colspan="5" class="repo-table-empty">没有匹配的仓库</td></tr>`
        : rows
    }</tbody>
  </table>`;
  const selectAllEl = wrap.querySelector<HTMLInputElement>("#select-all");
  if (selectAllEl) selectAllEl.indeterminate = selectAll === "some";
}

// ---------- 渲染：仓库名悬停详情卡片 ----------

function renderHoverCard(): void {
  const root = document.getElementById("hover-root");
  if (!root) return;
  const h = state.hover;
  if (!h) {
    root.innerHTML = "";
    return;
  }
  const sp = selectedPlatform();
  const supportsMirror = supportsPushMirrors(sp?.platform_type ?? "gitea");
  const webUrl =
    sp && sp.web_url
      ? `${sp.web_url.replace(/\/+$/, "")}/${h.repo.owner}/${h.repo.path || h.repo.name}`
      : null;
  const mirrors = h.repo.push_mirrors ?? [];
  const field = (name: string, value: string) =>
    `<div class="tip-field"><span class="tip-name">${esc(name)}：</span><span class="tip-value">${esc(value)}</span></div>`;
  const mirrorHtml = !supportsMirror
    ? `<div class="tip-weak">当前平台不支持推送镜像配置</div>`
    : mirrors.length === 0
      ? `<div class="tip-weak">暂无配置的推送镜像</div>`
      : `<ul class="tip-mirror-list">${mirrors
          .map(
            (m) => `<li class="tip-mirror-item">
              <span class="tip-mirror-url">${esc(sanitizeMirrorUrl(m.url))}</span>
              ${m.force ? `<span class="tip-mirror-force">强制</span>` : ""}
              ${m.number_of_failures > 0 ? `<span class="tip-mirror-failures">失败: ${m.number_of_failures}</span>` : ""}
            </li>`,
          )
          .join("")}</ul>`;

  root.innerHTML = `<div style="position:fixed;left:${h.x}px;top:${h.y}px">
    <div class="repo-tooltip-card">
      <div class="tip-head">
        <span class="tip-fullname">${esc(h.repo.full_name)}</span>
        <span class="tip-visibility">[${h.repo.private ? "私有" : "公开"}]</span>
      </div>
      ${field("描述", h.repo.description ?? "（无描述）")}
      ${h.repo.website && h.repo.website.trim() !== "" ? field("主页", h.repo.website.trim()) : ""}
      ${webUrl && webUrl.trim() !== "" ? field("网址", webUrl.trim()) : ""}
      ${field("更新", h.repo.updated_at ?? "—")}
      <hr class="tip-separator" />
      <div class="tip-mirror-head">推送镜像 (${mirrors.length})</div>
      ${mirrorHtml}
    </div>
  </div>`;
}

// ---------- 侧栏宽度与窗口最大化 ----------

function applySidebarWidth(): void {
  const sidebarEl = document.getElementById("sidebar");
  if (!sidebarEl) return;
  const maxWidth = Math.floor(window.innerWidth / 3);
  const clamped = Math.min(
    Math.max(sidebarWidth, SIDEBAR_MIN_WIDTH),
    Math.max(maxWidth, SIDEBAR_MIN_WIDTH),
  );
  sidebarEl.style.width = `${clamped}px`;
}

function updateMaximized(): void {
  const next =
    window.innerWidth >= window.screen.width - 8 &&
    window.innerHeight >= window.screen.height - 8;
  if (next !== maximized) {
    maximized = next;
    renderRepoTable();
  }
}

// ---------- 勾选与仓库操作 ----------

function toggleRepoCheck(repo: RepoSummary, shiftKey: boolean): void {
  const visible = filteredRepos().map((r) => r.full_name);
  const index = visible.indexOf(repo.full_name);
  if (index < 0) return;
  if (shiftKey) {
    state.checkedRepos = applyCheckRange(visible, state.checkAnchor, index, state.checkedRepos);
  } else {
    state.checkedRepos = {
      ...state.checkedRepos,
      [repo.full_name]: !(state.checkedRepos[repo.full_name] === true),
    };
  }
  state.checkAnchor = index;
  renderRepoTable();
}

function toggleSelectAll(): void {
  const visible = filteredRepos().map((r) => r.full_name);
  const selectAll = computeSelectAllState(visible, state.checkedRepos);
  state.checkedRepos = applySelectAll(visible, state.checkedRepos, selectAll === "none");
  renderRepoTable();
}

function selectRepo(repo: RepoSummary): void {
  state.selectedRepo = repo;
  for (const tr of document.querySelectorAll<HTMLElement>(".repo-row")) {
    tr.classList.toggle("selected", tr.dataset.fullName === repo.full_name);
  }
  api.fetchRepoDetails(repo.owner, repo.name).catch((e) => showError(errText(e)));
}

async function refresh(): Promise<void> {
  if (!state.selectedId) return;
  state.loading = true;
  renderTopBar();
  showToast("正在刷新仓库列表…", "sticky");
  try {
    await api.refreshRepos(state.selectedId);
  } catch (e) {
    state.loading = false;
    renderTopBar();
    showError(errText(e));
  }
}

async function selectPlatform(id: string): Promise<void> {
  if (id === state.selectedId) return;
  state.selectedId = id;
  state.search = "";
  state.sort = null;
  state.selectedRepo = null;
  state.hover = null;
  state.checkedRepos = {};
  state.checkAnchor = null;
  const searchEl = document.getElementById("repo-search") as HTMLInputElement | null;
  if (searchEl) searchEl.value = "";
  renderSidebar();
  renderHoverCard();
  renderTopBar();
  renderRepoTable();
  try {
    await api.selectPlatform(id);
    const rs = await api.getRepos();
    state.repos = rs;
    renderRepoTable();
    const name = state.platforms.find((p) => p.id === id)?.name ?? "";
    // 切换平台是轻量操作：不弹 toast（toast 会冻结交互 4 秒），仅顶栏瞬时消息提示。
    state.message =
      rs.length > 0
        ? `已选择平台 "${name}"（缓存 ${rs.length} 个仓库），点击刷新更新`
        : `已选择平台 "${name}"，点击刷新加载仓库`;
    renderTopBar();
  } catch (e) {
    showError(errText(e));
  }
}

function reorderPlatforms(fromId: string, toId: string): void {
  const ids = state.platforms.map((p) => p.id);
  const from = ids.indexOf(fromId);
  const to = ids.indexOf(toId);
  if (from < 0 || to < 0 || from === to) return;
  ids.splice(to, 0, ids.splice(from, 1)[0]);
  const prev = state.platforms;
  const byId = new Map(prev.map((p) => [p.id, p]));
  state.platforms = ids.map((id) => byId.get(id)!);
  renderSidebar();
  api.reorderPlatforms(ids).catch((e) => {
    // 落盘失败：回滚内存顺序并提示。
    state.platforms = prev;
    renderSidebar();
    showError(errText(e));
  });
}

async function savePlatform(draft: PlatformDraft): Promise<void> {
  const view = await api.savePlatform(draft);
  state.platforms = (await api.getConfig()).platforms;
  renderSidebar();
  renderTopBar();
  showToast(`已保存平台「${view.name}」`, "success");
}

async function deletePlatformConfirm(platform: PlatformView): Promise<void> {
  try {
    await api.deletePlatform(platform.id);
    state.platforms = (await api.getConfig()).platforms;
    if (state.selectedId === platform.id) {
      state.selectedId = null;
      state.repos = [];
      state.selectedRepo = null;
      state.checkedRepos = {};
      state.checkAnchor = null;
      state.hover = null;
      renderHoverCard();
      renderRepoTable();
    }
    renderSidebar();
    renderTopBar();
    showToast(`已删除平台「${platform.name}」`, "success");
  } catch (e) {
    showError(errText(e));
  }
}

// ---------- 仓库编辑与镜像 ----------

function openRepoEdit(repo: RepoSummary): void {
  state.selectedRepo = repo;
  for (const tr of document.querySelectorAll<HTMLElement>(".repo-row")) {
    tr.classList.toggle("selected", tr.dataset.fullName === repo.full_name);
  }
  const sp = selectedPlatform();
  const repoUrl =
    sp && sp.web_url
      ? `${sp.web_url.replace(/\/+$/, "")}/${repo.owner}/${repo.path || repo.name}`
      : null;
  const settingsUrl = sp ? mirrorSettingsUrl(sp, repo.owner, repo.path || repo.name) : null;
  const canPush = sp ? supportsPushMirrors(sp.platform_type) : false;
  const supportsMirror = canPush && settingsUrl !== null;

  const handle = openRepoEditDialog(repo, repoUrl, settingsUrl, {
    supportsMirror,
    sourcePlatformId: state.selectedId,
    getPlatforms: () => state.platforms,
    onSave: async (owner, name, update) => {
      await api.updateRepo(owner, name, update);
      showToast(`仓库 ${owner}/${name} 已更新到平台并同步`, "success");
    },
    onVisit: (url) => doVisit(url),
    onMirrorRefresh: () => {
      const sr = state.selectedRepo;
      if (!sr) return;
      handle.setMirrorsLoading(true);
      api.listMirrors(sr.owner, sourcePathOf(sr)).catch((e) => {
        handle.setMirrorsLoading(false);
        showError(errText(e));
      });
    },
    onMirrorAdd: (target, path) => {
      const sr = state.selectedRepo;
      if (!sr) return;
      handle.setMirrorApplying(true);
      showToast(`正在为 ${target.name} 创建推送镜像…`, "sticky");
      api.addMirror(target.id, path, sr.owner, sourcePathOf(sr)).catch((e) => {
        handle.setMirrorApplying(false);
        showError(errText(e));
      });
    },
    onMirrorRemove: (target, mirrorRef) => {
      const sr = state.selectedRepo;
      if (!sr) return;
      handle.setMirrorApplying(true);
      showToast(`正在移除 ${target.name} 的推送镜像…`, "sticky");
      api.removeMirror(mirrorRef, sr.owner, sourcePathOf(sr)).catch((e) => {
        handle.setMirrorApplying(false);
        showError(errText(e));
      });
    },
    onMirrorCreate: (target, rawPath) => {
      const sr = state.selectedRepo;
      const path = normalizeCodeupTargetPath(target, rawPath, target.username);
      showToast(`正在检测 ${target.name} 的仓库 ${path}…`, "sticky");
      api.checkTargetRepo(target.id, path, sr?.description ?? "").catch((e) => showError(errText(e)));
    },
  });
  repoEditHandle = handle;

  if (canPush) {
    handle.setMirrorsLoading(true);
    api.listMirrors(repo.owner, sourcePathOf(repo)).catch((e) => {
      handle.setMirrorsLoading(false);
      showError(errText(e));
    });
  }
}

function openRepoTransfer(repo: RepoSummary): void {
  const sp = selectedPlatform();
  const owners = state.repos.map((r) => r.owner);
  openRepoTransferConfirm({
    draft: { owner: repo.owner, name: repo.name, full_name: repo.full_name },
    platformName: sp?.name ?? "",
    platformType: sp?.platform_type ?? "gitea",
    owners,
    onConfirm: (target) => {
      state.repoTransferring = true;
      renderTopBar();
      showToast(`正在迁移仓库 ${repo.owner}/${repo.name} 至 ${target} …`, "sticky");
      api.transferRepo(repo.owner, repo.name, target).catch((e) => {
        state.repoTransferring = false;
        renderTopBar();
        showError(errText(e));
      });
    },
  });
}

function openRepoDelete(repo: RepoSummary): void {
  const sp = selectedPlatform();
  const groupControlUrl =
    sp && sp.platform_type === "cnb" && sp.web_url
      ? `${sp.web_url.replace(/\/+$/, "")}/${repo.owner.split("/")[0]}/-/settings/groupControl`
      : null;
  openRepoDeleteConfirm({
    draft: { owner: repo.owner, name: repo.name, full_name: repo.full_name },
    platformName: sp?.name ?? "",
    platformType: sp?.platform_type ?? "gitea",
    groupControlUrl,
    onConfirm: () => {
      state.repoDeleting = true;
      renderTopBar();
      showToast(`正在删除仓库 ${repo.owner}/${repo.name} …`, "sticky");
      api.deleteRepo(repo.owner, repo.name).catch((e) => {
        state.repoDeleting = false;
        renderTopBar();
        showError(errText(e));
      });
    },
    onVisit: (url) => doVisit(url),
  });
}

function handleCreateTarget(draft: CreateTargetState, privated: boolean): void {
  showToast(`正在在 ${draft.target.name} 创建仓库 ${draft.path}…`, "sticky");
  api
    .createTargetRepo(draft.target.id, draft.path, privated, draft.description)
    .catch((e) => showError(errText(e)));
}

// ---------- 事件订阅（SSE） ----------

function updateRepoRow(details: RepoDetails): void {
  state.repos = state.repos.map((r) =>
    r.owner === details.owner && r.name === details.name
      ? {
          ...r,
          description: details.description,
          website: details.website,
          private: details.private,
          updated_at: details.updated_at,
        }
      : r,
  );
  renderRepoTable();
}

function subscribeEvents(): void {
  api.onProgress((p) => showToast(p.message, "sticky"));
  api.onReposLoaded((e) => {
    // 刷新期间若已切换平台（事件带旧平台 id），不覆盖当前平台列表。
    if (e.platform_id !== state.selectedId) return;
    state.loading = false;
    state.repos = e.repos;
    renderRepoTable();
    renderTopBar();
    showToast(`已加载 ${e.repos.length} 个仓库`, "success");
  });
  api.onRepoDetailsLoaded((e) => updateRepoRow(e.details));
  api.onRepoUpdated((e) => updateRepoRow(e.details));
  api.onRepoDeleted((e) => {
    state.repoDeleting = false;
    state.repos = state.repos.filter((r) => !(r.owner === e.owner && r.name === e.name));
    if (
      state.selectedRepo &&
      state.selectedRepo.owner === e.owner &&
      state.selectedRepo.name === e.name
    ) {
      state.selectedRepo = null;
    }
    renderRepoTable();
    renderTopBar();
  });
  api.onRepoTransferred((e) => {
    if (e.platform_id !== state.selectedId) return;
    const applyTransfer = (r: RepoSummary): RepoSummary =>
      r.owner === e.owner && r.name === e.name
        ? { ...r, owner: e.new_owner, full_name: e.new_full_name, web_url: null }
        : r;
    state.repos = state.repos.map(applyTransfer);
    if (
      state.selectedRepo &&
      state.selectedRepo.owner === e.owner &&
      state.selectedRepo.name === e.name
    ) {
      state.selectedRepo = applyTransfer(state.selectedRepo);
    }
    renderRepoTable();
    renderTopBar();
  });
  api.onMirrorsLoaded((e) => {
    repoEditHandle?.setMirrors(e.mirrors);
    if (e.source === "action") {
      repoEditHandle?.setMirrorApplying(false);
      showToast("镜像列表已更新", "success");
    }
  });
  api.onTargetRepoChecked((e) => {
    // 批次驱动器挂起等待时优先消费本事件（同一时刻仅一项执行），不走单条确认窗流程。
    if (batchRepoCheckResolver) {
      const resolve = batchRepoCheckResolver;
      batchRepoCheckResolver = null;
      resolve(e.exists);
      return;
    }
    const target = state.platforms.find((p) => p.id === e.target_platform_id);
    if (!target) return;
    if (e.exists) {
      const [owner, repoName] = splitRepoPath(e.path, target.username);
      showToast(`仓库 ${owner}/${repoName} 已存在于 ${target.name}，无需创建`, "success");
    } else {
      // 「检测中…」的 sticky toast 需主动撤掉，否则一直悬在确认窗下。
      clearToastDom();
      const draft: CreateTargetState = { target, path: e.path, description: e.description };
      openCreateTargetConfirm({ draft, onConfirm: (privated) => handleCreateTarget(draft, privated) });
    }
  });
  api.onOperationResult((e) => {
    // 批次驱动器挂起等待时优先消费本事件（行归属由串行互斥保证）。
    if (batchOpResolver) {
      const resolve = batchOpResolver;
      batchOpResolver = null;
      resolve(e.ok);
    }
    // 任何操作结果到达即代表后台操作结束：复位删除/迁移/镜像执行中标志。
    state.repoDeleting = false;
    state.repoTransferring = false;
    state.loading = false;
    repoEditHandle?.setMirrorApplying(false);
    renderTopBar();
    if (e.ok) showToast(e.message, "success");
    else showError(e.message);
  });
}

// ---------- 批量设置镜像：逐仓库逐平台串行驱动器 ----------

async function runBatch(params: BatchRunParams): Promise<void> {
  if (batchRunning) return;
  batchRunning = true;
  const status: Record<string, BatchItemStatus> = {};
  batchHandle?.update({ running: true, status: { ...status }, summary: null });
  const total = params.items.length;
  let ok = 0;
  let failed = 0;
  let skipped = 0;
  const touched = new Map<string, { owner: string; path: string }>();
  try {
    for (let i = 0; i < total; i++) {
      const item = params.items[i];
      const key = batchItemKey(item.repo.full_name, item.platform.id);
      const repoPath = item.repo.path || item.repo.name;
      touched.set(item.repo.full_name, { owner: item.repo.owner, path: repoPath });
      status[key] = "running";
      batchHandle?.update({ status: { ...status } });
      showToast(`正在批量处理第 ${i + 1}/${total} 项…`, "sticky");
      // 仅更新密钥：无镜像的项跳过（不发任何平台请求）。
      if (params.mode === "update-secrets" && item.ref === null) {
        status[key] = "skipped";
        skipped++;
        batchHandle?.update({ status: { ...status } });
        continue;
      }
      // 建仓（仅添加模式勾选且需要新增镜像的项）：先检测存在性，缺失则创建。
      if (params.createRepo && params.mode !== "update-secrets" && item.ref === null) {
        const exists = await new Promise<boolean>((resolve) => {
          batchRepoCheckResolver = resolve;
          void api.checkTargetRepo(item.platform.id, item.path, item.repo.description ?? "");
        });
        if (!exists) {
          const created = await new Promise<boolean>((resolve) => {
            batchOpResolver = resolve;
            void api.createTargetRepo(
              item.platform.id,
              item.path,
              params.visibility === "private",
              item.repo.description ?? "",
            );
          });
          if (!created) {
            status[key] = "failed";
            failed++;
            batchHandle?.update({ status: { ...status } });
            continue;
          }
        }
      }
      // 已有镜像：先删后加（用本次组装的凭据重建）。
      if (item.ref !== null) {
        const delOk = await new Promise<boolean>((resolve) => {
          batchOpResolver = resolve;
          void api.removeMirror(item.ref!, item.repo.owner, repoPath);
        });
        if (!delOk) {
          status[key] = "failed";
          failed++;
          batchHandle?.update({ status: { ...status } });
          continue;
        }
      }
      const addOk = await new Promise<boolean>((resolve) => {
        batchOpResolver = resolve;
        void api.addMirror(item.platform.id, item.path, item.repo.owner, repoPath);
      });
      status[key] = addOk ? "ok" : "failed";
      if (addOk) ok++;
      else failed++;
      batchHandle?.update({ status: { ...status } });
    }
  } finally {
    batchRunning = false;
    const summary = `成功 ${ok}、失败 ${failed}、跳过 ${skipped}`;
    batchHandle?.update({ running: false, status: { ...status }, summary });
    showToast(
      failed > 0
        ? `批量镜像完成：成功 ${ok}、失败 ${failed}、跳过 ${skipped}`
        : `批量镜像完成：成功 ${ok}、跳过 ${skipped}`,
      failed > 0 ? "error" : "success",
    );
    // 刷新受影响仓库的镜像缓存（list_mirrors 事件回写仓库缓存）。
    for (const { owner, path } of touched.values()) {
      void api.listMirrors(owner, path);
    }
  }
}

function openBatch(): void {
  const repos = state.repos.filter((r) => state.checkedRepos[r.full_name] === true);
  batchHandle = openBatchMirrorDialog({
    repos,
    platforms: state.platforms,
    sourcePlatformId: state.selectedId ?? "",
    onRun: (params) => {
      void runBatch(params);
    },
    onClose: () => {
      batchHandle = null;
    },
  });
}

// ---------- 静态 DOM 事件绑定 ----------

function bindEvents(): void {
  const settingsBtn = document.getElementById("settings-button");
  settingsBtn?.addEventListener("click", () => {
    if (isPopoverOpen("settings")) {
      closePopover();
      return;
    }
    openPopover({
      kind: "settings",
      anchor: settingsBtn,
      direction: "up",
      items: [
        {
          label: "添加平台",
          onSelect: () => openPlatformDialog({ platform: null, onSave: savePlatform }),
        },
        {
          label: "全局设置",
          onSelect: () =>
            openGlobalSettingsDialog({
              onSaved: (s) =>
                showToast(`全局设置已保存：请求超时 ${s.request_timeout_secs} 秒`, "success"),
            }),
        },
        {
          label: "退出登录",
          onSelect: () => {
            // 无论登出请求是否成功都回到登录页；菜单项点击时菜单已先收起。
            void api
              .authLogout()
              .catch(() => {})
              .finally(() => location.replace("/login"));
          },
        },
      ],
    });
  });

  // 侧栏平台列表：选中 / 右键菜单 / 拖拽排序
  const list = document.getElementById("platform-list");
  if (list) {
    let draggingId: string | null = null;
    let dragOverId: string | null = null;
    const clearDragMarks = () => {
      for (const el of list.querySelectorAll<HTMLElement>("li.platform-item")) {
        el.classList.remove("dragging", "drag-over");
      }
    };
    list.addEventListener("click", (e) => {
      const btn = (e.target as HTMLElement).closest<HTMLElement>("[data-platform-row]");
      if (!btn) return;
      closePopover();
      void selectPlatform(btn.dataset.platformRow!);
    });
    list.addEventListener("contextmenu", (e) => {
      const btn = (e.target as HTMLElement).closest<HTMLElement>("[data-platform-row]");
      if (!btn) return;
      e.preventDefault();
      const platform = state.platforms.find((p) => p.id === btn.dataset.platformRow);
      if (!platform) return;
      openPopover({
        kind: "platform-context",
        anchor: btn,
        items: [
          {
            label: "访问",
            disabled: !platform.web_url,
            onSelect: () => {
              if (platform.web_url) doVisit(platform.web_url);
            },
          },
          { label: "编辑", onSelect: () => openPlatformDialog({ platform, onSave: savePlatform }) },
          {
            label: "删除",
            onSelect: () => openPlatformDeleteConfirm({ platform, onConfirm: deletePlatformConfirm }),
          },
        ],
      });
    });
    list.addEventListener("dragstart", (e) => {
      const item = (e.target as HTMLElement).closest<HTMLElement>("li.platform-item");
      if (!item || !item.dataset.id) return;
      const dt = (e as DragEvent).dataTransfer;
      if (dt) {
        dt.effectAllowed = "move";
        // dataTransfer 必须写入数据，Firefox/WebView 才会启动拖拽。
        dt.setData("text/plain", item.dataset.id);
      }
      draggingId = item.dataset.id;
      item.classList.add("dragging");
    });
    list.addEventListener("dragover", (e) => {
      const item = (e.target as HTMLElement).closest<HTMLElement>("li.platform-item");
      if (!item || draggingId === null || item.dataset.id === draggingId) return;
      e.preventDefault();
      const dt = (e as DragEvent).dataTransfer;
      if (dt) dt.dropEffect = "move";
      if (dragOverId !== item.dataset.id) {
        dragOverId = item.dataset.id ?? null;
        for (const el of list.querySelectorAll<HTMLElement>("li.platform-item")) {
          el.classList.toggle(
            "drag-over",
            el.dataset.id === dragOverId && el.dataset.id !== draggingId,
          );
        }
      }
    });
    list.addEventListener("drop", (e) => {
      const item = (e.target as HTMLElement).closest<HTMLElement>("li.platform-item");
      if (!item) return;
      e.preventDefault();
      const fromId = draggingId ?? (e as DragEvent).dataTransfer?.getData("text/plain") ?? "";
      const toId = item.dataset.id ?? "";
      draggingId = null;
      dragOverId = null;
      clearDragMarks();
      if (fromId && toId && fromId !== toId) reorderPlatforms(fromId, toId);
    });
    list.addEventListener("dragend", () => {
      draggingId = null;
      dragOverId = null;
      clearDragMarks();
    });
  }

  // 侧栏宽度拖拽：200 ~ 主窗体宽度的 1/3。
  const resizer = document.getElementById("sidebar-resizer");
  resizer?.addEventListener("mousedown", (e) => {
    e.preventDefault();
    const startX = (e as MouseEvent).clientX;
    const maxWidth = Math.floor(window.innerWidth / 3);
    const startWidth = Math.min(
      Math.max(sidebarWidth, SIDEBAR_MIN_WIDTH),
      Math.max(maxWidth, SIDEBAR_MIN_WIDTH),
    );
    const onMove = (ev: MouseEvent) => {
      sidebarWidth = Math.min(
        Math.max(startWidth + ev.clientX - startX, SIDEBAR_MIN_WIDTH),
        Math.max(maxWidth, SIDEBAR_MIN_WIDTH),
      );
      applySidebarWidth();
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  });

  document.getElementById("top-refresh")?.addEventListener("click", () => {
    void refresh();
  });

  const searchEl = document.getElementById("repo-search") as HTMLInputElement | null;
  searchEl?.addEventListener("input", () => {
    state.search = searchEl.value;
    renderRepoTable();
  });

  document.getElementById("batch-mirror-btn")?.addEventListener("click", () => openBatch());

  // 仓库表事件委托（排序 / 勾选 / 全选 / 选中 / 右键菜单 / 悬停详情卡片）
  const wrap = document.getElementById("repo-table-wrap");
  if (wrap) {
    wrap.addEventListener("click", (e) => {
      const target = e.target as HTMLElement;
      const th = target.closest<HTMLElement>("th[data-sort]");
      if (th) {
        state.sort = toggleRepoSort(state.sort, th.dataset.sort as RepoSortColumn);
        renderRepoTable();
        return;
      }
      const check = target.closest<HTMLInputElement>("input.repo-check");
      if (check && check.dataset.check) {
        const repo = state.repos.find((r) => r.full_name === check.dataset.check);
        if (repo) toggleRepoCheck(repo, (e as MouseEvent).shiftKey);
        return;
      }
      if (target.closest("#select-all")) {
        toggleSelectAll();
        return;
      }
      const nameBtn = target.closest<HTMLElement>(".repo-name");
      if (nameBtn) {
        const fn = nameBtn.closest<HTMLElement>("tr")?.dataset.fullName ?? "";
        const repo = state.repos.find((r) => r.full_name === fn);
        if (repo) selectRepo(repo);
      }
    });
    wrap.addEventListener("contextmenu", (e) => {
      const nameBtn = (e.target as HTMLElement).closest<HTMLElement>(".repo-name");
      if (!nameBtn) return;
      e.preventDefault();
      const fn = nameBtn.closest<HTMLElement>("tr")?.dataset.fullName ?? "";
      const repo = state.repos.find((r) => r.full_name === fn);
      if (!repo) return;
      // 右键打开上下文菜单时同步关闭悬停详情卡片。
      state.hover = null;
      renderHoverCard();
      openPopover({
        kind: "repo-context",
        anchor: nameBtn,
        items: [
          {
            label: "访问",
            onSelect: () => {
              const base = selectedPlatform()?.web_url.replace(/\/+$/, "") ?? "";
              if (base !== "") doVisit(`${base}/${repo.owner}/${repo.path || repo.name}`);
            },
          },
          { label: "编辑", onSelect: () => openRepoEdit(repo) },
          {
            label: "迁移",
            disabled: state.repoDeleting || state.repoTransferring || state.loading,
            title: state.repoDeleting
              ? "仓库删除进行中"
              : state.repoTransferring
                ? "仓库迁移进行中"
                : state.loading
                  ? "仓库列表加载中"
                  : undefined,
            onSelect: () => openRepoTransfer(repo),
          },
          {
            label: "删除",
            disabled: state.repoDeleting || state.repoTransferring || state.loading,
            title: state.repoDeleting
              ? "仓库删除进行中"
              : state.repoTransferring
                ? "仓库迁移进行中"
                : state.loading
                  ? "仓库列表加载中"
                  : undefined,
            onSelect: () => openRepoDelete(repo),
          },
        ],
      });
    });
    wrap.addEventListener("mouseover", (e) => {
      const span = (e.target as HTMLElement).closest<HTMLElement>("[data-hover-name]");
      if (!span) return;
      const fn = span.closest<HTMLElement>("tr")?.dataset.fullName ?? "";
      const repo = state.repos.find((r) => r.full_name === fn);
      if (!repo) return;
      const rect = span.getBoundingClientRect();
      state.hover = { repo, x: rect.right + 8, y: rect.top };
      renderHoverCard();
    });
    wrap.addEventListener("mouseout", (e) => {
      const span = (e.target as HTMLElement).closest<HTMLElement>("[data-hover-name]");
      if (!span) return;
      state.hover = null;
      renderHoverCard();
    });
  }

  window.addEventListener("resize", () => {
    applySidebarWidth();
    updateMaximized();
  });
}

async function loadInitial(): Promise<void> {
  try {
    const cfg = await api.getConfig();
    state.platforms = cfg.platforms;
    renderSidebar();
    // 后端 selected_platform_id 是选中状态的真源：页面重载后据此恢复平台选择。
    const selected = await api.getSelectedPlatform();
    if (selected) state.selectedId = selected;
    const rs = await api.getRepos();
    state.repos = rs;
    renderSidebar();
    renderTopBar();
    renderRepoTable();
  } catch (e) {
    showError(errText(e));
  }
}

/** 应用入口（页面脚本在确认已登录后调用）。 */
export function startApp(): void {
  bindEvents();
  subscribeEvents();
  applySidebarWidth();
  updateMaximized();
  renderTopBar();
  renderRepoTable();
  void loadInitial();
}
