// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import Toast, { TOAST_LIFETIME_MS, type ToastState } from "./Toast";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function renderToast(toast: ToastState | null, onClose = vi.fn()) {
  render(<Toast toast={toast} onClose={onClose} />);
  return onClose;
}

describe("toast 组件", () => {
  it("toast 为 null 时不渲染任何内容（无浮层、无拦截层）", () => {
    renderToast(null);
    expect(document.querySelector(".toast")).toBeNull();
    expect(document.querySelector(".toast-blocker")).toBeNull();
  });

  it("非 sticky 形态 4 秒后自动消失（错误与普通提示时长一致）", () => {
    vi.useFakeTimers();
    const onClose = vi.fn();
    render(
      <Toast
        toast={{ message: "已保存", kind: "success" }}
        onClose={onClose}
      />,
    );
    act(() => {
      vi.advanceTimersByTime(TOAST_LIFETIME_MS - 1);
    });
    expect(onClose).not.toHaveBeenCalled();
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(onClose).toHaveBeenCalledTimes(1);

    // 错误形态同样 4 秒，不再单独延长。
    const errClose = vi.fn();
    render(<Toast toast={{ message: "失败", kind: "error" }} onClose={errClose} />);
    act(() => {
      vi.advanceTimersByTime(TOAST_LIFETIME_MS);
    });
    expect(errClose).toHaveBeenCalledTimes(1);
  });

  it("sticky 形态不自动消失，保持显示直到顶替或手动关闭", () => {
    vi.useFakeTimers();
    const onClose = vi.fn();
    render(
      <Toast toast={{ message: "执行中…", kind: "sticky" }} onClose={onClose} />,
    );
    act(() => {
      vi.advanceTimersByTime(TOAST_LIFETIME_MS * 10);
    });
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByText("执行中…")).not.toBeNull();
  });

  it("「执行中」（sticky）形态不渲染关闭钮：不可手动中断执行", () => {
    render(<Toast toast={{ message: "正在刷新仓库列表…", kind: "sticky" }} onClose={vi.fn()} />);
    expect(screen.queryByRole("button", { name: "关闭" })).toBeNull();
  });

  it("点击右上角圆形关闭钮立即手动关闭，拦截层一并消失", () => {
    const onClose = renderToast({ message: "已加载", kind: "success" });
    expect(document.querySelector(".toast-blocker")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("toast 显示期间渲染全屏拦截层，点击被吸收（不会触发底层元素）", () => {
    const onUnderlyingClick = vi.fn();
    render(
      <>
        <button onClick={onUnderlyingClick}>底层按钮</button>
        <Toast toast={{ message: "提示", kind: "success" }} onClose={vi.fn()} />
      </>,
    );
    const blocker = document.querySelector(".toast-blocker") as HTMLElement;
    expect(blocker).not.toBeNull();
    // 拦截层与底层按钮是兄弟节点且不在同一子树：点击拦截层不会触发底层元素。
    fireEvent.click(blocker);
    expect(onUnderlyingClick).not.toHaveBeenCalled();
    expect(blocker.className).toBe("toast-blocker");
  });

  it("三种形态分别渲染对应样式类", () => {
    const { rerender } = render(
      <Toast toast={{ message: "a", kind: "success" }} onClose={vi.fn()} />,
    );
    expect(document.querySelector(".toast-success")).not.toBeNull();
    rerender(<Toast toast={{ message: "b", kind: "error" }} onClose={vi.fn()} />);
    expect(document.querySelector(".toast-error")).not.toBeNull();
    rerender(<Toast toast={{ message: "c", kind: "sticky" }} onClose={vi.fn()} />);
    expect(document.querySelector(".toast-sticky")).not.toBeNull();
  });
});
