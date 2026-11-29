import { useEffect } from "react";
import "./toast.css";

/**
 * toast 浮动提示：三形态（成功 / 错误 / 长驻「进行中」）。
 * - 错误与普通提示停留时长一致（TOAST_LIFETIME = 4s），错误不再单独延长；
 * - sticky（进行中）保持显示直到后续结果顶替；
 * - 显示期间同源全屏拦截层冻结底层全部交互（点击/拖拽/滚轮/悬停），
 *   拦截层与浮层同源：toast 存在即存在，手动关闭或超时后一并消失；
 * - 右上角悬挂圆形「✕」关闭钮（半悬出框外），手动关闭即提前恢复交互，
 *   后台任务不受影响；
 * - z-index 高于所有弹窗（Modal 为 100，toast 取 200）。
 */
export const TOAST_LIFETIME_MS = 4000;

export type ToastKind = "success" | "error" | "sticky";

export interface ToastState {
  message: string;
  kind: ToastKind;
}

export interface ToastProps {
  toast: ToastState | null;
  onClose: () => void;
}

export default function Toast({ toast, onClose }: ToastProps) {
  // 自动消失：仅非 sticky 形态计时；sticky 由后续结果顶替或手动关闭。
  useEffect(() => {
    if (!toast || toast.kind === "sticky") return;
    const timer = setTimeout(onClose, TOAST_LIFETIME_MS);
    return () => clearTimeout(timer);
  }, [toast, onClose]);

  if (!toast) return null;

  return (
    <>
      {/* 全屏拦截层：不绘制像素，吃掉点击/拖拽/滚轮/hover，冻结底层一切交互（含弹窗）。 */}
      <div className="toast-blocker" role="presentation" />
      <div className={`toast toast-${toast.kind}`} role="status">
        <span className="toast-message">{toast.message}</span>
        {/* 手动关闭钮仅成功/失败形态可用：「执行中」（sticky）不可关闭，
            防止任务执行期间被误点/恶意中断；执行中提示只能由结果顶替或任务结束消失。 */}
        {toast.kind !== "sticky" && (
          <button
            type="button"
            className="toast-close"
            aria-label="关闭"
            title="关闭"
            onClick={onClose}
          >
            ✕
          </button>
        )}
      </div>
    </>
  );
}
