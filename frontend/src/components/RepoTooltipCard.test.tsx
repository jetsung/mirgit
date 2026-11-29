// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import RepoTooltipCard, { sanitizeMirrorUrl, supportsPushMirrors } from "./RepoTooltipCard";
import type { RepoSummary } from "../types";

afterEach(cleanup);

const RAW_TOKEN = "SUPER-SECRET-TOKEN-9f2e";

function repo(overrides: Partial<RepoSummary> = {}): RepoSummary {
  return {
    owner: "alice",
    name: "demo",
    path: "demo",
    full_name: "alice/demo",
    description: "示例描述",
    website: "https://demo.example.com",
    private: true,
    web_url: "https://git.example.com/alice/demo",
    push_mirrors: [],
    updated_at: "2026-02-01T00:00:00Z",
    ...overrides,
  };
}

describe("悬停详情卡片", () => {
  it("渲染加粗全名、可见性、描述、主页、网址与更新时间", () => {
    const r = repo();
    render(<RepoTooltipCard repo={r} supportsMirror webUrl={r.web_url} />);
    expect(screen.getByText("alice/demo").className).toBe("tip-fullname");
    expect(screen.getByText("[私有]")).not.toBeNull();
    expect(screen.getByText("示例描述")).not.toBeNull();
    expect(screen.getByText("https://demo.example.com")).not.toBeNull();
    expect(screen.getByText("https://git.example.com/alice/demo")).not.toBeNull();
    expect(screen.getByText("2026-02-01T00:00:00Z")).not.toBeNull();
  });

  it("镜像地址剥除凭据（含 user:token@），完整令牌不出现在渲染输出", () => {
    const { container } = render(
      <RepoTooltipCard
        repo={repo({
          push_mirrors: [
            {
              id: 1,
              url: `https://alice:${RAW_TOKEN}@atomgit.com/org/demo.git`,
              force: true,
              is_private: false,
              number_of_failures: 3,
              created_at: null,
              last_update_at: null,
              remote_name: null,
            },
          ],
        })}
        supportsMirror
      />,
    );
    expect(screen.getByText("https://atomgit.com/org/demo.git")).not.toBeNull();
    expect(container.textContent).not.toContain(RAW_TOKEN);
  });

  it("标明强制状态；失败计数大于 0 用警示色类", () => {
    render(
      <RepoTooltipCard
        repo={repo({
          push_mirrors: [
            {
              id: 1,
              url: "https://atomgit.com/org/demo.git",
              force: true,
              is_private: false,
              number_of_failures: 3,
              created_at: null,
              last_update_at: null,
              remote_name: null,
            },
          ],
        })}
        supportsMirror
      />,
    );
    expect(screen.getByText("强制")).not.toBeNull();
    expect(screen.getByText("失败: 3").className).toBe("tip-mirror-failures");
  });

  it("失败计数为 0 不显示失败提示", () => {
    render(
      <RepoTooltipCard
        repo={repo({
          push_mirrors: [
            {
              id: 1,
              url: "https://atomgit.com/org/demo.git",
              force: false,
              is_private: false,
              number_of_failures: 0,
              created_at: null,
              last_update_at: null,
              remote_name: null,
            },
          ],
        })}
        supportsMirror
      />,
    );
    expect(screen.queryByText(/失败/)).toBeNull();
    expect(screen.queryByText("强制")).toBeNull();
  });

  it("无镜像显示弱化提示；源平台不支持时显示不支持提示", () => {
    const { rerender } = render(<RepoTooltipCard repo={repo()} supportsMirror />);
    expect(screen.getByText("暂无配置的推送镜像")).not.toBeNull();
    rerender(<RepoTooltipCard repo={repo()} supportsMirror={false} />);
    expect(screen.getByText("当前平台不支持推送镜像配置")).not.toBeNull();
  });

  it("卡片限宽 420（样式类承载），缺描述显示占位", () => {
    const { container } = render(
      <RepoTooltipCard repo={repo({ description: null })} supportsMirror={false} />,
    );
    expect(container.firstElementChild?.className).toBe("repo-tooltip-card");
    expect(screen.getByText("（无描述）")).not.toBeNull();
  });
});

describe("工具函数", () => {
  it("sanitizeMirrorUrl 剥除凭据段并保留无凭据 URL", () => {
    expect(sanitizeMirrorUrl("https://user:tk@host/path/repo.git")).toBe(
      "https://host/path/repo.git",
    );
    expect(sanitizeMirrorUrl("https://tk@host/path.git")).toBe("https://host/path.git");
    expect(sanitizeMirrorUrl("https://host/path")).toBe("https://host/path");
  });

  it("supportsPushMirrors 与后端能力矩阵一致", () => {
    expect(supportsPushMirrors("gitea")).toBe(true);
    expect(supportsPushMirrors("forgejo")).toBe(true);
    expect(supportsPushMirrors("atomgit")).toBe(true);
    expect(supportsPushMirrors("gitlab")).toBe(true);
    expect(supportsPushMirrors("github")).toBe(false);
    expect(supportsPushMirrors("cnb")).toBe(false);
    expect(supportsPushMirrors("codeup")).toBe(false);
  });
});
