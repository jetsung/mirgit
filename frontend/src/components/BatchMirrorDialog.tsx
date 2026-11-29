import { useMemo, useState } from "react";
import Modal from "./Modal";
import type { PlatformView, RepoSummary } from "../types";
import { PLATFORM_TYPE_DISPLAY } from "../types";
import {
  applyOrgMap,
  defaultMirrorTargetPath,
  mirrorOwnedByPlatform,
  parseMirrorTarget,
} from "../utils/mirror-path";
import "./batch-mirror-dialog.css";

/**
 * 批量设置镜像弹窗（主窗口仓库表勾选 → 「批量设置镜像」按钮打开）：
 * - 勾选仓库清单（只读）+ 目标平台勾选列表（源平台除外）；
 * - 组织名映射：每个平台条目的「源组织 → 目标组织」规则参与路径推导（编辑平台维护）；
 * - 模式（互斥）：仅更新密钥 / 添加-追加 / 添加-清空原有（破坏性，需二次确认）；
 * - 「同时创建目标仓库」（仅添加模式）+ 仓库可见性（默认公开）；
 * - 「勾选仓库 × 勾选平台」目标路径预览（含映射效果）供执行前核对。
 * 纯配置与预览：执行由父层批次驱动器逐仓库逐平台串行完成（见 design.md 决策 4）。
 */

/** 批量操作模式：仅更新密钥 / 追加 / 清空原有后添加。 */
export type BatchMode = "update-secrets" | "append" | "replace";

/** 批量启动参数（父层批次驱动器的输入）。 */
export interface BatchRunParams {
  mode: BatchMode;
  createRepo: boolean;
  visibility: "public" | "private";
  /** 勾选仓库 × 勾选平台的执行项（含推导路径与既有镜像 ref）。 */
  items: {
    repo: RepoSummary;
    platform: PlatformView;
    path: string;
    ref: string | null;
  }[];
}

const MODE_LABEL: Record<BatchMode, string> = {
  "update-secrets": "仅更新密钥",
  append: "添加镜像（追加）",
  replace: "添加镜像（清空原有）",
};

export interface BatchMirrorDialogProps {
  open: boolean;
  /** 进入批量操作集的仓库（勾选集，保持行序）。 */
  repos: RepoSummary[];
  /** 全量平台（弹窗内排除源平台后供勾选）。 */
  platforms: PlatformView[];
  sourcePlatformId: string;
  /** 批次执行中（父层驱动器进行时锁定弹窗操作）。 */
  batchRunning: boolean;
  /** 逐项执行状态（键 = batchItemKey；父层驱动器回写）。 */
  batchStatus: Record<string, BatchItemStatus>;
  /** 批次结束汇总文案（如「成功 2、失败 1、跳过 0」）。 */
  batchSummary: string | null;
  onClose: () => void;
  onRun: (params: BatchRunParams) => void;
}

/** 批量项执行状态。 */
export type BatchItemStatus = "running" | "ok" | "failed" | "skipped";

/** 批量项状态的展示文案。 */
export const BATCH_ITEM_LABEL: Record<BatchItemStatus, string> = {
  running: "执行中…",
  ok: "成功",
  failed: "失败",
  skipped: "跳过",
};

/** 批量项状态的键（驱动器与弹窗共用）。 */
export function batchItemKey(fullName: string, platformId: string): string {
  return `${fullName}::${platformId}`;
}

/** 既有镜像在该目标平台上的记录 ref（批量「更新/移除」用）。
 *  主机一致即认领（与 MirrorTab 的 matchRef 同一规则）：已存在的镜像无论目标路径
 *  如何改过都必须在本行显示并可移除。 */
function matchRef(
  mirrors: { url: string; id: number; remote_name: string | null },
  target: PlatformView,
  sourceOwner: string,
  sourcePath: string,
): string | null {
  void sourceOwner;
  void sourcePath;
  const parsed = parseMirrorTarget(mirrors.url);
  if (!parsed) return null;
  const [host] = parsed;
  if (!mirrorOwnedByPlatform(target, host)) return null;
  return mirrors.remote_name && mirrors.remote_name !== ""
    ? mirrors.remote_name
    : String(mirrors.id);
}

export default function BatchMirrorDialog({
  open,
  repos,
  platforms,
  sourcePlatformId,
  batchRunning,
  batchStatus,
  batchSummary,
  onClose,
  onRun,
}: BatchMirrorDialogProps) {
  const [selectedPlatformIds, setSelectedPlatformIds] = useState<Record<string, boolean>>({});
  const [mode, setMode] = useState<BatchMode>("append");
  const [createRepo, setCreateRepo] = useState(false);
  const [visibility, setVisibility] = useState<"public" | "private">("public");
  const [confirmClear, setConfirmClear] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const targets = platforms.filter((p) => p.id !== sourcePlatformId);
  const selectedPlatforms = targets.filter((p) => selectedPlatformIds[p.id] === true);
  const isAddMode = mode === "append" || mode === "replace";

  // 「勾选仓库 × 勾选平台」执行项：目标路径经组织映射推导；ref 由该仓库既有镜像匹配。
  const items = useMemo(
    () =>
      repos.flatMap((repo) =>
        selectedPlatforms.map((platform) => {
          const path = defaultMirrorTargetPath(platform, repo.owner, repo.path || repo.name);
          const snapshot = repo.push_mirrors ?? [];
          let ref: string | null = null;
          for (const m of snapshot) {
            const found = matchRef(m, platform, repo.owner, repo.path || repo.name);
            if (found) {
              ref = found;
              break;
            }
          }
          return { repo, platform, path, ref };
        }),
      ),
    [repos, selectedPlatforms],
  );

  const start = () => {
    if (selectedPlatforms.length === 0) {
      setError("请先勾选至少一个目标平台");
      return;
    }
    if (repos.length === 0) {
      setError("勾选仓库集为空");
      return;
    }
    // 目标平台用户名缺失的前置拦截（镜像推送凭据依赖用户名）。
    const noUsername = selectedPlatforms.filter((p) => p.username.trim() === "");
    if (noUsername.length > 0) {
      setError(
        `目标平台「${noUsername.map((p) => p.name).join("、")}」未填写用户名，镜像推送将无法鉴权，请在「编辑平台」补填`,
      );
      return;
    }
    setError(null);
    if (mode === "replace") {
      // 破坏性操作：二次确认（列明各仓库将被移除的既有镜像）。
      setConfirmClear(true);
      return;
    }
    // 执行期间弹窗保持打开显示逐项进度（批次结束由父层汇总提示）。
    onRun({ mode, createRepo, visibility, items });
  };

  const runClear = () => {
    setConfirmClear(false);
    onRun({ mode, createRepo, visibility, items });
  };

  return (
    <>
      <Modal open={open} title="批量设置镜像" width={560}>
        <div className="batch-mirror">
          <div className="bm-section">
            <div className="bm-title">勾选仓库（{repos.length}）</div>
            <ul className="bm-repo-list">
              {repos.map((r) => (
                <li key={r.full_name}>
                  <span className="bm-repo-name" title={r.full_name}>
                    {r.full_name}
                  </span>
                  <span className="bm-repo-owner">{r.owner}</span>
                </li>
              ))}
            </ul>
          </div>

          <div className="bm-section">
            <div className="bm-title">目标平台</div>
            <div className="bm-platform-list">
              {targets.map((p) => (
                <label key={p.id} className="bm-platform-row">
                  <input
                    type="checkbox"
                    aria-label={`勾选 ${p.name}`}
                    checked={selectedPlatformIds[p.id] === true}
                    onChange={(e) =>
                      setSelectedPlatformIds((prev) => ({
                        ...prev,
                        [p.id]: e.target.checked,
                      }))
                    }
                  />
                  <span className="bm-platform-name">{p.name}</span>
                  <span className="bm-platform-type">
                    {PLATFORM_TYPE_DISPLAY[p.platform_type]}
                  </span>
                </label>
              ))}
              {targets.length === 0 && <span className="bm-empty">没有可用的目标平台</span>}
            </div>
          </div>

          <div className="bm-section">
            <div className="bm-title">模式</div>
            {(["update-secrets", "append", "replace"] as BatchMode[]).map((m) => (
              <label key={m} className="bm-mode-row">
                <input
                  type="radio"
                  name="batch-mode"
                  aria-label={MODE_LABEL[m]}
                  checked={mode === m}
                  onChange={() => setMode(m)}
                />
                <span>{MODE_LABEL[m]}</span>
                <span className="bm-mode-desc">
                  {m === "update-secrets" &&
                    "仅处理已有镜像的平台：按本次凭据先删后加重建；无镜像的行跳过"}
                  {m === "append" &&
                    "已有镜像的平台按本次凭据更新，缺失的平台新增（保留其他平台的既有镜像）"}
                  {m === "replace" &&
                    "先移除该仓库的全部既有推送镜像，再按勾选平台重新添加（破坏性，需确认）"}
                </span>
              </label>
            ))}
            {isAddMode && (
              <label className="bm-mode-row">
                <input
                  type="checkbox"
                  aria-label="同时创建目标仓库"
                  checked={createRepo}
                  onChange={(e) => setCreateRepo(e.target.checked)}
                />
                <span>同时创建目标仓库</span>
                <span className="bm-mode-desc">目标仓库不存在时先创建（携带源仓库描述）</span>
              </label>
            )}
            {isAddMode && createRepo && (
              <div className="bm-visibility">
                <span className="bm-title">仓库可见性</span>
                <label>
                  <input
                    type="radio"
                    name="batch-visibility"
                    checked={visibility === "public"}
                    onChange={() => setVisibility("public")}
                  />
                  公开
                </label>
                <label>
                  <input
                    type="radio"
                    name="batch-visibility"
                    checked={visibility === "private"}
                    onChange={() => setVisibility("private")}
                  />
                  私有
                </label>
              </div>
            )}
          </div>

          <div className="bm-section">
            <div className="bm-title">
              目标路径预览（{items.length} 项；组织映射已生效）
            </div>
            <div className="bm-preview">
              <table className="bm-preview-table">
                <thead>
                  <tr>
                    <th>仓库</th>
                    <th>平台</th>
                    <th>目标路径</th>
                    <th>既有镜像</th>
                    <th>状态</th>
                  </tr>
                </thead>
                <tbody>
                  {items.map(({ repo, platform, path, ref }) => {
                    const key = batchItemKey(repo.full_name, platform.id);
                    const st = batchStatus[key];
                    return (
                      <tr key={key}>
                        <td className="bm-clip" title={repo.full_name}>
                          {repo.full_name}
                        </td>
                        <td className="bm-clip" title={platform.name}>
                          <strong>{PLATFORM_TYPE_DISPLAY[platform.platform_type]}</strong>
                        </td>
                        <td className="bm-clip" title={path}>
                          {path}
                        </td>
                        <td>{ref ? "有" : "无"}</td>
                        <td>
                          {st ? BATCH_ITEM_LABEL[st] : "—"}
                        </td>
                      </tr>
                    );
                  })}
                  {items.length === 0 && (
                    <tr>
                      <td colSpan={5} className="bm-empty">
                        请勾选目标平台
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </div>

          {batchSummary && <div className="bm-summary">{batchSummary}</div>}
          {error && <div className="bm-error">⚠ {error}</div>}

          <div className="confirm-actions">
            <button type="button" onClick={start} disabled={items.length === 0 || batchRunning}>
              {batchRunning ? "批量执行中…" : "执行"}
            </button>
            <button type="button" onClick={onClose} disabled={batchRunning}>
              取消
            </button>
          </div>
        </div>
      </Modal>

      {/* 清空原有：破坏性二次确认（列明将被移除的全部既有镜像）。 */}
      <Modal open={open && confirmClear} title="确认清空原有镜像" width={480}>
        <div className="batch-mirror">
          <p className="bm-confirm-text">
            将先移除下列各仓库的**全部既有推送镜像**，再按勾选平台重新添加。此操作不可撤销。
          </p>
          <ul className="bm-clear-list">
            {repos.map((r) => {
              const mirrors = r.push_mirrors ?? [];
              return (
                <li key={r.full_name}>
                  <span className="bm-repo-name">{r.full_name}</span>
                  <ul>
                    {mirrors.map((m) => {
                      const parsed = parseMirrorTarget(m.url);
                      const shown = parsed ? `${parsed[0]}/${parsed[1]}` : m.url;
                      return <li key={String(m.id)}>{shown}</li>;
                    })}
                    {mirrors.length === 0 && <li className="bm-empty">（无既有镜像）</li>}
                  </ul>
                </li>
              );
            })}
          </ul>
          <div className="confirm-actions">
            <button
              type="button"
              className="bm-danger"
              style={{ color: "rgb(200, 60, 20)" }}
              onClick={runClear}
            >
              确认清空并重新添加
            </button>
            <button type="button" onClick={() => setConfirmClear(false)}>
              取消
            </button>
          </div>
        </div>
      </Modal>
    </>
  );
}

// 组织映射推导已在 defaultMirrorTargetPath 内生效（applyOrgMap）；此处导出供测试对齐。
export { applyOrgMap };
