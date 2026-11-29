// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import RepoDeleteConfirm, {
  type RepoDeletePending,
} from "./RepoDeleteConfirm";

afterEach(cleanup);

const draft: RepoDeletePending = {
  owner: "jetsung",
  name: "demo",
  full_name: "jetsung/demo",
};

function renderConfirm(
  platformType: string,
  groupControlUrl: string | null = null,
  deleting = false,
) {
  const handlers = {
    onConfirm: vi.fn(),
    onCancel: vi.fn(),
    onVisit: vi.fn(),
  };
  render(
    <RepoDeleteConfirm
      draft={draft}
      platformName="My CNB"
      platformType={platformType}
      groupControlUrl={groupControlUrl}
      deleting={deleting}
      {...handlers}
    />,
  );
  return handlers;
}

describe("仓库删除确认窗", () => {
  it("正文提示平台名与仓库全名 + 不可恢复说明；按钮居中（确认删除为危险色）", () => {
    const handlers = renderConfirm("gitea");
    expect(screen.getByText(/My Gitea|My CNB|My/)).not.toBeNull();
    expect(screen.getByText(/jetsung\/demo/)).not.toBeNull();
    expect(screen.getByText(/无法恢复/)).not.toBeNull();
    const confirm = screen.getByRole("button", { name: "确认删除" });
    expect(confirm.className).toContain("danger");
    fireEvent.click(confirm);
    expect(handlers.onConfirm).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(handlers.onCancel).toHaveBeenCalledTimes(1);
  });

  it("GitLab 追加回收站提示行", () => {
    renderConfirm("gitlab");
    expect(screen.getByText(/回收站/)).not.toBeNull();
  });

  it("非 GitLab/CNB 平台无专有说明行与跳转按钮", () => {
    renderConfirm("gitea");
    expect(screen.queryByText(/回收站/)).toBeNull();
    expect(screen.queryByText(/组织管控/)).toBeNull();
    expect(screen.queryByRole("button", { name: "前往组织管控设置" })).toBeNull();
  });

  it("CNB 追加组织管控说明行与跳转按钮，点击经 onVisit 打开设置页", () => {
    const handlers = renderConfirm("cnb", "https://cnb.example.com/org/-/settings/groupControl");
    expect(screen.getByText(/危险操作/)).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "前往组织管控设置" }));
    expect(handlers.onVisit).toHaveBeenCalledWith(
      "https://cnb.example.com/org/-/settings/groupControl",
    );
  });

  it("删除进行中确认按钮禁用（与刷新互斥的界面呈现）", () => {
    renderConfirm("gitea", null, true);
    expect((screen.getByRole("button", { name: "确认删除" }) as HTMLButtonElement).disabled).toBe(true);
    // 取消仍可用。
    expect((screen.getByRole("button", { name: "取消" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("draft 为 null 不渲染（菜单项只打开确认窗、不直接发 DELETE 的约定由父层保证）", () => {
    const { container } = render(
      <RepoDeleteConfirm
        draft={null}
        platformName="P"
        platformType="gitea"
        groupControlUrl={null}
        deleting={false}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
        onVisit={vi.fn()}
      />,
    );
    expect(container.querySelector(".repo-delete-confirm")).toBeNull();
  });
});
