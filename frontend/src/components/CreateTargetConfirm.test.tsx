// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import CreateTargetConfirm, {
  type CreateTargetConfirmState,
} from "./CreateTargetConfirm";
import { mirrorBelongsTo, parseMirrorTarget } from "../utils/mirror-path";
import type { PlatformView, PushMirrorInfo } from "../types";

afterEach(cleanup);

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

const draft: CreateTargetConfirmState = {
  target,
  path: "bob/demo-mirror",
  description: "源描述",
};

describe("创建目标仓库确认窗", () => {
  it("字段名加粗逐行展示：目标平台 / 平台类型 / 仓库路径（owner/repo）", () => {
    render(<CreateTargetConfirm draft={draft} onConfirm={vi.fn()} onCancel={vi.fn()} />);
    expect(screen.getByText("目标平台：").className).toBe("ct-name");
    expect(screen.getByText("Target Gitea")).not.toBeNull();
    expect(screen.getByText("Gitea")).not.toBeNull();
    expect(screen.getByText("bob/demo-mirror")).not.toBeNull();
  });

  it("仓库可见性默认公开，可切私有", () => {
    render(<CreateTargetConfirm draft={draft} onConfirm={vi.fn()} onCancel={vi.fn()} />);
    expect((screen.getByRole("button", { name: "公开" }).className)).toContain("active");
    fireEvent.click(screen.getByRole("button", { name: "私有" }));
    expect((screen.getByRole("button", { name: "私有" }).className)).toContain("active");
  });

  it("确认回调携带所选可见性；取消不触发确认", () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();
    render(
      <CreateTargetConfirm draft={draft} onConfirm={onConfirm} onCancel={onCancel} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "私有" }));
    fireEvent.click(screen.getByRole("button", { name: "创建" }));
    expect(onConfirm).toHaveBeenCalledWith(true);
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it("draft 为 null 时不渲染", () => {
    const { container } = render(
      <CreateTargetConfirm draft={null} onConfirm={vi.fn()} onCancel={vi.fn()} />,
    );
    expect(container.querySelector(".create-target")).toBeNull();
  });
});

describe("等效镜像去重（创建前判定）", () => {
  const mirrors: PushMirrorInfo[] = [
    {
      id: 1,
      url: "https://bob:secret@git.example.com/bob/demo-mirror.git",
      force: false,
      is_private: false,
      number_of_failures: 0,
      created_at: null,
      last_update_at: null,
      remote_name: null,
    },
  ];

  it("主机与路径均匹配（忽略凭据段）的等效镜像存在时命中", () => {
    const parsed = parseMirrorTarget(mirrors[0].url)!;
    // 主机一致 + 路径等于期望目标路径 → 已存在等效镜像，仅提示不重复创建。
    expect(mirrorBelongsTo(target, parsed[0], parsed[1], "alice", "demo-mirror")).toBe(true);
  });

  it("主机或归属不同不命中", () => {
    expect(mirrorBelongsTo(target, "other.example.com", "bob/demo-mirror", "alice", "demo-mirror")).toBe(false);
    expect(mirrorBelongsTo(target, "git.example.com", "someone/demo-mirror", "alice", "demo-mirror")).toBe(false);
  });
});
