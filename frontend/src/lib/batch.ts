/**
 * 批量设置镜像弹窗（主窗口仓库表勾选 → 「批量设置镜像」按钮打开）：
 * 勾选仓库清单 + 目标平台勾选 + 模式 + 同时创建目标仓库 + 可见性 + 路径预览；
 * 「清空原有」破坏性操作需二次确认。执行由父层批次驱动器串行完成。
 */
import {
  PLATFORM_TYPE_DISPLAY,
  type PlatformView,
  type RepoSummary,
} from "../types";
import {
  defaultMirrorTargetPath,
  mirrorOwnedByPlatform,
  parseMirrorTarget,
} from "../utils/mirror-path";
import { createModal, esc, type ModalShell } from "./ui";

export type BatchMode = "update-secrets" | "append" | "replace";
export type BatchItemStatus = "running" | "ok" | "failed" | "skipped";

export interface BatchItem {
  repo: RepoSummary;
  platform: PlatformView;
  path: string;
  ref: string | null;
}

export interface BatchRunParams {
  mode: BatchMode;
  createRepo: boolean;
  visibility: "public" | "private";
  items: BatchItem[];
}

export interface BatchHandle {
  close(): void;
  update(patch: {
    running?: boolean;
    status?: Record<string, BatchItemStatus>;
    summary?: string | null;
  }): void;
  isOpen(): boolean;
}

export const BATCH_ITEM_LABEL: Record<BatchItemStatus, string> = {
  running: "执行中…",
  ok: "成功",
  failed: "失败",
  skipped: "跳过",
};

const MODE_LABEL: Record<BatchMode, string> = {
  "update-secrets": "仅更新密钥",
  append: "添加镜像（追加）",
  replace: "添加镜像（清空原有）",
};

export function batchItemKey(fullName: string, platformId: string): string {
  return `${fullName}::${platformId}`;
}

/** 单条既有镜像的 ref：主机一致即认领（remote_name 优先，否则 id）。 */
function matchMirrorRef(m: { url: string; id: number; remote_name: string | null }, target: PlatformView): string | null {
  const parsed = parseMirrorTarget(m.url);
  if (!parsed) return null;
  if (!mirrorOwnedByPlatform(target, parsed[0])) return null;
  return m.remote_name && m.remote_name !== "" ? m.remote_name : String(m.id);
}

export function openBatchMirrorDialog(opts: {
  repos: RepoSummary[];
  platforms: PlatformView[];
  sourcePlatformId: string;
  onRun: (params: BatchRunParams) => void;
  onClose?: () => void;
}): BatchHandle {
  let closed = false;
  let selectedPlatformIds: Record<string, boolean> = {};
  let mode: BatchMode = "append";
  let createRepo = false;
  let visibility: "public" | "private" = "public";
  let confirmClear = false;
  let error: string | null = null;
  let running = false;
  let status: Record<string, BatchItemStatus> = {};
  let summary: string | null = null;

  const main = createModal({ title: "批量设置镜像", width: 560 });
  let confirmModal: ModalShell | null = null;

  const targets = opts.platforms.filter((p) => p.id !== opts.sourcePlatformId);
  const selectedPlatforms = () => targets.filter((p) => selectedPlatformIds[p.id] === true);
  const isAddMode = () => mode !== "update-secrets";

  const buildItems = (): BatchItem[] =>
    opts.repos.flatMap((repo) =>
      selectedPlatforms().map((platform) => {
        const path = defaultMirrorTargetPath(platform, repo.owner, repo.path || repo.name);
        const snapshot = repo.push_mirrors ?? [];
        let ref: string | null = null;
        for (const m of snapshot) {
          const found = matchMirrorRef(m, platform);
          if (found) {
            ref = found;
            break;
          }
        }
        return { repo, platform, path, ref };
      }),
    );

  const renderMain = () => {
    if (closed) return;
    const items = buildItems();
    const add = isAddMode();
    const modeRows = (["update-secrets", "append", "replace"] as BatchMode[])
      .map(
        (m) => `<label class="bm-mode-row">
          <input type="radio" name="batch-mode" value="${m}" aria-label="${esc(MODE_LABEL[m])}" ${mode === m ? "checked" : ""} />
          <span>${esc(MODE_LABEL[m])}</span>
          <span class="bm-mode-desc">${
            m === "update-secrets"
              ? "仅处理已有镜像的平台：按本次凭据先删后加重建；无镜像的行跳过"
              : m === "append"
                ? "已有镜像的平台按本次凭据更新，缺失的平台新增（保留其他平台的既有镜像）"
                : "先移除该仓库的全部既有推送镜像，再按勾选平台重新添加（破坏性，需确认）"
          }</span>
        </label>`,
      )
      .join("");

    const platformRows = targets
      .map(
        (p) => `<label class="bm-platform-row">
          <input type="checkbox" data-bm-platform="${esc(p.id)}" aria-label="勾选 ${esc(p.name)}" ${
            selectedPlatformIds[p.id] === true ? "checked" : ""
          } />
          <span class="bm-platform-name">${esc(p.name)}</span>
          <span class="bm-platform-type">${esc(PLATFORM_TYPE_DISPLAY[p.platform_type])}</span>
        </label>`,
      )
      .join("");

    const previewRows = items
      .map(({ repo, platform, path, ref }) => {
        const key = batchItemKey(repo.full_name, platform.id);
        const st = status[key];
        return `<tr>
          <td class="bm-clip" title="${esc(repo.full_name)}">${esc(repo.full_name)}</td>
          <td class="bm-clip" title="${esc(platform.name)}"><strong>${esc(PLATFORM_TYPE_DISPLAY[platform.platform_type])}</strong></td>
          <td class="bm-clip" title="${esc(path)}">${esc(path)}</td>
          <td>${ref ? "有" : "无"}</td>
          <td>${st ? BATCH_ITEM_LABEL[st] : "—"}</td>
        </tr>`;
      })
      .join("");

    main.body.innerHTML = `
      <div class="batch-mirror">
        <div class="bm-section">
          <div class="bm-title">勾选仓库（${opts.repos.length}）</div>
          <ul class="bm-repo-list">${opts.repos
            .map(
              (r) => `<li>
                <span class="bm-repo-name" title="${esc(r.full_name)}">${esc(r.full_name)}</span>
                <span class="bm-repo-owner">${esc(r.owner)}</span>
              </li>`,
            )
            .join("")}</ul>
        </div>

        <div class="bm-section">
          <div class="bm-title">目标平台</div>
          <div class="bm-platform-list">
            ${platformRows}
            ${targets.length === 0 ? `<span class="bm-empty">没有可用的目标平台</span>` : ""}
          </div>
        </div>

        <div class="bm-section">
          <div class="bm-title">模式</div>
          ${modeRows}
          ${
            add
              ? `<label class="bm-mode-row">
                  <input type="checkbox" data-bm-createrepo aria-label="同时创建目标仓库" ${createRepo ? "checked" : ""} />
                  <span>同时创建目标仓库</span>
                  <span class="bm-mode-desc">目标仓库不存在时先创建（携带源仓库描述）</span>
                </label>`
              : ""
          }
          ${
            add && createRepo
              ? `<div class="bm-visibility">
                  <span class="bm-title">仓库可见性</span>
                  <label><input type="radio" name="batch-visibility" value="public" ${
                    visibility === "public" ? "checked" : ""
                  } /> 公开</label>
                  <label><input type="radio" name="batch-visibility" value="private" ${
                    visibility === "private" ? "checked" : ""
                  } /> 私有</label>
                </div>`
              : ""
          }
        </div>

        <div class="bm-section">
          <div class="bm-title">目标路径预览（${items.length} 项；组织映射已生效）</div>
          <div class="bm-preview">
            <table class="bm-preview-table">
              <thead><tr><th>仓库</th><th>平台</th><th>目标路径</th><th>既有镜像</th><th>状态</th></tr></thead>
              <tbody>
                ${previewRows}
                ${items.length === 0 ? `<tr><td colspan="5" class="bm-empty">请勾选目标平台</td></tr>` : ""}
              </tbody>
            </table>
          </div>
        </div>

        ${summary ? `<div class="bm-summary">${esc(summary)}</div>` : ""}
        ${error ? `<div class="bm-error">⚠ ${esc(error)}</div>` : ""}

        <div class="confirm-actions">
          <button type="button" data-act="bm-run" ${items.length === 0 || running ? "disabled" : ""}>${
            running ? "批量执行中…" : "执行"
          }</button>
          <button type="button" data-act="bm-cancel" ${running ? "disabled" : ""}>取消</button>
        </div>
      </div>`;
  };

  const close = () => {
    if (closed) return;
    closed = true;
    confirmModal?.close();
    confirmModal = null;
    main.close();
    opts.onClose?.();
  };

  const renderConfirm = () => {
    if (closed) return;
    if (!confirmClear) {
      confirmModal?.close();
      confirmModal = null;
      return;
    }
    if (!confirmModal) {
      confirmModal = createModal({ title: "确认清空原有镜像", width: 480 });
      confirmModal.body.addEventListener("click", (e) => {
        const el = (e.target as HTMLElement).closest<HTMLElement>("[data-act]");
        if (!el) return;
        if (el.dataset.act === "clear-yes") runClear();
        else if (el.dataset.act === "clear-no") {
          confirmClear = false;
          confirmModal?.close();
          confirmModal = null;
        }
      });
    }
    const listHtml = opts.repos
      .map((r) => {
        const list = r.push_mirrors ?? [];
        const items = list
          .map((m) => {
            const parsed = parseMirrorTarget(m.url);
            const shown = parsed ? `${parsed[0]}/${parsed[1]}` : m.url;
            return `<li>${esc(shown)}</li>`;
          })
          .join("");
        return `<li>
          <span class="bm-repo-name">${esc(r.full_name)}</span>
          <ul>${items}${list.length === 0 ? `<li class="bm-empty">（无既有镜像）</li>` : ""}</ul>
        </li>`;
      })
      .join("");
    confirmModal.body.innerHTML = `
      <div class="batch-mirror">
        <p class="bm-confirm-text">将先移除下列各仓库的**全部既有推送镜像**，再按勾选平台重新添加。此操作不可撤销。</p>
        <ul class="bm-clear-list">${listHtml}</ul>
        <div class="confirm-actions">
          <button type="button" class="bm-danger" style="color:rgb(200, 60, 20)" data-act="clear-yes">确认清空并重新添加</button>
          <button type="button" data-act="clear-no">取消</button>
        </div>
      </div>`;
  };

  const start = () => {
    if (selectedPlatforms().length === 0) {
      error = "请先勾选至少一个目标平台";
      renderMain();
      return;
    }
    if (opts.repos.length === 0) {
      error = "勾选仓库集为空";
      renderMain();
      return;
    }
    const noUsername = selectedPlatforms().filter((p) => p.username.trim() === "");
    if (noUsername.length > 0) {
      error = `目标平台「${noUsername.map((p) => p.name).join("、")}」未填写用户名，镜像推送将无法鉴权，请在「编辑平台」补填`;
      renderMain();
      return;
    }
    error = null;
    if (mode === "replace") {
      confirmClear = true;
      renderMain();
      renderConfirm();
      return;
    }
    opts.onRun({ mode, createRepo, visibility, items: buildItems() });
    renderMain();
  };

  const runClear = () => {
    confirmClear = false;
    confirmModal?.close();
    confirmModal = null;
    opts.onRun({ mode, createRepo, visibility, items: buildItems() });
  };

  main.body.addEventListener("click", (e) => {
    const el = (e.target as HTMLElement).closest<HTMLElement>("[data-act]");
    if (!el) return;
    if (el.dataset.act === "bm-run") start();
    else if (el.dataset.act === "bm-cancel" && !running) close();
  });

  main.body.addEventListener("change", (e) => {
    const t = e.target as HTMLInputElement;
    if (t.dataset.bmPlatform) {
      selectedPlatformIds[t.dataset.bmPlatform] = t.checked;
    } else if ("bmCreaterepo" in t.dataset) {
      createRepo = t.checked;
    } else if (t.name === "batch-mode") {
      mode = t.value as BatchMode;
    } else if (t.name === "batch-visibility") {
      visibility = t.value === "private" ? "private" : "public";
    } else {
      return;
    }
    renderMain();
  });

  renderMain();

  return {
    close,
    isOpen: () => !closed,
    update: (patch) => {
      if (patch.running !== undefined) running = patch.running;
      if (patch.status !== undefined) status = patch.status;
      if (patch.summary !== undefined) summary = patch.summary;
      renderMain();
    },
  };
}
