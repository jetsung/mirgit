// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import BatchMirrorDialog from "./BatchMirrorDialog";
import type { PlatformView, RepoSummary } from "../types";

afterEach(cleanup);

const source: PlatformView = {
  id: "src",
  name: "Source",
  username: "alice",
  base_url: "https://api.atomgit.com/api/v5",
  web_url: "https://atomgit.com",
  proxy_id: null,
  team_prefix: "",
  org_map: [],
  masked_token: "****c123",
  has_web_token: true,
  platform_type: "atomgit",
};

const gitea: PlatformView = {
  id: "p-gitea",
  name: "Target Gitea",
  username: "bob",
  base_url: "https://git.example.com/api/v1",
  web_url: "https://git.example.com",
  proxy_id: null,
  team_prefix: "",
  org_map: [],
  masked_token: "****d456",
  has_web_token: false,
  platform_type: "gitea",
};

const github: PlatformView = {
  id: "p-github",
  name: "Target GitHub",
  username: "jetsung",
  base_url: "https://api.github.com",
  web_url: "https://github.com",
  proxy_id: null,
  team_prefix: "",
  org_map: [{ from: "idev", to: "idevsig" }],
  masked_token: "****e789",
  has_web_token: false,
  platform_type: "github",
};

function repo(overrides: Partial<RepoSummary> = {}): RepoSummary {
  return {
    owner: "idev",
    name: "recur",
    path: "recur",
    full_name: "idev/recur",
    description: "源描述",
    website: null,
    private: false,
    web_url: null,
    push_mirrors: [],
    updated_at: null,
    ...overrides,
  };
}

function renderDialog(
  props: Partial<Parameters<typeof BatchMirrorDialog>[0]> = {},
) {
  const handlers = { onClose: vi.fn(), onRun: vi.fn() };
  render(
    <BatchMirrorDialog
      open
      repos={[repo()]}
      platforms={[source, gitea, github]}
      sourcePlatformId="src"
      batchRunning={false}
      batchStatus={{}}
      batchSummary={null}
      {...handlers}
      {...props}
    />,
  );
  return handlers;
}

const checkboxOf = (name: string): HTMLInputElement =>
  screen.getByRole("checkbox", { name: `勾选 ${name}` }) as HTMLInputElement;

describe("批量设置镜像弹窗", () => {
  it("未勾选平台时「执行」禁用；勾选后出现路径预览", () => {
    renderDialog();
    const run = screen.getByRole("button", { name: "执行" }) as HTMLButtonElement;
    expect(run.disabled).toBe(true);
    fireEvent.click(checkboxOf("Target Gitea"));
    expect(run.disabled).toBe(false);
    // 目标路径跟随源归属（非目标平台用户名）；仓库清单与预览表都出现该路径。
    expect(screen.getAllByText("idev/recur").length).toBeGreaterThanOrEqual(2);
  });

  it("组织映射生效：GitHub 的 idev 源组织映射为 idevsig", () => {
    renderDialog();
    fireEvent.click(checkboxOf("Target GitHub"));
    // 预览中 GitHub 行的目标路径为映射后组织。
    expect(screen.getByText("idevsig/recur")).not.toBeNull();
  });

  it("模式互斥单选；仅添加模式显示建仓选项与可见性", () => {
    renderDialog();
    // 默认「追加」模式：建仓选项可见。
    expect(screen.getByRole("checkbox", { name: /同时创建目标仓库/ })).not.toBeNull();
    fireEvent.click(screen.getByRole("radio", { name: "仅更新密钥" }));
    // 仅更新密钥：无建仓选项。
    expect(screen.queryByRole("checkbox", { name: /同时创建目标仓库/ })).toBeNull();
  });

  it("清空原有模式：执行先弹确认窗，取消不做任何操作", () => {
    const handlers = renderDialog();
    fireEvent.click(checkboxOf("Target Gitea"));
    fireEvent.click(screen.getByRole("radio", { name: "添加镜像（清空原有）" }));
    fireEvent.click(screen.getByRole("button", { name: "执行" }));
    // 二次确认窗出现（确认文案特有措辞；本例无镜像显示占位）。
    expect(screen.getByText(/此操作不可撤销/)).not.toBeNull();
    // 确认窗内取消（主弹窗也有「取消」按钮，须限定确认窗范围）。
    const confirmWindow = screen.getByText(/此操作不可撤销/).closest(
      ".modal-window",
    ) as HTMLElement;
    fireEvent.click(within(confirmWindow).getByRole("button", { name: "取消" }));
    expect(handlers.onRun).not.toHaveBeenCalled();
  });

  it("目标平台用户名缺失：执行被拦截并提示", () => {
    const noUser: PlatformView = { ...gitea, username: "" };
    renderDialog({ platforms: [source, noUser] });
    fireEvent.click(checkboxOf("Target Gitea"));
    fireEvent.click(screen.getByRole("button", { name: "执行" }));
    expect(screen.getByText(/未填写用户名/)).not.toBeNull();
    expect(screen.getByRole("button", { name: "执行" })).not.toBeNull();
    // 未发起批量。
    expect(screen.queryByText(/批量执行中/)).toBeNull();
  });

  it("执行回调携带勾选仓库×平台的执行项（含推导路径与既有镜像 ref）", () => {
    const withMirror = repo({
      push_mirrors: [
        {
          id: 7,
          url: "https://git.example.com/bob/recur.git",
          force: false,
          is_private: false,
          number_of_failures: 0,
          created_at: null,
          last_update_at: null,
          remote_name: "7",
        },
      ],
    });
    const handlers = renderDialog({ repos: [withMirror] });
    fireEvent.click(checkboxOf("Target Gitea"));
    fireEvent.click(screen.getByRole("button", { name: "执行" }));
    expect(handlers.onRun).toHaveBeenCalledTimes(1);
    const params = handlers.onRun.mock.calls[0][0];
    expect(params.mode).toBe("append");
    expect(params.items).toHaveLength(1);
    // 目标路径跟随源归属（源组织 idev 在 Gitea 无映射，保持原样）。
    expect(params.items[0].path).toBe("idev/recur");
    expect(params.items[0].ref).toBe("7");
  });
});
