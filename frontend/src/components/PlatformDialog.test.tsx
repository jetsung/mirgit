// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import PlatformDialog from "./PlatformDialog";
import type { PlatformView } from "../types";

afterEach(cleanup);

const platform: PlatformView = {
  id: "p1",
  name: "Main Gitea",
  username: "alice",
  base_url: "https://git.example.com/api/v1",
  web_url: "https://git.example.com",
  proxy_id: null,
  org_map: [],
  team_prefix: "",
  masked_token: "****c123",
  has_web_token: false,
  platform_type: "gitea",
};

// vi.mock 官方地址接口（组件经 api.officialUrls 自动补全）。
vi.mock("../api", () => ({
  officialUrls: vi.fn(async (t: string) => {
    const map: Record<string, { api: string | null; web: string | null }> = {
      github: { api: "https://api.github.com", web: "https://github.com" },
      atomgit: { api: "https://api.atomgit.com/api/v5", web: "https://atomgit.com" },
      gitea: { api: null, web: null },
    };
    return map[t] ?? { api: null, web: null };
  }),
}));

function renderDialog(
  p: PlatformView | null,
  onSave = vi.fn(async () => {}),
) {
  const result = render(
    <PlatformDialog
      open
      platform={p}
      proxies={[]}
      onSave={onSave}
      onCancel={vi.fn()}
    />,
  );
  return { onSave, unmount: result.unmount };
}

describe("平台添加/编辑弹窗", () => {
  it("新增模式平台类型下拉可选；编辑模式类型只读", () => {
    const first = renderDialog(null);
    const addTypeField = screen.getByText("平台类型").closest("label")!;
    expect(addTypeField.querySelector("select")).not.toBeNull();
    first.unmount();
    renderDialog(platform);
    // 编辑模式：平台类型渲染为只读文本，无下拉。
    const editTypeField = screen.getByText("平台类型").closest("label")!;
    expect(editTypeField.querySelector("select")).toBeNull();
    expect(screen.getByText("Gitea")).not.toBeNull();
  });

  it("切换类型为 GitHub 时自动补全官方 API 基址与访问地址", async () => {
    renderDialog(null);
    fireEvent.change(screen.getByLabelText("平台类型"), {
      target: { value: "github" },
    });
    await waitFor(() => {
      expect((screen.getByLabelText("API 基址") as HTMLInputElement).value).toBe(
        "https://api.github.com",
      );
    });
    expect((screen.getByLabelText("访问地址") as HTMLInputElement).value).toBe(
      "https://github.com",
    );
  });

  it("用户已输入自定义基址时不被自动补全覆盖", async () => {
    renderDialog(null);
    fireEvent.change(screen.getByLabelText("API 基址"), {
      target: { value: "https://git.custom.com/api/v1" },
    });
    fireEvent.change(screen.getByLabelText("平台类型"), {
      target: { value: "github" },
    });
    await waitFor(() => {
      expect((screen.getByLabelText("API 基址") as HTMLInputElement).value).toBe(
        "https://git.custom.com/api/v1",
      );
    });
  });

  it("团队前缀仅 Codeup 显示；网页令牌仅 AtomGit 显示", async () => {
    const first = renderDialog(null);
    fireEvent.change(screen.getByLabelText("平台类型"), {
      target: { value: "codeup" },
    });
    expect(screen.getByLabelText("团队前缀")).not.toBeNull();
    expect(screen.queryByLabelText("网页令牌")).toBeNull();
    first.unmount();

    renderDialog(null);
    fireEvent.change(screen.getByLabelText("平台类型"), {
      target: { value: "atomgit" },
    });
    expect(screen.queryByLabelText("团队前缀")).toBeNull();
    expect(screen.getByLabelText("网页令牌")).not.toBeNull();
  });

  it("保存成功后调用 onSave（父层关闭窗体）", async () => {
    const onSave = vi.fn(async () => {});
    renderDialog(null, onSave);
    fireEvent.change(screen.getByLabelText("名称"), { target: { value: "New" } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(screen.queryByText(/⚠/)).toBeNull();
  });

  it("组织映射：编辑模式预填规则文本，保存按 from=to 解析（非法行忽略）", async () => {
    const withMap: PlatformView = {
      ...platform,
      org_map: [{ from: "idev", to: "idevsig" }],
    };
    const onSave = vi.fn(async (_draft: import("../types").PlatformDraft) => {});
    renderDialog(withMap, onSave);
    const area = screen.getByLabelText(/组织映射/) as HTMLTextAreaElement;
    expect(area.value).toBe("idev=idevsig");
    fireEvent.change(area, {
      target: { value: "idev=idevsig\nold=new\n非法行\n空目标=" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(onSave.mock.calls[0][0].org_map).toEqual([
      { from: "idev", to: "idevsig" },
      { from: "old", to: "new" },
    ]);
  });

  it("保存失败：窗体内提示并保持打开", async () => {
    const onSave = vi.fn(async () => {
      throw new Error("平台名称「Main」已存在");
    });
    renderDialog(null, onSave);
    fireEvent.change(screen.getByLabelText("名称"), { target: { value: "Main" } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(screen.getByText(/已存在/)).not.toBeNull();
    // 弹窗保持打开：窗体仍可编辑。
    expect((screen.getByLabelText("名称") as HTMLInputElement).value).toBe("Main");
  });

  it("编辑模式令牌留空占位提示「留空表示沿用原令牌」", () => {
    renderDialog(platform);
    const token = screen.getByLabelText("令牌") as HTMLInputElement;
    expect(token.placeholder).toContain("留空表示沿用原令牌");
  });
});
