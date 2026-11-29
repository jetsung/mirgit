// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import PopoverMenu, { PopoverMenuItem } from "./PopoverMenu";

afterEach(cleanup);

function makeAnchor(): HTMLElement {
  const el = document.createElement("button");
  el.textContent = "设置";
  document.body.appendChild(el);
  return el;
}

describe("浮出菜单（非模态）", () => {
  it("open=false 不渲染，无遮罩（DOM 中不存在 backdrop）", () => {
    render(
      <PopoverMenu open={false} anchor={null} onRequestClose={vi.fn()}>
        <PopoverMenuItem label="关于" onSelect={vi.fn()} />
      </PopoverMenu>,
    );
    expect(document.querySelector(".popover-menu")).toBeNull();
  });

  it("open=true 渲染浮出菜单，无遮罩层", () => {
    const anchor = makeAnchor();
    render(
      <PopoverMenu open anchor={anchor} onRequestClose={vi.fn()}>
        <PopoverMenuItem label="关于" onSelect={vi.fn()} />
      </PopoverMenu>,
    );
    expect(screen.getByRole("menu")).not.toBeNull();
    expect(document.querySelector(".modal-backdrop")).toBeNull();
  });

  it("收起路径 1：点击菜单外区域收起", () => {
    const onClose = vi.fn();
    const anchor = makeAnchor();
    render(
      <PopoverMenu open anchor={anchor} onRequestClose={onClose}>
        <PopoverMenuItem label="关于" onSelect={vi.fn()} />
      </PopoverMenu>,
    );
    fireEvent.mouseDown(document.body);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("收起路径 2：按 Esc 收起", () => {
    const onClose = vi.fn();
    const anchor = makeAnchor();
    render(
      <PopoverMenu open anchor={anchor} onRequestClose={onClose}>
        <PopoverMenuItem label="关于" onSelect={vi.fn()} />
      </PopoverMenu>,
    );
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("点击菜单内部不收起（区别于点外）", () => {
    const onClose = vi.fn();
    const anchor = makeAnchor();
    render(
      <PopoverMenu open anchor={anchor} onRequestClose={onClose}>
        <PopoverMenuItem label="代理设置" onSelect={vi.fn()} />
      </PopoverMenu>,
    );
    fireEvent.mouseDown(screen.getByRole("menuitem"));
    expect(onClose).not.toHaveBeenCalled();
  });

  it("收起路径 3：再次点击入口收起（点入口不触发点外收起，由入口自行处理）", () => {
    const onClose = vi.fn();
    const anchor = makeAnchor();
    render(
      <PopoverMenu open anchor={anchor} onRequestClose={onClose}>
        <PopoverMenuItem label="关于" onSelect={vi.fn()} />
      </PopoverMenu>,
    );
    // 点击锚点（入口）：组件不重复收起，入口的 onClick 再调 onRequestClose。
    fireEvent.mouseDown(anchor);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("收起路径 4：菜单项点击后先收起再触发动作（调用方顺序约定）", () => {
    const onClose = vi.fn();
    const onSelect = vi.fn();
    const anchor = makeAnchor();
    const order: string[] = [];
    onClose.mockImplementation(() => order.push("close"));
    onSelect.mockImplementation(() => order.push("select"));
    render(
      <PopoverMenu open anchor={anchor} onRequestClose={onClose}>
        <PopoverMenuItem label="关于" onSelect={onSelect} />
      </PopoverMenu>,
    );
    fireEvent.click(screen.getByRole("menuitem"));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(order).toEqual(["close", "select"]);
  });

  it("disabled 菜单项不可点击", () => {
    const onSelect = vi.fn();
    const anchor = makeAnchor();
    render(
      <PopoverMenu open anchor={anchor} onRequestClose={vi.fn()}>
        <PopoverMenuItem label="访问" disabled onSelect={onSelect} />
      </PopoverMenu>,
    );
    const item = screen.getByRole("menuitem") as HTMLButtonElement;
    expect(item.disabled).toBe(true);
    fireEvent.click(item);
    expect(onSelect).not.toHaveBeenCalled();
  });

  it("direction=up 时菜单定位于锚点上方（bottom 定位，供视口边缘入口使用）", () => {
    const anchor = makeAnchor();
    render(
      <PopoverMenu open anchor={anchor} direction="up" onRequestClose={vi.fn()}>
        <PopoverMenuItem label="代理设置" onSelect={vi.fn()} />
      </PopoverMenu>,
    );
    const menu = screen.getByRole("menu") as HTMLElement;
    // 向上弹出：以 bottom 定位（相对视口底部），不设置 top。
    expect(menu.style.bottom).not.toBe("");
    expect(menu.style.top).toBe("");
  });
});
