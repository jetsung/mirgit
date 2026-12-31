import { describe, expect, it } from "vitest";
import {
  applySelectAll,
  compareRepos,
  computeSelectAllState,
  DEFAULT_REPO_SORT,
  repoMatchesSearch,
  sortRepos,
  toggleRepoSort,
  type RepoSortColumn,
} from "./repo-filter";
import type { RepoSummary } from "../types";

function repo(
  full_name: string,
  desc: string | null,
  priv: boolean,
  updated: string | null,
): RepoSummary {
  return {
    owner: full_name.split("/")[0] ?? "",
    name: full_name.split("/").pop() ?? "",
    path: "",
    full_name,
    description: desc,
    website: null,
    private: priv,
    web_url: null,
    push_mirrors: [],
    updated_at: updated,
  };
}

const r1 = repo("jetsung/mirrord", "多平台镜像管理器", false, null);
const r2 = repo("acme/secret-vault", null, true, null);

describe("搜索过滤", () => {
  it("空查询全匹配", () => {
    expect(repoMatchesSearch(r1, "")).toBe(true);
    expect(repoMatchesSearch(r2, "   ")).toBe(true);
  });

  it("路径命中（大小写不敏感）", () => {
    expect(repoMatchesSearch(r1, "MiRrOrD")).toBe(true);
    expect(repoMatchesSearch(r1, "jetsung")).toBe(true);
    expect(repoMatchesSearch(r2, "MiRrOrD")).toBe(false);
  });

  it("描述命中（大小写不敏感）", () => {
    expect(repoMatchesSearch(r1, "镜像")).toBe(true);
    expect(repoMatchesSearch(r2, "镜像")).toBe(false);
  });

  it("可见性：中文关键词（公开/私有/公/私）", () => {
    expect(repoMatchesSearch(r1, "公开")).toBe(true);
    expect(repoMatchesSearch(r1, "公")).toBe(true);
    expect(repoMatchesSearch(r1, "私有")).toBe(false);
    expect(repoMatchesSearch(r2, "私有")).toBe(true);
    expect(repoMatchesSearch(r2, "私")).toBe(true);
    expect(repoMatchesSearch(r2, "公开")).toBe(false);
  });

  it("可见性：英文关键词（public/private，大小写不敏感）", () => {
    expect(repoMatchesSearch(r1, "PUBLIC")).toBe(true);
    expect(repoMatchesSearch(r1, "private")).toBe(false);
    expect(repoMatchesSearch(r2, "PRIVATE")).toBe(true);
    expect(repoMatchesSearch(r2, "Public")).toBe(false);
  });
});

describe("单列排序", () => {
  const alpha = repo("team/alpha", "Alpha 描述", false, "2026-01-01T00:00:00Z");
  const beta = repo("team/Beta", "beta 描述", true, "2026-02-01T00:00:00Z");
  const nodesc = repo("team/nodesc", null, false, "2026-03-01T00:00:00Z");
  const blankdesc = repo("team/blankdesc", "   ", true, null);

  it("路径升序与降序（稳定排序）", () => {
    const asc = sortRepos([beta, alpha], "path", true);
    expect(asc.map((r) => r.full_name)).toEqual(["team/alpha", "team/Beta"]);
    const desc = sortRepos([beta, alpha], "path", false);
    expect(desc.map((r) => r.full_name)).toEqual(["team/Beta", "team/alpha"]);
  });

  it("描述缺失值（None/空白串）在升序与降序下均排末尾", () => {
    const asc = sortRepos([nodesc, beta, blankdesc, alpha], "description", true);
    expect(asc[0].full_name).toBe("team/alpha");
    expect(asc[1].full_name).toBe("team/Beta");
    expect(["team/nodesc", "team/blankdesc"]).toContain(asc[2].full_name);
    expect(["team/nodesc", "team/blankdesc"]).toContain(asc[3].full_name);
    const desc = sortRepos([nodesc, beta, blankdesc, alpha], "description", false);
    expect(desc[0].full_name).toBe("team/Beta");
    expect(desc[1].full_name).toBe("team/alpha");
    expect(["team/nodesc", "team/blankdesc"]).toContain(desc[2].full_name);
    expect(["team/nodesc", "team/blankdesc"]).toContain(desc[3].full_name);
  });

  it("更新时间缺失值恒排末尾", () => {
    const asc = sortRepos([blankdesc, beta, alpha], "updated", true);
    expect(asc.map((r) => r.full_name)).toEqual([
      "team/alpha",
      "team/Beta",
      "team/blankdesc",
    ]);
    const desc = sortRepos([blankdesc, beta, alpha], "updated", false);
    expect(desc.map((r) => r.full_name)).toEqual([
      "team/Beta",
      "team/alpha",
      "team/blankdesc",
    ]);
  });

  it("可见性：升序公开在前，降序私有在前", () => {
    const asc = sortRepos([beta, alpha], "visibility", true);
    expect(asc.map((r) => r.full_name)).toEqual(["team/alpha", "team/Beta"]);
    const desc = sortRepos([beta, alpha], "visibility", false);
    expect(desc.map((r) => r.full_name)).toEqual(["team/Beta", "team/alpha"]);
  });

  it("默认排序为最后更新倒序（最近更新优先，缺失值排末尾）", () => {
    expect(DEFAULT_REPO_SORT).toEqual({ column: "updated", ascending: false });
    const list = sortRepos(
      [alpha, blankdesc, beta],
      DEFAULT_REPO_SORT.column,
      DEFAULT_REPO_SORT.ascending,
    );
    expect(list.map((r) => r.full_name)).toEqual([
      "team/Beta",
      "team/alpha",
      "team/blankdesc",
    ]);
  });

  it("compareRepos 对相等键返回 0（稳定排序前提）", () => {
    const a = repo("team/x", null, false, null);
    const b = repo("team/x", null, false, null);
    expect(compareRepos(a, b, "path", true)).toBe(0);
  });
});

describe("表头全选（三态派生与切换）", () => {
  const a = "team/alpha";
  const b = "team/beta";
  const c = "team/gamma";
  const visibleAB = [a, b];

  it("三态判定：全勾 / 部分 / 无勾", () => {
    expect(computeSelectAllState(visibleAB, {})).toBe("none");
    expect(computeSelectAllState(visibleAB, { [a]: true })).toBe("some");
    expect(computeSelectAllState(visibleAB, { [a]: true, [b]: true })).toBe("all");
  });

  it("三态判定：空可见列表恒为 none，不可见勾选不影响", () => {
    expect(computeSelectAllState([], { [a]: true })).toBe("none");
    expect(computeSelectAllState([a], { [a]: true, [b]: true })).toBe("all");
  });

  it("全选只勾选可见行（过滤作用域）", () => {
    const next = applySelectAll(visibleAB, { [c]: true }, true);
    expect(next).toEqual({ [a]: true, [b]: true, [c]: true });
    expect(computeSelectAllState(visibleAB, next)).toBe("all");
  });

  it("取消全选仅清除可见行，保留不可见勾选", () => {
    const next = applySelectAll(visibleAB, { [a]: true, [b]: true, [c]: true }, false);
    expect(next).toEqual({ [c]: true });
  });

  it("空可见列表切换无效果", () => {
    const checked = { [a]: true };
    expect(applySelectAll([], checked, true)).toEqual(checked);
    expect(applySelectAll([], checked, false)).toEqual(checked);
  });
});

describe("排序状态切换（三态循环）", () => {
  const col: RepoSortColumn = "path";

  it("非默认列：升序 → 降序 → 默认（最后更新倒序）", () => {
    expect(toggleRepoSort(null, col)).toEqual({ column: col, ascending: true });
    expect(toggleRepoSort({ column: col, ascending: true }, col)).toEqual({
      column: col,
      ascending: false,
    });
    expect(toggleRepoSort({ column: col, ascending: false }, col)).toEqual(
      DEFAULT_REPO_SORT,
    );
  });

  it("最后更新列从默认倒序点击：正序 → 回到倒序", () => {
    const asc = toggleRepoSort(DEFAULT_REPO_SORT, "updated");
    expect(asc).toEqual({ column: "updated", ascending: true });
    expect(toggleRepoSort(asc, "updated")).toEqual(DEFAULT_REPO_SORT);
  });

  it("点击其他列直接切到该列升序", () => {
    expect(
      toggleRepoSort({ column: col, ascending: false }, "description"),
    ).toEqual({ column: "description", ascending: true });
  });
});
