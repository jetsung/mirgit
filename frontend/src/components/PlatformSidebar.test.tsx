// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import PlatformSidebar from "./PlatformSidebar";
import type { PlatformView } from "../types";

afterEach(cleanup);

function platform(overrides: Partial<PlatformView> = {}): PlatformView {
  return {
    id: "p1",
    name: "Main Gitea",
    username: "alice",
    base_url: "https://git.example.com/api/v1",
    web_url: "https://git.example.com",
    proxy_id: null,
    org_map: [],
    team_prefix: "",
    masked_token: "***********c123",
    has_web_token: false,
    platform_type: "gitea",
    ...overrides,
  };
}

const RAW_TOKEN = "SUPER-SECRET-TOKEN-9f2e";

function renderSidebar(platforms: PlatformView[], selectedId: string | null = null) {
  const handlers = {
    onSelect: vi.fn(),
    onVisit: vi.fn(),
    onEdit: vi.fn(),
    onDelete: vi.fn(),
    onAdd: vi.fn(),
    onOpenProxyManager: vi.fn(),
    onOpenGlobalSettings: vi.fn(),
    onOpenAbout: vi.fn(),
    onReorder: vi.fn(),
  };
  render(
    <PlatformSidebar
      platforms={platforms}
      selectedId={selectedId}
      {...handlers}
    />,
  );
  return handlers;
}

function liOf(name: string): HTMLElement {
  return screen.getByText(name).closest("li")!;
}

describe("左侧平台栏", () => {
  it("条目文本为 `名称 (类型)`，无行内常显按钮", () => {
    renderSidebar([platform()]);
    const row = screen.getByText("Main Gitea (Gitea)");
    expect(row).not.toBeNull();
    // 同一行内没有「访问/编辑/删除」常显按钮（右键菜单才出现）。
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("空列表显示空态提示", () => {
    renderSidebar([]);
    expect(screen.getByText(/尚无平台/)).not.toBeNull();
  });

  it("选中平台后信息块展示脱敏令牌，完整令牌不出现在渲染输出", () => {
    const { container } = render(
      <PlatformSidebar
        platforms={[platform({ masked_token: "***********c123" })]}
        selectedId="p1"
        onSelect={vi.fn()}
        onVisit={vi.fn()}
        onEdit={vi.fn()}
        onDelete={vi.fn()}
        onAdd={vi.fn()}
        onOpenProxyManager={vi.fn()}
        onOpenGlobalSettings={vi.fn()}
        onOpenAbout={vi.fn()}
        onReorder={vi.fn()}
      />,
    );
    expect(screen.getByText("***********c123")).not.toBeNull();
    // 完整令牌值不得出现在任何渲染输出中（用明显样例断言）。
    expect(container.textContent).not.toContain(RAW_TOKEN);
    // 字段名加粗由 .info-name 类承载。
    expect(screen.getByText("令牌").className).toBe("info-name");
  });

  it("右键打开上下文菜单；web_url 为空时「访问」置灰", () => {
    renderSidebar([platform({ web_url: "" })]);
    fireEvent.contextMenu(screen.getByText(/Main Gitea/));
    const visit = screen.getByRole("menuitem", { name: "访问" }) as HTMLButtonElement;
    expect(visit.disabled).toBe(true);
    expect((screen.getByRole("menuitem", { name: "编辑" }) as HTMLButtonElement).disabled).toBe(false);
    expect((screen.getByRole("menuitem", { name: "删除" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("右键菜单「访问」在有站点地址时可点并触发回调", () => {
    const handlers = renderSidebar([platform()]);
    fireEvent.contextMenu(screen.getByText(/Main Gitea/));
    fireEvent.click(screen.getByRole("menuitem", { name: "访问" }));
    expect(handlers.onVisit).toHaveBeenCalledTimes(1);
  });

  it("右键菜单「编辑」「删除」分别触发对应回调", () => {
    const handlers = renderSidebar([platform()]);
    fireEvent.contextMenu(screen.getByText(/Main Gitea/));
    fireEvent.click(screen.getByRole("menuitem", { name: "编辑" }));
    expect(handlers.onEdit).toHaveBeenCalledTimes(1);
    fireEvent.contextMenu(screen.getByText(/Main Gitea/));
    fireEvent.click(screen.getByRole("menuitem", { name: "删除" }));
    expect(handlers.onDelete).toHaveBeenCalledTimes(1);
  });

  it("「添加平台」不再常显于滚动区，仅在设置菜单中触发回调", () => {
    const handlers = renderSidebar([platform()], "p1");
    // 滚动区内没有常显的「添加平台」按钮。
    expect(screen.queryByRole("button", { name: "添加平台" })).toBeNull();
    // 设置菜单中存在「添加平台」项，点击先收起菜单再触发 onAdd。
    fireEvent.click(screen.getByRole("button", { name: "设置" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "添加平台" }));
    expect(handlers.onAdd).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("左下角三横线设置按钮浮出「添加平台 / 代理设置 / 全局设置 / 关于」菜单，点击先收起再触发", () => {
    const handlers = renderSidebar([platform()]);
    fireEvent.click(screen.getByRole("button", { name: "设置" }));
    expect(screen.getByRole("menuitem", { name: "添加平台" })).not.toBeNull();
    expect(screen.getByRole("menuitem", { name: "代理设置" })).not.toBeNull();
    expect(screen.getByRole("menuitem", { name: "全局设置" })).not.toBeNull();
    fireEvent.click(screen.getByRole("menuitem", { name: "关于" }));
    expect(handlers.onOpenAbout).toHaveBeenCalledTimes(1);
    // 菜单已收起。
    expect(screen.queryByRole("menu")).toBeNull();
    // 再次打开走「代理设置」。
    fireEvent.click(screen.getByRole("button", { name: "设置" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "代理设置" }));
    expect(handlers.onOpenProxyManager).toHaveBeenCalledTimes(1);
    // 再打开走「全局设置」。
    fireEvent.click(screen.getByRole("button", { name: "设置" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "全局设置" }));
    expect(handlers.onOpenGlobalSettings).toHaveBeenCalledTimes(1);
  });

  it("点击条目触发 onSelect", () => {
    const handlers = renderSidebar([platform()]);
    fireEvent.click(screen.getByText(/Main Gitea/));
    expect(handlers.onSelect).toHaveBeenCalledWith("p1");
  });

  it("拖拽排序：dragStart → dragOver → drop 触发 onReorder(from, to)", () => {
    const p2: PlatformView = { ...platform(), id: "p2", name: "Second" };
    const handlers = renderSidebar([platform(), p2]);
    fireEvent.dragStart(liOf("Main Gitea (Gitea)"), { dataTransfer: { setData: vi.fn() } });
    fireEvent.dragOver(liOf("Second (Gitea)"), { dataTransfer: { dropEffect: null } });
    // 悬停目标显示插入位置指示。
    expect(liOf("Second (Gitea)").className).toContain("drag-over");
    fireEvent.drop(liOf("Second (Gitea)"));
    expect(handlers.onReorder).toHaveBeenCalledWith("p1", "p2");
    // 拖拽结束状态清理。
    expect(liOf("Second (Gitea)").className).not.toContain("drag-over");
  });

  it("拖拽到自身不触发 onReorder", () => {
    const handlers = renderSidebar([platform()]);
    fireEvent.dragStart(liOf("Main Gitea (Gitea)"), { dataTransfer: { setData: vi.fn() } });
    fireEvent.dragOver(liOf("Main Gitea (Gitea)"), { dataTransfer: { dropEffect: null } });
    fireEvent.drop(liOf("Main Gitea (Gitea)"));
    expect(handlers.onReorder).not.toHaveBeenCalled();
  });
});
