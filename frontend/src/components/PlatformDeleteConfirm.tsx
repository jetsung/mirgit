import Modal from "./Modal";
import type { PlatformView } from "../types";
import { PLATFORM_TYPE_DISPLAY } from "../types";
import "./confirm.css";

/** 平台删除确认窗：提示关联映射一并清理；仅经窗体内按钮关闭。 */
export interface PlatformDeleteConfirmProps {
  open: boolean;
  platform: PlatformView | null;
  onConfirm: (platform: PlatformView) => void;
  onCancel: () => void;
}

export default function PlatformDeleteConfirm({
  open,
  platform,
  onConfirm,
  onCancel,
}: PlatformDeleteConfirmProps) {
  if (!platform) return null;
  return (
    <Modal open={open} title="删除平台" width={340}>
      <div className="confirm-dialog">
        <p>
          确定删除平台 "{platform.name}"（{PLATFORM_TYPE_DISPLAY[platform.platform_type]}）吗？
        </p>
        <p className="confirm-weak">其作为源或目标的仓库映射将一并删除。</p>
        <div className="confirm-actions">
          <button type="button" className="danger" onClick={() => onConfirm(platform)}>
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
