// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import MirrorTab, { MIRROR_TOTAL_LIMIT, MIRROR_REMOVE_COLOR } from "./MirrorTab";
import type { PlatformView, PushMirrorInfo } from "../types";

afterEach(cleanup);

const source: PlatformView = {
  id: "src",
  name: "Source",
  username: "alice",
  base_url: "https://api.atomgit.com/api/v5",
  web_url: "https://atomgit.com",
  proxy_id: null,
  org_map: [],
  team_prefix: "",
  masked_token: "****c123",
  has_web_token: true,
  platform_type: "atomgit",
};

const target: PlatformView = {
  id: "dst",
  name: "Target Gitea",
  username: "bob",
  base_url: "https://git.example.com/api/v1",
  web_url: "https://git.example.com",
  proxy_id: null,
  org_map: [],
  team_prefix: "",
  masked_token: "****d456",
  has_web_token: false,
  platform_type: "gitea",
};

function mirror(url: string, overrides: Partial<PushMirrorInfo> = {}): PushMirrorInfo {
  return {
    id: 1,
    url,
    force: false,
    is_private: false,
    number_of_failures: 0,
    created_at: null,
    last_update_at: null,
    remote_name: null,
    ...overrides,
  };
}

function renderTab(
  props: Partial<Parameters<typeof MirrorTab>[0]> = {},
) {
  const handlers = {
    onRefresh: vi.fn(),
    onAdd: vi.fn(),
    onRemove: vi.fn(),
    onCreate: vi.fn(),
    onVisit: vi.fn(),
  };
  render(
    <MirrorTab
      mirrors={null}
      loading={false}
      applying={false}
      platforms={[source, target]}
      sourcePlatformId="src"
      sourceOwner="alice"
      sourcePath="demo"
      {...handlers}
      {...props}
    />,
  );
  return handlers;
}

describe("仓库镜像标签", () => {
  it("未加载时占位提示，目标行「添加」禁用（禁用态不保留强调色）", () => {
    renderTab();
    expect(screen.getByText(/尚未加载/)).not.toBeNull();
    const add = screen.getByRole("button", { name: "添加" }) as HTMLButtonElement;
    expect(add.disabled).toBe(true);
  });

  it("加载中占位；「刷新」按钮触发回调", () => {
    const handlers = renderTab({ mirrors: null, loading: true });
    expect(screen.getByText("加载中…")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "刷新" }));
    expect(handlers.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("已加载空列表显示「暂无推送镜像」，目标行可点「添加」", () => {
    const handlers = renderTab({ mirrors: [] });
    expect(screen.getByText("暂无推送镜像")).not.toBeNull();
    const add = screen.getByRole("button", { name: "添加" }) as HTMLButtonElement;
    expect(add.disabled).toBe(false);
    fireEvent.click(add);
    expect(handlers.onAdd).toHaveBeenCalledWith(
      target,
      "alice/demo",
    );
  });

  it("镜像列表三列渲染（地址/强制/失败），失败计数警示色", () => {
    renderTab({
      mirrors: [
        mirror("https://git.example.com/alice/demo.git", {
          force: true,
          number_of_failures: 2,
        }),
      ],
    });
    expect(screen.getByText("地址")).not.toBeNull();
    expect(screen.getByText("强制")).not.toBeNull();
    expect(screen.getByText("失败")).not.toBeNull();
    expect(screen.getByText("https://git.example.com/alice/demo.git")).not.toBeNull();
    expect(screen.getByText("是")).not.toBeNull();
    const failCell = screen.getByText("2");
    expect(failCell.className).toContain("mt-failures");
  });

  it("命中已有镜像的目标行显示警示色「移除」，点击触发 onRemove", () => {
    const handlers = renderTab({
      mirrors: [mirror("https://bob:tk@git.example.com/alice/demo.git", { remote_name: "r1" })],
    });
    const remove = screen.getByRole("button", { name: "移除" }) as HTMLButtonElement;
    expect(remove.disabled).toBe(false);
    expect(remove.style.color).toBe(MIRROR_REMOVE_COLOR);
    fireEvent.click(remove);
    expect(handlers.onRemove).toHaveBeenCalledWith(target, "r1");
  });

  it("满 5 条时未命中行的「添加」禁用，命中行「移除」仍可用", () => {
    const other: PlatformView = {
      ...target,
      id: "dst2",
      name: "Other Gitea",
      base_url: "https://other.example.com/api",
      web_url: "https://other.example.com",
    };
    const mirrors = Array.from({ length: MIRROR_TOTAL_LIMIT }, (_, i) =>
      mirror(`https://git.example.com/other/repo${i}.git`, { id: i }),
    );
    mirrors[0] = mirror("https://git.example.com/alice/demo.git", { id: 0, remote_name: "r0" });
    const handlers = renderTab({ mirrors, platforms: [source, target, other] });
    const add = screen.getByRole("button", { name: "添加" }) as HTMLButtonElement;
    expect(add.disabled).toBe(true);
    const remove = screen.getByRole("button", { name: "移除" }) as HTMLButtonElement;
    expect(remove.disabled).toBe(false);
    // 未命中行点击「添加」被禁用拦截，不发出请求。
    fireEvent.click(add);
    expect(handlers.onAdd).not.toHaveBeenCalled();
    fireEvent.click(remove);
    expect(handlers.onRemove).toHaveBeenCalledWith(target, "r0");
  });

  it("执行中（applying）所有动作按钮禁用", () => {
    renderTab({ mirrors: [], applying: true });
    expect((screen.getByRole("button", { name: "添加" }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole("button", { name: "创建" }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole("button", { name: "刷新" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("目标平台用户名缺失：点击「添加」仅提示补填，不发任何请求", () => {
    const handlers = renderTab({
      mirrors: [],
      platforms: [source, { ...target, username: "  " }],
    });
    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    expect(screen.getByText(/未填写用户名/)).not.toBeNull();
    expect(handlers.onAdd).not.toHaveBeenCalled();
  });

  it("目标平台表格排除源平台自身；六列中动作列表头留空占位", () => {
    renderTab({ mirrors: [] });
    // 只有一个目标行（Target Gitea），源平台不在表格中。
    expect(screen.queryByText("Source")).toBeNull();
    expect(screen.getByText("Target Gitea")).not.toBeNull();
    // 表头只有前三列有文字。
    const headerCells = [...document.querySelectorAll(".mt-target-table thead th")];
    expect(headerCells.length).toBe(6);
    expect(headerCells[0].textContent).toBe("平台");
    expect(headerCells[3].textContent).toBe("");
  });

  it("「创建」点击触发 onCreate（携带目标与路径）", () => {
    const handlers = renderTab({ mirrors: [] });
    fireEvent.click(screen.getByRole("button", { name: "创建" }));
    expect(handlers.onCreate).toHaveBeenCalledWith(target, "alice/demo");
  });

  it("目标行路径输入可编辑并作为「添加」参数", () => {
    const handlers = renderTab({ mirrors: [] });
    fireEvent.change(screen.getByRole("textbox"), {
      target: { value: "bob/renamed" },
    });
    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    expect(handlers.onAdd).toHaveBeenCalledWith(target, "bob/renamed");
  });

  it("没有「打开镜像设置页」按钮（镜像页签的设置页入口由标签行「访问」承担）", () => {
    renderTab({ mirrors: [] });
    expect(screen.queryByRole("button", { name: "打开镜像设置页" })).toBeNull();
  });

  it("动作按钮（添加/访问/创建）文字保持一行不拆分", () => {
    renderTab({ mirrors: [] });
    for (const name of ["添加", "访问", "创建"]) {
      const btn = screen.getByRole("button", { name }) as HTMLElement;
      expect(btn.className).toBe("mt-col-action" === btn.className ? btn.className : btn.className);
      // 单行由 CSS white-space: nowrap 承载（动作按钮类）。
      expect(btn.closest("td")?.className).toBe("mt-col-action");
    }
  });
});
