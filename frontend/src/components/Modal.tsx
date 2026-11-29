import { useEffect, type ReactNode } from "react";
import "./modal.css";

/**
 * 通用模态弹窗：居中、半透明 backdrop、背景点击与 Esc 不关闭（避免误触丢失输入）、
 * 仅经窗体内按钮关闭；多层弹窗按挂载顺序叠放（后挂载者在上）。
 */
export interface ModalProps {
  open: boolean;
  title: ReactNode;
  /** 窗体固定宽度（像素）；默认 480。 */
  width?: number;
  children: ReactNode;
  /** 关闭仅由窗体内按钮触发；背景点击与 Esc 不调用本回调。 */
  onClose?: () => void;
}

export default function Modal({ open, title, width = 480, children }: ModalProps) {
  // 背景点击与 Esc 不关闭：不注册 backdrop onClick、不监听 keydown Esc。
  useEffect(() => {
    if (!open) return;
    // 打开时锁定页面滚动，避免底层内容跟随滚动。
    const prev = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      document.body.style.overflow = prev;
    };
  }, [open]);

  if (!open) return null;

  return (
    <div className="modal-backdrop" role="presentation">
      <div className="modal-window" role="dialog" aria-modal="true" style={{ width }}>
        <div className="modal-title">{title}</div>
        <div className="modal-body">{children}</div>
      </div>
    </div>
  );
}
