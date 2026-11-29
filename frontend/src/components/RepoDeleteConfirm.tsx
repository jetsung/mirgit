import Modal from "./Modal";
import { PLATFORM_TYPE_DISPLAY } from "../types";

/**
 * 仓库删除确认窗（远端删除、不可逆）：右键「删除」只打开本确认窗，确认才经远端 API 删除。
 * - 正文：确定删除 {平台名} 上的仓库 {full_name} 吗？+ weak 不可恢复说明；
 * - GitLab 追加回收站提示；CNB 追加「危险操作」开关说明行 + 「前往组织管控设置」按钮
 *   （CNB 把「通过 Open API 删除组织下资源」默认关闭，删除会被拒；开关无 API 可查，
 *   只能由用户在网页侧开启，不得改成删除前探测）；
 * - 按钮用 text 居中：「确认删除」（危险色）+「取消」。
 */
export interface RepoDeletePending {
  owner: string;
  name: string;
  /** `org/repo` 显示路径（仅用于文案，请求参数用 owner/name）。 */
  full_name: string;
}

export interface RepoDeleteConfirmProps {
  draft: RepoDeletePending | null;
  platformName: string;
  platformType: string;
  /** CNB 组织管控设置页（仅 CNB 非空）。 */
  groupControlUrl: string | null;
  deleting: boolean;
  onConfirm: () => void;
  onCancel: () => void;
  /** 「前往组织管控设置」经后端 open_in_browser 跳转（唯一浏览器唤起通道）。 */
  onVisit: (url: string) => void;
}

export default function RepoDeleteConfirm({
  draft,
  platformName,
  platformType,
  groupControlUrl,
  deleting,
  onConfirm,
  onCancel,
  onVisit,
}: RepoDeleteConfirmProps) {
  if (!draft) return null;
  const isGitlab = platformType === "gitlab";
  const isCnb = platformType === "cnb";

  return (
    <Modal open title="删除仓库" width={360}>
      <div className="repo-delete-confirm">
        <p>
          确定删除 {platformName}（{PLATFORM_TYPE_DISPLAY[platformType as never] ?? platformType}）
          上的仓库 {draft.full_name} 吗？
        </p>
        <p className="rd-weak">仓库及其提交历史将被销毁，本应用无法恢复。</p>
        {isGitlab && (
          <p className="rd-weak">
            GitLab 会先把项目放入回收站，在彻底删除前仍可由管理员在该平台上恢复。
          </p>
        )}
        {isCnb && groupControlUrl && (
          <>
            <p className="rd-weak">
              若删除被拒：CNB 的组织默认关闭「危险操作 → 允许通过 Open API 删除组织下资源」，需先在组织管控中开启后再试。
            </p>
            <div className="rd-visit">
              <button type="button" onClick={() => onVisit(groupControlUrl)}>
                前往组织管控设置
              </button>
            </div>
          </>
        )}
        <div className="confirm-actions">
          <button type="button" className="danger" disabled={deleting} onClick={onConfirm}>
            确认删除
          </button>
          <button type="button" onClick={onCancel}>
            取消
          </button>
        </div>
      </div>
    </Modal>
  );
}
