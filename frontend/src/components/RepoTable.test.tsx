// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import RepoTable from "./RepoTable";
import type { RepoSummary } from "../types";

afterEach(cleanup);

function repo(overrides: Partial<RepoSummary> = {}): RepoSummary {
  return {
    owner: "alice",
    name: "demo",
    path: "demo",
    full_name: "alice/demo",
    description: null,
    website: null,
    private: false,
    web_url: null,
    push_mirrors: [],
    updated_at: null,
    ...overrides,
  };
}

const LONG_DESC = "很长的描述".repeat(10); // 50 字符 > 30

function renderTable(
  repos: RepoSummary[],
  maximized = false,
  selectedFullName: string | null = null,
  checkedSet: Record<string, boolean> = {},
  selectAll: "all" | "some" | "none" = "none",
) {
  const handlers = {
    onSelectRepo: vi.fn(),
    onRepoContextMenu: vi.fn(),
    onToggleCheck: vi.fn(),
    onToggleSelectAll: vi.fn(),
  };
  render(
    <RepoTable
      repos={repos}
      maximized={maximized}
      selectedFullName={selectedFullName}
      checkedSet={checkedSet}
      selectAll={selectAll}
      {...handlers}
    />,
  );
  return handlers;
}

describe("中央仓库表", () => {
  it("渲染四列加粗表头（仓库/描述/可见性/最后更新）", () => {
    renderTable([repo()]);
    for (const label of ["仓库", "描述", "可见性", "最后更新"]) {
      const th = screen.getByText(label);
      expect(th.tagName).toBe("TH");
      // 加粗由表头样式类承载（thead 内 sticky 固定）。
      expect(th.closest("thead")).not.toBeNull();
    }
  });

  it("可见性显示公开/私有", () => {
    renderTable([repo({ private: false }), repo({ full_name: "alice/sec", private: true })]);
    expect(screen.getByText("公开")).not.toBeNull();
    expect(screen.getByText("私有")).not.toBeNull();
  });

  it("描述默认截断 30 字符（... 结尾）并悬停显示完整内容", () => {
    renderTable([repo({ description: LONG_DESC })]);
    const shown = screen.getByTitle(LONG_DESC);
    // 30 字符 + "..."
    expect([...(shown.textContent ?? "")].length).toBe(33);
    expect(shown.textContent?.endsWith("...")).toBe(true);
    expect(shown.className).toBe("desc-truncated");
  });

  it("窗口最大化时描述完整显示并折行（不截断）", () => {
    renderTable([repo({ description: LONG_DESC })], true);
    const shown = screen.getByText(LONG_DESC);
    expect(shown.className).toBe("desc-full");
  });

  it("最后更新列缺失时显示占位符", () => {
    renderTable([repo({ updated_at: null })]);
    expect(screen.getByText("—")).not.toBeNull();
  });

  it("无匹配仓库时显示「没有匹配的仓库」", () => {
    renderTable([]);
    expect(screen.getByText("没有匹配的仓库")).not.toBeNull();
  });

  it("单击仓库名选中（回调携带仓库）", () => {
    const handlers = renderTable([repo()]);
    fireEvent.click(screen.getByRole("button", { name: "alice/demo" }));
    expect(handlers.onSelectRepo).toHaveBeenCalledTimes(1);
    expect(handlers.onSelectRepo.mock.calls[0][0].full_name).toBe("alice/demo");
  });

  it("右键仓库名打开上下文菜单（回调携带仓库与锚点）", () => {
    const handlers = renderTable([repo()]);
    fireEvent.contextMenu(screen.getByRole("button", { name: "alice/demo" }));
    expect(handlers.onRepoContextMenu).toHaveBeenCalledTimes(1);
    const [calledRepo, anchor] = handlers.onRepoContextMenu.mock.calls[0];
    expect(calledRepo.full_name).toBe("alice/demo");
    expect(anchor).toBeInstanceOf(HTMLElement);
  });

  it("选中行高亮", () => {
    renderTable([repo()], false, "alice/demo");
    expect(document.querySelector("tr.repo-row.selected")).not.toBeNull();
  });

  it("勾选框回显勾选集状态，点击进入切换回调", () => {
    const handlers = {
      onSelectRepo: vi.fn(),
      onRepoContextMenu: vi.fn(),
      onToggleCheck: vi.fn(),
    };
    render(
      <RepoTable
        repos={[repo()]}
        maximized={false}
        selectedFullName={null}
        checkedSet={{ "alice/demo": true }}
        selectAll="none"
        onToggleSelectAll={vi.fn()}
        onSelectRepo={handlers.onSelectRepo}
        onRepoContextMenu={handlers.onRepoContextMenu}
        onToggleCheck={handlers.onToggleCheck}
      />,
    );
    const box = screen.getByRole("checkbox", { name: "勾选 alice/demo" }) as HTMLInputElement;
    expect(box.checked).toBe(true);
    fireEvent.click(box);
    expect(handlers.onToggleCheck).toHaveBeenCalledTimes(1);
  });

  it("勾选回调携带点击时的 Shift 状态", () => {
    const handlers = {
      onSelectRepo: vi.fn(),
      onRepoContextMenu: vi.fn(),
      onToggleCheck: vi.fn(),
    };
    render(
      <RepoTable
        repos={[repo(), repo({ full_name: "alice/other", name: "other", path: "other" })]}
        maximized={false}
        selectedFullName={null}
        checkedSet={{}}
        selectAll="none"
        onToggleSelectAll={vi.fn()}
        onSelectRepo={handlers.onSelectRepo}
        onRepoContextMenu={handlers.onRepoContextMenu}
        onToggleCheck={handlers.onToggleCheck}
      />,
    );
    fireEvent.click(screen.getByRole("checkbox", { name: "勾选 alice/demo" }), {
      shiftKey: true,
    });
    expect(handlers.onToggleCheck).toHaveBeenCalledWith(
      expect.objectContaining({ full_name: "alice/demo" }),
      true,
    );
    fireEvent.click(screen.getByRole("checkbox", { name: "勾选 alice/other" }));
    expect(handlers.onToggleCheck).toHaveBeenCalledWith(
      expect.objectContaining({ full_name: "alice/other" }),
      false,
    );
  });
});

describe("表头全选框", () => {
  function renderWithSelectAll(selectAll: "all" | "some" | "none") {
    const handlers = {
      onSelectRepo: vi.fn(),
      onRepoContextMenu: vi.fn(),
      onToggleCheck: vi.fn(),
      onToggleSelectAll: vi.fn(),
    };
    render(
      <RepoTable
        repos={[repo()]}
        maximized={false}
        selectedFullName={null}
        checkedSet={{}}
        selectAll={selectAll}
        {...handlers}
      />,
    );
    const box = screen.getByRole("checkbox", {
      name: "全选",
    }) as HTMLInputElement;
    return { box, onToggleSelectAll: handlers.onToggleSelectAll };
  }

  it("all → 选中、非半选", () => {
    const { box } = renderWithSelectAll("all");
    expect(box.checked).toBe(true);
    expect(box.indeterminate).toBe(false);
  });

  it("some → 半选（indeterminate=true）、未选中", () => {
    const { box } = renderWithSelectAll("some");
    expect(box.checked).toBe(false);
    expect(box.indeterminate).toBe(true);
  });

  it("none → 未选中、非半选", () => {
    const { box } = renderWithSelectAll("none");
    expect(box.checked).toBe(false);
    expect(box.indeterminate).toBe(false);
  });

  it("点击触发一次 onToggleSelectAll", () => {
    const { box, onToggleSelectAll } = renderWithSelectAll("none");
    fireEvent.click(box);
    expect(onToggleSelectAll).toHaveBeenCalledTimes(1);
  });
});

