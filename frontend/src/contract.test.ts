/**
 * 契约测试：以后端 Rust serde 的实际序列化样例为基准，验证前端类型与解析层一致。
 * 样例与 src/models.rs / src/commands.rs / src/events.rs 的字段命名一一对应。
 */
import { describe, expect, it } from "vitest";
import * as api from "./api";
import type {
  McpStatus,
  McpTokenGenerated,
  McpTokenSource,
  MirrorsLoadedEvent,
  PushMirrorInfo,
  RepoSummary,
  RepoTransferredEvent,
} from "./types";
import { EVENTS } from "./types";

// ----- 后端序列化样例（snake_case，源自 Rust serde 默认行为） -----

const PLATFORM_VIEW_JSON = `{
  "id": "b7e2c1a0-1111-2222-3333-444455556666",
  "name": "Main Gitea",
  "username": "alice",
  "base_url": "https://git.example.com/api/v1",
  "web_url": "https://git.example.com",
  "team_prefix": "",
  "masked_token": "***********c123",
  "has_web_token": false,
  "platform_type": "gitea"
}`;

const REPO_SUMMARY_JSON = `{
  "owner": "alice",
  "name": "demo",
  "path": "demo",
  "full_name": "alice/demo",
  "description": "示例仓库",
  "website": null,
  "private": true,
  "web_url": "https://git.example.com/alice/demo",
  "push_mirrors": [{
    "id": 3,
    "url": "https://git.example.com/alice/demo.git",
    "force": true,
    "is_private": false,
    "number_of_failures": 2,
    "created_at": "2026-01-01T00:00:00Z",
    "last_update_at": "",
    "remote_name": null
  }],
  "updated_at": "2026-02-01T00:00:00Z"
}`;

const MIRRORS_LOADED_JSON = `{
  "platform_id": "b7e2c1a0-1111-2222-3333-444455556666",
  "owner": "alice",
  "repo_path": "demo",
  "mirrors": [],
  "source": "action"
}`;

const MCP_STATUS_JSON = `{
  "enabled": true,
  "source": "settings",
  "masked_token": "****a1b2"
}`;

const MCP_TOKEN_GENERATED_JSON = `{
  "token": "mgt_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "masked_token": "****cdef",
  "source": "settings"
}`;

const REPO_TRANSFERRED_JSON = `{
  "platform_id": "b7e2c1a0-1111-2222-3333-444455556666",
  "owner": "alice",
  "name": "demo",
  "new_owner": "acme",
  "new_full_name": "acme/demo"
}`;

// ----- 断言 -----

describe("契约：commands 序列化样例", () => {
  it("PlatformView 样例解析并保留 snake_case 字段", () => {
    const view = JSON.parse(PLATFORM_VIEW_JSON);
    expect(view.platform_type).toBe("gitea");
    expect(view.masked_token).not.toContain("raw");
    expect(Object.keys(view)).toEqual([
      "id",
      "name",
      "username",
      "base_url",
      "web_url",
      "team_prefix",
      "masked_token",
      "has_web_token",
      "platform_type",
    ]);
  });

  it("RepoSummary 样例解析（含 PushMirrorInfo 全字段）", () => {
    const repo = JSON.parse(REPO_SUMMARY_JSON) as RepoSummary;
    expect(repo.private).toBe(true);
    expect(repo.push_mirrors).toHaveLength(1);
    const mirror: PushMirrorInfo = repo.push_mirrors![0];
    expect(mirror.number_of_failures).toBe(2);
    expect(mirror.remote_name).toBeNull();
    expect(mirror.last_update_at).toBe("");
  });

  it("RepoSummary 空 push_mirrors 时字段缺省（skip_serializing_if），前端须防御", () => {
    // 后端 RepoSummary 的 push_mirrors 标注 skip_serializing_if = "Vec::is_empty"：
    // 无镜像仓库的事件/命令载荷不含该字段，消费侧不得直接读 .length。
    const repo = JSON.parse(
      `{"owner":"a","name":"b","path":"b","full_name":"a/b","description":null,"website":null,"private":false,"web_url":null,"updated_at":null}`,
    ) as RepoSummary;
    expect(repo.push_mirrors).toBeUndefined();
    expect((repo.push_mirrors ?? []).length).toBe(0);
  });
});

describe("契约：events 序列化样例", () => {
  it("mirrors-loaded 事件样例解析（source 为 snake_case）", () => {
    const event = JSON.parse(MIRRORS_LOADED_JSON) as MirrorsLoadedEvent;
    expect(event.source).toBe("action");
    expect(event.repo_path).toBe("demo");
  });

  it("repo-transferred 事件样例解析与事件名常量对齐", () => {
    const event = JSON.parse(REPO_TRANSFERRED_JSON) as RepoTransferredEvent;
    expect(event).toEqual({
      platform_id: "b7e2c1a0-1111-2222-3333-444455556666",
      owner: "alice",
      name: "demo",
      new_owner: "acme",
      new_full_name: "acme/demo",
    });
    expect(EVENTS.repoTransferred).toBe("repo-transferred");
  });

  it("仓库迁移 API 调用对应端点与请求体", async () => {
    const originalFetch = globalThis.fetch;
    const calls: { url: string; method: string; body: unknown }[] = [];
    globalThis.fetch = (async (
      input: Parameters<typeof fetch>[0],
      init?: Parameters<typeof fetch>[1],
    ) => {
      calls.push({
        url: String(input),
        method: init?.method ?? "GET",
        body: init?.body ? JSON.parse(String(init.body)) : null,
      });
      return {
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response;
    }) as typeof fetch;
    try {
      await api.transferRepo("alice", "demo", "acme");
      await api.repoTransferring();
    } finally {
      globalThis.fetch = originalFetch;
    }
    expect(calls).toEqual([
      {
        url: "/api/transfer-repo",
        method: "POST",
        body: { owner: "alice", name: "demo", new_owner: "acme" },
      },
      { url: "/api/repo-transferring", method: "GET", body: null },
    ]);
  });
});

describe("契约：MCP 令牌管理", () => {
  it("McpStatus 样例解析（enabled/source/masked_token）", () => {
    const status = JSON.parse(MCP_STATUS_JSON) as McpStatus;
    expect(status.enabled).toBe(true);
    expect(status.source).toBe("settings");
    expect(status.masked_token).toBe("****a1b2");
    expect(Object.keys(status)).toEqual(["enabled", "source", "masked_token"]);
    // 来源枚举与后端 TokenSource::as_str 一致。
    const sources: McpTokenSource[] = ["env", "config", "settings", "none"];
    expect(sources).toContain(status.source);
  });

  it("McpTokenGenerated 样例解析（明文仅本次返回）", () => {
    const generated = JSON.parse(MCP_TOKEN_GENERATED_JSON) as McpTokenGenerated;
    expect(generated.token.startsWith("mgt_")).toBe(true);
    expect(generated.masked_token).toBe("****cdef");
    expect(generated.source).toBe("settings");
    expect(Object.keys(generated)).toEqual(["token", "masked_token", "source"]);
  });

  it("MCP 令牌管理函数调用对应端点与方法", async () => {
    const originalFetch = globalThis.fetch;
    const calls: { url: string; method: string }[] = [];
    globalThis.fetch = (async (
      input: Parameters<typeof fetch>[0],
      init?: Parameters<typeof fetch>[1],
    ) => {
      calls.push({ url: String(input), method: init?.method ?? "GET" });
      return {
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response;
    }) as typeof fetch;
    try {
      await api.getMcpSettings();
      await api.generateMcpToken();
      await api.deleteMcpToken();
    } finally {
      globalThis.fetch = originalFetch;
    }
    expect(calls).toEqual([
      { url: "/api/mcp", method: "GET" },
      { url: "/api/mcp/token", method: "POST" },
      { url: "/api/mcp/token", method: "DELETE" },
    ]);
  });
});
