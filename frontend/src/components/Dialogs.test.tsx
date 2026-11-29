// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import PlatformDeleteConfirm from "./PlatformDeleteConfirm";
import ProxyManagerDialog, { proxyUrlError } from "./ProxyManagerDialog";
import AboutDialog from "./AboutDialog";
import type { PlatformView, ProxyEntry } from "../types";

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

const proxies: ProxyEntry[] = [
  { id: "px-1", name: "本地", url: "socks5://127.0.0.1:1080" },
];

describe("平台删除确认窗", () => {
  it("提示平台名与类型、映射一并清理；确认/取消分别触发回调", () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();
    render(
      <PlatformDeleteConfirm
        open
        platform={platform}
        onConfirm={onConfirm}
        onCancel={onCancel}
      />,
    );
    expect(screen.getByText(/Main Gitea/)).not.toBeNull();
    expect(screen.getByText(/Gitea/)).not.toBeNull();
    expect(screen.getByText(/仓库映射将一并删除/)).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "确认删除" }));
    expect(onConfirm).toHaveBeenCalledWith(platform);
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });
});

describe("代理管理弹窗", () => {
  it("展示代理列表（名称与地址）并支持删除", async () => {
    const onDelete = vi.fn(async () => {});
    render(
      <ProxyManagerDialog
        open
        proxies={proxies}
        onAdd={vi.fn(async () => {})}
        onDelete={onDelete}
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByText("本地")).not.toBeNull();
    expect(screen.getByText("socks5://127.0.0.1:1080")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "删除" }));
    await waitFor(() => expect(onDelete).toHaveBeenCalledWith("px-1"));
  });

  it("新增区校验协议前缀：非法 URL 提示且不调用 onAdd", async () => {
    const onAdd = vi.fn(async () => {});
    render(
      <ProxyManagerDialog
        open
        proxies={[]}
        onAdd={onAdd}
        onDelete={vi.fn(async () => {})}
        onClose={vi.fn()}
      />,
    );
    fireEvent.change(screen.getByPlaceholderText("名称"), {
      target: { value: "A" },
    });
    fireEvent.change(screen.getByPlaceholderText("socks5://127.0.0.1:1080"), {
      target: { value: "ftp://x" },
    });
    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    expect(screen.getByText(/必须以 http/)).not.toBeNull();
    expect(onAdd).not.toHaveBeenCalled();
  });

  it("合法输入调用 onAdd 并清空表单", async () => {
    const onAdd = vi.fn(async () => {});
    render(
      <ProxyManagerDialog
        open
        proxies={[]}
        onAdd={onAdd}
        onDelete={vi.fn(async () => {})}
        onClose={vi.fn()}
      />,
    );
    fireEvent.change(screen.getByPlaceholderText("名称"), {
      target: { value: "A" },
    });
    fireEvent.change(screen.getByPlaceholderText("socks5://127.0.0.1:1080"), {
      target: { value: "http://p.local:7890" },
    });
    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("A", "http://p.local:7890"));
    expect((screen.getByPlaceholderText("名称") as HTMLInputElement).value).toBe("");
  });

  it("proxyUrlError 纯函数覆盖三种合法前缀与非法输入", () => {
    expect(proxyUrlError("http://x")).toBeNull();
    expect(proxyUrlError("https://x")).toBeNull();
    expect(proxyUrlError("socks5://x")).toBeNull();
    expect(proxyUrlError("ftp://x")).not.toBeNull();
    expect(proxyUrlError("")).not.toBeNull();
  });
});

describe("关于弹窗", () => {
  it("展示应用名称与版本号，纯本地展示（无任何网络请求）", () => {
    render(<AboutDialog open version="0.1.0" onClose={vi.fn()} />);
    expect(screen.getByText("mirrord")).not.toBeNull();
    expect(screen.getByText("版本 0.1.0")).not.toBeNull();
    expect(screen.getByText(/纯 API 管理器/)).not.toBeNull();
    // 无令牌、无链接（纯本地展示）。
    expect(document.querySelector("a")).toBeNull();
  });

  it("仅经窗体内「关闭」按钮关闭", () => {
    const onClose = vi.fn();
    render(<AboutDialog open version="0.1.0" onClose={onClose} />);
    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
