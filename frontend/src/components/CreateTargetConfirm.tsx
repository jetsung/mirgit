import { useState } from "react";
import Modal from "./Modal";
import type { PlatformView } from "../types";
import { PLATFORM_TYPE_DISPLAY } from "../types";
import "./create-target-confirm.css";

/**
 * 「创建目标仓库」确认窗：镜像区「创建」检测到目标仓库不存在后打开。
 * 字段名加粗、逐行展示：目标平台 / 平台类型 / 仓库路径 owner/repo /
 * 仓库可见性（公开·私有，默认公开）；确认后由父层发起建仓（载荷携带源仓库描述，
 * 由后端命令组装）。仅建仓，不自动设置推送镜像。
 */
export interface CreateTargetConfirmState {
  target: PlatformView;
  /** 规范化后的完整目标路径（owner/repo，Codeup 可为三段）。 */
  path: string;
  /** 源仓库描述（建仓载荷携带，与源仓库保持一致）。 */
  description: string;
}

export interface CreateTargetConfirmProps {
  draft: CreateTargetConfirmState | null;
  onConfirm: (privateVisible: boolean) => void;
  onCancel: () => void;
}

export default function CreateTargetConfirm({
  draft,
  onConfirm,
  onCancel,
}: CreateTargetConfirmProps) {
  // 可见性草稿每帧回写（受控组件天然满足），默认公开。
  const [privated, setPrivated] = useState(false);
  if (!draft) return null;

  const [owner, repoName] = splitShownPath(draft.path, draft.target.username);

  return (
    <Modal open title="创建目标仓库" width={360}>
      <div className="create-target">
        <div className="ct-field">
          <span className="ct-name">目标平台：</span>
          <span>{draft.target.name}</span>
        </div>
        <div className="ct-field">
          <span className="ct-name">平台类型：</span>
          <span>{PLATFORM_TYPE_DISPLAY[draft.target.platform_type]}</span>
        </div>
        <div className="ct-field">
          <span className="ct-name">仓库路径：</span>
          <span>
            {owner}/{repoName}
          </span>
        </div>
        <div className="ct-field ct-inline">
          <span className="ct-name">仓库可见性：</span>
          <button
            type="button"
            className={"ct-vis" + (!privated ? " active" : "")}
            onClick={() => setPrivated(false)}
          >
            公开
          </button>
          <button
            type="button"
            className={"ct-vis" + (privated ? " active" : "")}
            onClick={() => setPrivated(true)}
          >
            私有
          </button>
        </div>
        <div className="confirm-actions">
          <button type="button" onClick={() => onConfirm(privated)}>
            创建
          </button>
          <button type="button" onClick={onCancel}>
            取消
          </button>
        </div>
      </div>
    </Modal>
  );
}

function splitShownPath(path: string, fallbackOwner: string): [string, string] {
  const repoName = path.split("/").pop() ?? path;
  const owner = path.slice(0, path.length - repoName.length).replace(/\/+$/, "");
  return [owner === "" ? fallbackOwner : owner, repoName];
}
