// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import RepoEditDialog from "./RepoEditDialog";
import type { RepoMetadataUpdate, RepoSummary } from "../types";

afterEach(cleanup);

function repo(overrides: Partial<RepoSummary> = {}): RepoSummary {
  return {
    owner: "alice",
    name: "demo",
    path: "demo",
    full_name: "alice/demo",
    description: "旧描述",
    website: "https://old.example.com",
    private: false,
    web_url: "https://git.example.com/alice/demo",
    push_mirrors: [],
    updated_at: null,
    ...overrides,
  };
}

function renderDialog(
  r: RepoSummary,
  onSave: (owner: string, name: string, update: RepoMetadataUpdate) => Promise<void> = vi.fn(
    async () => {},
  ),
  supportsMirror = true,
) {
  const handlers = {
    onVisit: vi.fn(),
    onClose: vi.fn(),
    onMirrorRefresh: vi.fn(),
    onMirrorAdd: vi.fn(),
    onMirrorRemove: vi.fn(),
    onMirrorCreate: vi.fn(),
  };
  render(
    <RepoEditDialog
      open
      repo={r}
      supportsMirror={supportsMirror}
      repoUrl={r.web_url}
      mirrorSettingsUrl={
        supportsMirror ? "https://git.example.com/alice/demo/settings" : null
      }
      onSave={onSave}
      sourcePlatformId="src"
      platforms={[]}
      mirrors={null}
      mirrorsLoading={false}
      mirrorApplying={false}
      {...handlers}
    />,
  );
  return { onSave, ...handlers };
}

describe("仓库编辑弹窗「仓库信息」标签", () => {
  it("标题加粗显示仓库名；标签行含「仓库信息」（支持镜像时另有「仓库镜像」）", () => {
    renderDialog(repo());
    expect(screen.getByText(/编辑仓库：demo/)).not.toBeNull();
    expect(screen.getByRole("tab", { name: "仓库信息" })).not.toBeNull();
    expect(screen.getByRole("tab", { name: "仓库镜像" })).not.toBeNull();
  });

  it("不支持推送镜像的平台只渲染「仓库信息」标签", () => {
    renderDialog(repo(), vi.fn(async () => {}), false);
    expect(screen.getByRole("tab", { name: "仓库信息" })).not.toBeNull();
    expect(screen.queryByRole("tab", { name: "仓库镜像" })).toBeNull();
  });

  it("打开时草稿预填仓库当前值，字段名加粗（类承载）", () => {
    renderDialog(repo());
    expect((screen.getByLabelText("描述") as HTMLTextAreaElement).value).toBe("旧描述");
    expect((screen.getByLabelText("主页") as HTMLInputElement).value).toBe(
      "https://old.example.com",
    );
    expect(screen.getByText("描述").className).toBe("red-name");
    // 可见性：公开为当前值（repo.private=false）。
    const publicBtn = screen.getByRole("button", { name: "公开" });
    expect(publicBtn.className).toContain("active");
  });

  it("保存直推上游：携带修改后的描述/主页/可见性；成功后关闭窗体", async () => {
    const handlers = renderDialog(repo());
    fireEvent.change(screen.getByLabelText("描述"), {
      target: { value: "新描述" },
    });
    fireEvent.change(screen.getByLabelText("主页"), {
      target: { value: "https://new.example.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "私有" }));
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(handlers.onSave).toHaveBeenCalledTimes(1));
    expect(handlers.onSave).toHaveBeenCalledWith("alice", "demo", {
      description: "新描述",
      website: "https://new.example.com",
      private: true,
    });
    expect(handlers.onClose).toHaveBeenCalledTimes(1);
  });

  it("主页清空（空串）回传 null 以清空上游", async () => {
    const onSave = vi.fn(async (_o: string, _n: string, _u: RepoMetadataUpdate) => {});
    renderDialog(repo(), onSave);
    fireEvent.change(screen.getByLabelText("主页"), { target: { value: "  " } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(onSave.mock.calls[0][2].website).toBeNull();
  });

  it("保存失败：窗体内提示并保持打开（不调用 onClose）", async () => {
    const onSave = vi.fn(async () => {
      throw new Error("403 Forbidden：令牌 scope 不足");
    });
    const handlers = renderDialog(repo(), onSave);
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(screen.getByText(/403 Forbidden/)).not.toBeNull();
    expect(handlers.onClose).not.toHaveBeenCalled();
    // 弹窗保持打开：草稿仍在。
    expect((screen.getByLabelText("描述") as HTMLTextAreaElement).value).toBe("旧描述");
  });

  it("草稿保护：编辑期间外部重渲染（详情响应更新仓库行）不覆盖正在编辑的草稿", () => {
  const onSave = vi.fn(async () => {});
  const { rerender } = render(
    <RepoEditDialog
      open
      repo={repo()}
      supportsMirror={false}
      repoUrl={null}
      mirrorSettingsUrl={null}
      onSave={onSave}
      onVisit={vi.fn()}
      onClose={vi.fn()}
      sourcePlatformId="src"
      platforms={[]}
      mirrors={null}
      mirrorsLoading={false}
      mirrorApplying={false}
      onMirrorRefresh={vi.fn()}
      onMirrorAdd={vi.fn()}
      onMirrorRemove={vi.fn()}
      onMirrorCreate={vi.fn()}
    />,
  );
  fireEvent.change(screen.getByLabelText("描述"), {
    target: { value: "正在编辑的草稿" },
  });
  // 模拟后台详情加载完成、仓库行被更新：full_name 不变。
  rerender(
    <RepoEditDialog
      open
      repo={repo({ description: "后台详情的最新描述", updated_at: "2026-03-01" })}
      supportsMirror={false}
      repoUrl={null}
      mirrorSettingsUrl={null}
      onSave={onSave}
      onVisit={vi.fn()}
      onClose={vi.fn()}
      sourcePlatformId="src"
      platforms={[]}
      mirrors={null}
      mirrorsLoading={false}
      mirrorApplying={false}
      onMirrorRefresh={vi.fn()}
      onMirrorAdd={vi.fn()}
      onMirrorRemove={vi.fn()}
      onMirrorCreate={vi.fn()}
    />,
  );
  expect((screen.getByLabelText("描述") as HTMLTextAreaElement).value).toBe(
    "正在编辑的草稿",
  );
});

  it("信息页签的「访问」开仓库页面", () => {
    const handlers = renderDialog(repo());
    fireEvent.click(screen.getByRole("button", { name: "访问" }));
    expect(handlers.onVisit).toHaveBeenCalledWith("https://git.example.com/alice/demo");
  });
});
