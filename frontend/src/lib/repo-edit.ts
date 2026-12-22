/**
 * 仓库编辑弹窗（信息 / 镜像两页签）+ 镜像标签页（MirrorTab）。
 * 纯原生 DOM：状态在本模块局部变量；镜像列表加载等异步结果经返回的 handle 回写。
 */
import {
  PLATFORM_TYPE_DISPLAY,
  type PlatformView,
  type PushMirrorInfo,
  type RepoMetadataUpdate,
  type RepoSummary,
} from "../types";
import {
  defaultMirrorTargetPath,
  existingMirrorTargetPath,
  mirrorOwnedByPlatform,
  normalizeCodeupTargetPath,
  parseMirrorTarget,
} from "../utils/mirror-path";
import { createModal, errText, esc } from "./ui";

export const MIRROR_TOTAL_LIMIT = 5;
/** 破坏性动作（镜像「移除」）的前景色：复用既有错误提示色。 */
export const MIRROR_REMOVE_COLOR = "rgb(200, 60, 20)";

export interface RepoEditCallbacks {
  /** 源平台是否支持推送镜像（决定镜像标签是否渲染）。 */
  supportsMirror: boolean;
  sourcePlatformId: string | null;
  getPlatforms: () => PlatformView[];
  onSave: (owner: string, name: string, update: RepoMetadataUpdate) => Promise<void>;
  onVisit: (url: string) => void;
  onMirrorRefresh: () => void;
  onMirrorAdd: (target: PlatformView, path: string) => void;
  onMirrorRemove: (target: PlatformView, mirrorRef: string) => void;
  onMirrorCreate: (target: PlatformView, path: string) => void;
}

export interface RepoEditHandle {
  close(): void;
  isOpen(): boolean;
  setMirrors(mirrors: PushMirrorInfo[]): void;
  setMirrorsLoading(loading: boolean): void;
  setMirrorApplying(applying: boolean): void;
}

/** 既有镜像在该目标平台上的记录 ref：主机一致即认领（remote_name 优先，否则 id）。 */
function matchMirrorRef(mirrors: PushMirrorInfo[], target: PlatformView): string | null {
  for (const m of mirrors) {
    const parsed = parseMirrorTarget(m.url);
    if (!parsed) continue;
    if (mirrorOwnedByPlatform(target, parsed[0])) {
      return m.remote_name && m.remote_name !== "" ? m.remote_name : String(m.id);
    }
  }
  return null;
}

export function openRepoEditDialog(
  repo: RepoSummary,
  repoUrl: string | null,
  mirrorSettingsUrl: string | null,
  cb: RepoEditCallbacks,
): RepoEditHandle {
  const modal = createModal({ title: null, width: 640 });
  let open = true;
  let tab: "info" | "mirror" = "info";
  let description = repo.description ?? "";
  let homepage = repo.website ?? "";
  let privated = repo.private;
  let saving = false;
  let error: string | null = null;
  let mirrors: PushMirrorInfo[] | null = null;
  let mirrorsLoading = false;
  let mirrorApplying = false;
  let targetPaths: Record<string, string> = {};
  let hint: string | null = null;
  const sourcePath = repo.path !== "" ? repo.path : repo.name;

  const close = () => {
    if (!open) return;
    open = false;
    modal.close();
  };

  const visitUrlFor = (currentTab: typeof tab): string | null =>
    currentTab === "mirror" ? (mirrorSettingsUrl ?? repoUrl) : repoUrl;

  const targetRows = () =>
    cb
      .getPlatforms()
      .filter((p) => p.id !== cb.sourcePlatformId)
      .map((platform) => {
        const existing = mirrors
          ? existingMirrorTargetPath(mirrors, platform, repo.owner, sourcePath)
          : null;
        const initial = existing ?? defaultMirrorTargetPath(platform, repo.owner, sourcePath);
        const raw = targetPaths[platform.id] ?? initial;
        const shownPath =
          platform.platform_type === "codeup"
            ? normalizeCodeupTargetPath(platform, raw, platform.username)
            : raw;
        const ref = mirrors ? matchMirrorRef(mirrors, platform) : null;
        return { platform, shownPath, ref };
      });

  const renderMirrorHtml = (): string => {
    const loaded = mirrors !== null && !mirrorsLoading;
    const mirrorListView = mirrorsLoading
      ? `<div class="mt-placeholder">加载中…</div>`
      : mirrors === null
        ? `<div class="mt-placeholder">尚未加载，点击「刷新」拉取推送镜像列表</div>`
        : mirrors.length === 0
          ? `<div class="mt-placeholder">暂无推送镜像</div>`
          : `<table class="mt-table mt-mirror-table">
              <thead><tr><th class="mt-col-url">地址</th><th class="mt-col-fixed">强制</th><th class="mt-col-fixed">失败</th></tr></thead>
              <tbody>${mirrors
                .map(
                  (m) => `<tr>
                    <td class="mt-col-url"><span class="mt-clip" title="${esc(m.url)}">${esc(m.url)}</span></td>
                    <td class="mt-col-fixed">${m.force ? "是" : "否"}</td>
                    <td class="mt-col-fixed${m.number_of_failures > 0 ? " mt-failures" : ""}">${m.number_of_failures}</td>
                  </tr>`,
                )
                .join("")}</tbody>
            </table>`;

    const rows = targetRows()
      .map(({ platform: p, shownPath, ref }) => {
        const isMatch = ref !== null;
        const actionDisabled = !loaded || mirrorApplying;
        const addDisabled =
          actionDisabled || (mirrors !== null && mirrors.length >= MIRROR_TOTAL_LIMIT && !isMatch);
        const actionCell = isMatch
          ? `<button type="button" class="mt-remove" data-mt-remove="${esc(p.id)}" data-ref="${esc(ref ?? "")}" ${
              actionDisabled ? "" : `style="color:${MIRROR_REMOVE_COLOR}"`
            } ${actionDisabled ? "disabled" : ""}>移除</button>`
          : `<button type="button" class="mt-add" data-mt-add="${esc(p.id)}" ${addDisabled ? "disabled" : ""}>添加</button>`;
        const visitBtn = p.web_url
          ? `<button type="button" data-mt-visit="${esc(p.id)}">访问</button>`
          : "";
        return `<tr>
          <td class="mt-col-platform"><span class="mt-clip" title="${esc(p.name)}">${esc(p.name)}</span></td>
          <td class="mt-col-type"><strong>${esc(PLATFORM_TYPE_DISPLAY[p.platform_type])}</strong></td>
          <td><input type="text" class="mt-path-input" data-mt-path="${esc(p.id)}" value="${esc(shownPath)}" title="${esc(shownPath)}" ${
            !loaded || mirrorApplying ? "disabled" : ""
          } /></td>
          <td class="mt-col-action">${actionCell}</td>
          <td class="mt-col-action">${visitBtn}</td>
          <td class="mt-col-action"><button type="button" data-mt-create="${esc(p.id)}" ${
            !loaded || mirrorApplying ? "disabled" : ""
          }>创建</button></td>
        </tr>`;
      })
      .join("");

    return `<div class="mirror-tab">
      <div class="mt-toolbar">
        <span class="mt-section-title">推送镜像</span>
        <button type="button" data-act="mt-refresh" ${mirrorApplying ? "disabled" : ""}>刷新</button>
      </div>
      <div class="mt-mirror-list">${mirrorListView}</div>
      <div class="mt-section-title mt-target-title">目标平台</div>
      <div class="mt-target-scroll">
        <table class="mt-table mt-target-table">
          <thead><tr>
            <th class="mt-col-platform">平台</th>
            <th class="mt-col-type">平台类型</th>
            <th>目标仓库</th>
            <th class="mt-col-action" aria-hidden="true"></th>
            <th class="mt-col-action" aria-hidden="true"></th>
            <th class="mt-col-action" aria-hidden="true"></th>
          </tr></thead>
          <tbody>${rows}</tbody>
        </table>
      </div>
      ${hint ? `<div class="mt-hint">⚠ ${esc(hint)}</div>` : ""}
    </div>`;
  };

  const renderInfoHtml = (): string => `<div class="red-info" role="tabpanel">
      <label class="red-field">
        <span class="red-name">描述</span>
        <textarea data-f="description" rows="3">${esc(description)}</textarea>
      </label>
      <label class="red-field">
        <span class="red-name">主页</span>
        <input type="text" data-f="homepage" placeholder="https://…" value="${esc(homepage)}" />
      </label>
      <div class="red-field red-inline">
        <span class="red-name">可见性</span>
        <button type="button" class="red-vis${privated ? "" : " active"}" data-vis="public">公开</button>
        <button type="button" class="red-vis${privated ? " active" : ""}" data-vis="private">私有</button>
      </div>
      ${error ? `<div class="red-error">⚠ ${esc(error)}</div>` : ""}
      <div class="red-actions">
        <button type="button" data-act="save" ${saving ? "disabled" : ""}>保存</button>
      </div>
    </div>`;

  const syncLock = () => {
    const dlg = modal.body.querySelector(".repo-edit-dialog");
    if (!dlg) return;
    const lock = dlg.querySelector(":scope > .red-lock");
    if (mirrorApplying && !lock) {
      const el = document.createElement("div");
      el.className = "red-lock";
      el.setAttribute("role", "presentation");
      dlg.appendChild(el);
    } else if (!mirrorApplying && lock) {
      lock.remove();
    }
  };

  const render = () => {
    if (!open) return;
    const visitUrl = visitUrlFor(tab);
    modal.body.innerHTML = `
      <div class="repo-edit-dialog" data-repo="${esc(repo.full_name)}">
        <div class="red-title-row">
          <span class="red-title">编辑仓库：${esc(repo.name)}</span>
          <button type="button" class="red-close" aria-label="关闭" title="关闭" data-act="close">✕</button>
        </div>
        <div class="red-tab-row">
          <div class="red-tabs">
            <button type="button" role="tab" aria-selected="${tab === "info"}" class="red-tab${
              tab === "info" ? " active" : ""
            }" data-tab="info">仓库信息</button>
            ${
              cb.supportsMirror
                ? `<button type="button" role="tab" aria-selected="${tab === "mirror"}" class="red-tab${
                    tab === "mirror" ? " active" : ""
                  }" data-tab="mirror">仓库镜像</button>`
                : ""
            }
          </div>
          <div class="red-tab-visit">${
            visitUrl ? `<button type="button" data-act="visit">访问</button>` : ""
          }</div>
        </div>
        ${tab === "info" ? renderInfoHtml() : `<div class="red-mirror" role="tabpanel">${renderMirrorHtml()}</div>`}
      </div>`;
    syncLock();
  };

  const save = async () => {
    if (saving) return;
    saving = true;
    error = null;
    render();
    try {
      await cb.onSave(repo.owner, repo.name, {
        description,
        // 主页字段原样回传防清空：空串表示清空（用户意图明确）。
        website: homepage.trim() === "" ? null : homepage,
        private: privated,
      });
      close();
    } catch (e) {
      error = errText(e);
    } finally {
      saving = false;
      if (open) render();
    }
  };

  const findPlatform = (id: string) => cb.getPlatforms().find((p) => p.id === id) ?? null;
  const shownPathOf = (id: string) => targetRows().find((r) => r.platform.id === id)?.shownPath ?? "";

  modal.body.addEventListener("click", (e) => {
    const el = (e.target as HTMLElement).closest<HTMLElement>(
      "[data-act],[data-tab],[data-vis],[data-mt-add],[data-mt-remove],[data-mt-create],[data-mt-visit]",
    );
    if (!el) return;
    const act = el.dataset.act;
    if (act === "close") return close();
    if (act === "visit") {
      const url = visitUrlFor(tab);
      if (url) cb.onVisit(url);
      return;
    }
    if (act === "save") {
      void save();
      return;
    }
    if (act === "mt-refresh") {
      cb.onMirrorRefresh();
      return;
    }
    const tabName = el.dataset.tab;
    if (tabName === "info" || tabName === "mirror") {
      tab = tabName;
      render();
      return;
    }
    const vis = el.dataset.vis;
    if (vis === "public" || vis === "private") {
      privated = vis === "private";
      render();
      return;
    }
    const addId = el.dataset.mtAdd;
    if (addId) {
      const target = findPlatform(addId);
      if (!target) return;
      if (target.username.trim() === "") {
        hint = `目标平台「${target.name}」未填写用户名，镜像推送将无法鉴权，请在「编辑平台」补填`;
        render();
        return;
      }
      hint = null;
      cb.onMirrorAdd(target, shownPathOf(addId));
      return;
    }
    const removeId = el.dataset.mtRemove;
    if (removeId) {
      const target = findPlatform(removeId);
      if (target && el.dataset.ref) cb.onMirrorRemove(target, el.dataset.ref);
      return;
    }
    const createId = el.dataset.mtCreate;
    if (createId) {
      const target = findPlatform(createId);
      if (target) cb.onMirrorCreate(target, shownPathOf(createId));
      return;
    }
    const visitId = el.dataset.mtVisit;
    if (visitId) {
      const target = findPlatform(visitId);
      if (target && target.web_url) {
        cb.onVisit(`${target.web_url.replace(/\/+$/, "")}/${shownPathOf(visitId)}`);
      }
    }
  });

  modal.body.addEventListener("input", (e) => {
    const el = e.target as HTMLInputElement | HTMLTextAreaElement;
    if (el.dataset.f === "description") description = el.value;
    else if (el.dataset.f === "homepage") homepage = el.value;
    else if (el.dataset.mtPath) {
      targetPaths[el.dataset.mtPath] = el.value;
      el.title = el.value;
    }
  });

  modal.body.addEventListener("focusout", (e) => {
    const el = e.target as HTMLElement;
    if (!(el instanceof HTMLInputElement) || !el.dataset.mtPath) return;
    const target = findPlatform(el.dataset.mtPath);
    if (!target || target.platform_type !== "codeup") return;
    const normalized = normalizeCodeupTargetPath(target, el.value, target.username);
    targetPaths[target.id] = normalized;
    el.value = normalized;
    el.title = normalized;
  });

  render();

  return {
    close,
    isOpen: () => open,
    setMirrors: (list) => {
      mirrors = list;
      mirrorsLoading = false;
      if (open && tab === "mirror") render();
    },
    setMirrorsLoading: (loading) => {
      mirrorsLoading = loading;
      if (open && tab === "mirror") render();
    },
    setMirrorApplying: (applying) => {
      mirrorApplying = applying;
      if (!open) return;
      if (tab === "mirror") render();
      else syncLock();
    },
  };
}
