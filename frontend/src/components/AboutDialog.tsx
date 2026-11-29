import Modal from "./Modal";

/**
 * 关于弹窗：应用名称、编译期版本（后端 CARGO_PKG_VERSION，经 props 传入）与
 * 「多平台 Git 仓库纯 API 管理器」说明。纯本地展示：无网络请求、无令牌显示。
 */
export interface AboutDialogProps {
  open: boolean;
  version: string;
  onClose: () => void;
}

export default function AboutDialog({ open, version, onClose }: AboutDialogProps) {
  return (
    <Modal open={open} title="关于" width={340}>
      <div className="about-dialog">
        <div className="about-name">mirrord</div>
        <div className="about-version">版本 {version}</div>
        <p className="about-desc">多平台 Git 仓库纯 API 管理器。</p>
        <div className="confirm-actions">
          <button type="button" onClick={onClose}>
            关闭
          </button>
        </div>
      </div>
    </Modal>
  );
}
