import { useEffect, useState } from "react";
import Modal from "./Modal";
import MirrorTab from "./MirrorTab";
import type {
  PlatformView,
  PushMirrorInfo,
  RepoMetadataUpdate,
  RepoSummary,
} from "../types";
import "./repo-edit-dialog.css";

/**
 * 仓库编辑弹窗（标签页式，宽度固定）：
 * - 「仓库信息」标签：描述 / 主页 / 可见性编辑，经「保存」直接推送元数据到上游
 *   （成功后由后端拉取最新详情同步列表行并落盘缓存）；
 * - 「仓库镜像」标签仅在源平台支持推送镜像时渲染（见 5.4）；
 * - 「访问」按钮常驻标签页行最右侧，目标随激活页签变化（见 5.4）；
 * - 编辑期间详情响应不覆盖草稿：草稿仅在弹窗打开（仓库切换）时初始化。
 */
export type RepoEditTab = "info" | "mirror";

export interface RepoEditDialogProps {
  open: boolean;
  repo: RepoSummary | null;
  /** 源平台是否支持推送镜像（决定镜像标签是否渲染）。 */
  supportsMirror: boolean;
  /** 源平台网页仓库地址（「访问」目标推导）。 */
  repoUrl: string | null;
  /** 镜像设置页地址（镜像页签的「访问」目标；null = 回退仓库页面）。 */
  mirrorSettingsUrl: string | null;
  onSave: (owner: string, name: string, update: RepoMetadataUpdate) => Promise<void>;
  onVisit: (url: string) => void;
  onClose: () => void;
  // ----- 镜像页签（仅源平台支持推送镜像时使用） -----
  /** 源平台 id（MirrorTab 排除目标平台自身）。 */
  sourcePlatformId: string | null;
  /** 全量平台列表（目标平台表格数据源；MirrorTab 内部排除源平台）。 */
  platforms: PlatformView[];
  /** 推送镜像列表（null = 未加载）。 */
  mirrors: PushMirrorInfo[] | null;
  mirrorsLoading: boolean;
  /** 镜像单条操作执行中。 */
  mirrorApplying: boolean;
  onMirrorRefresh: () => void;
  onMirrorAdd: (target: PlatformView, path: string) => void;
  onMirrorRemove: (target: PlatformView, mirrorRef: string) => void;
  onMirrorCreate: (target: PlatformView, path: string) => void;
}

export default function RepoEditDialog({
  open,
  repo,
  supportsMirror,
  repoUrl,
  mirrorSettingsUrl,
  onSave,
  onVisit,
  onClose,
  sourcePlatformId,
  platforms,
  mirrors,
  mirrorsLoading,
  mirrorApplying,
  onMirrorRefresh,
  onMirrorAdd,
  onMirrorRemove,
  onMirrorCreate,
}: RepoEditDialogProps) {
  const [tab, setTab] = useState<RepoEditTab>("info");
  const [description, setDescription] = useState("");
  const [homepage, setHomepage] = useState("");
  const [privated, setPrivated] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // 草稿仅在弹窗打开 / 仓库切换时初始化；编辑期间的详情响应不覆盖正在编辑的草稿。
  useEffect(() => {
    if (open && repo) {
      setTab("info");
      setDescription(repo.description ?? "");
      setHomepage(repo.website ?? "");
      setPrivated(repo.private);
      setError(null);
      setSaving(false);
    }
  }, [open, repo?.full_name]); // eslint-disable-line react-hooks/exhaustive-deps

  if (!open || !repo) return null;

  // 「访问」目标随激活页签：信息页签开仓库页面；镜像页签开镜像设置页
  // （AtomGit /setting/mirror、Gitea/Forgejo /settings、GitLab repository 设置锚点）。
  const visitUrl = tab === "mirror" ? (mirrorSettingsUrl ?? repoUrl) : repoUrl;

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      await onSave(repo.owner, repo.name, {
        description: description,
        // 主页字段原样回传防清空：空串表示清空（用户意图明确）。
        website: homepage.trim() === "" ? null : homepage,
        private: privated,
      });
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal open={open} title={null} width={640}>
      <div className="repo-edit-dialog" data-repo={repo.full_name}>
        <div className="red-title-row">
          <span className="red-title">编辑仓库：{repo.name}</span>
          <button type="button" className="red-close" aria-label="关闭" title="关闭" onClick={onClose}>
            ✕
          </button>
        </div>

        <div className="red-tab-row">
          <div className="red-tabs">
            <button
              type="button"
              role="tab"
              aria-selected={tab === "info"}
              className={"red-tab" + (tab === "info" ? " active" : "")}
              onClick={() => setTab("info")}
            >
              仓库信息
            </button>
            {supportsMirror && (
              <button
                type="button"
                role="tab"
                aria-selected={tab === "mirror"}
                className={"red-tab" + (tab === "mirror" ? " active" : "")}
                onClick={() => setTab("mirror")}
              >
                仓库镜像
              </button>
            )}
          </div>
          <div className="red-tab-visit">
            {visitUrl && (
              <button type="button" onClick={() => onVisit(visitUrl)}>
                访问
              </button>
            )}
          </div>
        </div>

        {tab === "info" && (
          <div className="red-info" role="tabpanel">
            <label className="red-field">
              <span className="red-name">描述</span>
              <textarea
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                rows={3}
              />
            </label>
            <label className="red-field">
              <span className="red-name">主页</span>
              <input
                type="text"
                value={homepage}
                onChange={(e) => setHomepage(e.target.value)}
                placeholder="https://…"
              />
            </label>
            <div className="red-field red-inline">
              <span className="red-name">可见性</span>
              <button
                type="button"
                className={"red-vis" + (!privated ? " active" : "")}
                onClick={() => setPrivated(false)}
              >
                公开
              </button>
              <button
                type="button"
                className={"red-vis" + (privated ? " active" : "")}
                onClick={() => setPrivated(true)}
              >
                私有
              </button>
            </div>

            {error && <div className="red-error">⚠ {error}</div>}

            <div className="red-actions">
              <button type="button" disabled={saving} onClick={save}>
                保存
              </button>
            </div>
          </div>
        )}

        {tab === "mirror" && (
          <div className="red-mirror" role="tabpanel">
            <MirrorTab
              mirrors={mirrors}
              loading={mirrorsLoading}
              applying={mirrorApplying}
              platforms={platforms}
              sourcePlatformId={sourcePlatformId ?? ""}
              sourceOwner={repo.owner}
              sourcePath={repo.path !== "" ? repo.path : repo.name}
              onRefresh={onMirrorRefresh}
              onAdd={onMirrorAdd}
              onRemove={onMirrorRemove}
              onCreate={onMirrorCreate}
              onVisit={onVisit}
            />
          </div>
        )}

        {/* 单次镜像操作执行期间锁定整个弹窗（含标题「✕」与刷新），
            轻微压暗吸收交互即可——不放进度转圈（转圈不提供额外信息）。 */}
        {mirrorApplying && <div className="red-lock" role="presentation" />}
      </div>
    </Modal>
  );
}
