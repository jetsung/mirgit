// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import TopBar from "./TopBar";

afterEach(cleanup);

describe("顶栏", () => {
  it("显示 `平台：X`；未选择平台时显示占位", () => {
    const { rerender } = render(
      <TopBar
        platformName="Main Gitea"
        loading={false}
        repoDeleting={false}
        message={null}
        onRefresh={vi.fn()}
      />,
    );
    expect(screen.getByText("平台：Main Gitea")).not.toBeNull();
    rerender(
      <TopBar
        platformName={null}
        loading={false}
        repoDeleting={false}
        message={null}
        onRefresh={vi.fn()}
      />,
    );
    expect(screen.getByText("平台：（未选择）")).not.toBeNull();
  });

  it("刷新进行中不再渲染顶栏指示（提示由 sticky toast 承担），按钮禁用；完成后恢复", () => {
    const { rerender } = render(
      <TopBar
        platformName="P"
        loading
        repoDeleting={false}
        message={null}
        onRefresh={vi.fn()}
      />,
    );
    // 顶栏不再有加载指示元素（全屏冻结由 toast 组件承担）。
    expect(document.querySelector(".top-loading")).toBeNull();
    // 刷新进行中按钮禁用（防重复点击）。
    expect((screen.getByRole("button", { name: "刷新" }) as HTMLButtonElement).disabled).toBe(true);
    rerender(
      <TopBar
        platformName="P"
        loading={false}
        repoDeleting={false}
        message={null}
        onRefresh={vi.fn()}
      />,
    );
    expect(document.querySelector(".top-loading")).toBeNull();
    expect((screen.getByRole("button", { name: "刷新" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("点击刷新触发 onRefresh", () => {
    const onRefresh = vi.fn();
    render(
      <TopBar
        platformName="P"
        loading={false}
        repoDeleting={false}
        message={null}
        onRefresh={onRefresh}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "刷新" }));
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it("仓库删除进行中刷新禁用并带悬停说明", () => {
    render(
      <TopBar
        platformName="P"
        loading={false}
        repoDeleting
        message={null}
        onRefresh={vi.fn()}
      />,
    );
    const refresh = screen.getByRole("button", { name: "刷新" }) as HTMLButtonElement;
    expect(refresh.disabled).toBe(true);
    expect(refresh.title).toContain("仓库删除进行中");
  });

  it("瞬时消息截断显示（CSS）且悬停 title 为完整内容", () => {
    const long = "很长的消息".repeat(200);
    render(
      <TopBar
        platformName="P"
        loading={false}
        repoDeleting={false}
        message={long}
        onRefresh={vi.fn()}
      />,
    );
    const msg = screen.getByTitle(long);
    expect(msg.className).toBe("top-message");
    // 截断由 CSS overflow hidden + ellipsis 承载（jsdom 无布局，仅断言样式类与 title 全文）。
    expect(msg.textContent).toBe(long);
  });

  it("无消息时不渲染消息元素", () => {
    render(
      <TopBar
        platformName="P"
        loading={false}
        repoDeleting={false}
        message={null}
        onRefresh={vi.fn()}
      />,
    );
    expect(document.querySelector(".top-message")).toBeNull();
  });
});
