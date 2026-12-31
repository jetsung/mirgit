/**
 * 仓库搜索过滤与单列排序（与 Rust `logic.rs` 的语义一一对应，前端执行）：
 * - 搜索：大小写不敏感；路径/描述/可见性（公开|私有、public|private、公|私）OR 匹配；
 * - 排序：单列三态（升序 → 降序 → 恢复默认）；描述与更新时间缺失值恒排末尾；稳定排序。
 */
import type { RepoSummary } from "../types";

export type RepoSortColumn = "path" | "description" | "visibility" | "updated";

export interface RepoSortState {
  column: RepoSortColumn;
  ascending: boolean;
}

/** 默认排序：最后更新倒序（最近更新优先）。 */
export const DEFAULT_REPO_SORT: RepoSortState = {
  column: "updated",
  ascending: false,
};

/** 判定仓库是否匹配搜索查询词（空查询全匹配）。 */
export function repoMatchesSearch(repo: RepoSummary, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q === "") return true;
  const pathHit = repo.full_name.toLowerCase().includes(q);
  const descHit = (repo.description ?? "").toLowerCase().includes(q);
  const visHit = repo.private
    ? q.includes("私有") || q.includes("private") || q === "私"
    : q.includes("公开") || q.includes("public") || q === "公";
  return pathHit || descHit || visHit;
}

function strIsNonEmpty(s: string | null): boolean {
  return s !== null && s.trim() !== "";
}

/** 仓库比较逻辑：缺失值恒排末尾（升降序一致），其余按方向排序。 */
export function compareRepos(
  a: RepoSummary,
  b: RepoSummary,
  column: RepoSortColumn,
  ascending: boolean,
): number {
  const dir = ascending ? 1 : -1;
  switch (column) {
    case "path": {
      const aLower = a.full_name.toLowerCase();
      const bLower = b.full_name.toLowerCase();
      return (aLower.localeCompare(bLower) || a.full_name.localeCompare(b.full_name)) * dir;
    }
    case "description": {
      const aHas = strIsNonEmpty(a.description);
      const bHas = strIsNonEmpty(b.description);
      if (!aHas && !bHas) return 0;
      if (aHas !== bHas) return aHas ? -1 : 1; // 缺失值恒末尾
      const aDesc = (a.description ?? "").trim();
      const bDesc = (b.description ?? "").trim();
      return (
        (aDesc.toLowerCase().localeCompare(bDesc.toLowerCase()) ||
          aDesc.localeCompare(bDesc)) * dir
      );
    }
    case "visibility":
      return (Number(a.private) - Number(b.private)) * dir;
    case "updated": {
      const aHas = strIsNonEmpty(a.updated_at);
      const bHas = strIsNonEmpty(b.updated_at);
      if (!aHas && !bHas) return 0;
      if (aHas !== bHas) return aHas ? -1 : 1; // 缺失值恒末尾
      const aUp = (a.updated_at ?? "").trim();
      const bUp = (b.updated_at ?? "").trim();
      return aUp.localeCompare(bUp) * dir;
    }
  }
}

/** 稳定排序（Array.prototype.sort 在现代引擎为稳定排序）。 */
export function sortRepos(
  repos: RepoSummary[],
  column: RepoSortColumn | null,
  ascending: boolean,
): RepoSummary[] {
  if (!column) return [...repos];
  return [...repos].sort((a, b) => compareRepos(a, b, column, ascending));
}

/** 点击列标题切换排序状态：升序 → 降序 → 恢复默认（最后更新倒序），三态循环；
 * 默认列（最后更新）在降序时再次点击切回升序。 */
export function toggleRepoSort(
  current: RepoSortState | null,
  clicked: RepoSortColumn,
): RepoSortState {
  if (current && current.column === clicked) {
    if (current.ascending) return { column: clicked, ascending: false };
    if (clicked === DEFAULT_REPO_SORT.column) {
      return { column: clicked, ascending: true };
    }
    return { ...DEFAULT_REPO_SORT };
  }
  return { column: clicked, ascending: true };
}

/** 全选框三态：全勾 / 部分勾选 / 无勾选。 */
export type SelectAllState = "all" | "some" | "none";

/**
 * 全选框状态派生（纯函数）：只统计当前可见行的勾选情况——
 * 可见行全部勾选为 "all"，部分为 "some"，否则（含空列表）为 "none"。
 * 不可见行的勾选不参与判定（过滤缩小可见范围后可呈 "all"）。
 */
export function computeSelectAllState(
  visible: string[],
  checked: Record<string, boolean>,
): SelectAllState {
  if (visible.length === 0) return "none";
  const count = visible.reduce(
    (n, name) => n + (checked[name] === true ? 1 : 0),
    0,
  );
  if (count === 0) return "none";
  return count === visible.length ? "all" : "some";
}

/**
 * 全选切换（纯函数）：select=true 把全部可见行置为勾选；
 * select=false 仅移除可见行的键（保留不可见行的既有勾选）。
 * 空可见列表返回原映射（无效果）。
 */
export function applySelectAll(
  visible: string[],
  checked: Record<string, boolean>,
  select: boolean,
): Record<string, boolean> {
  const next = { ...checked };
  if (visible.length === 0) return next;
  if (select) {
    for (const name of visible) next[name] = true;
    return next;
  }
  for (const name of visible) delete next[name];
  return next;
}

/**
 * 仓库列表勾选的 Shift 圈定（纯函数，与测试样例对齐）：
 * 有起点时把起点到当前行（含两端、按当前可见行序）的全部仓库置为勾选（只追加不取消）；
 * 无起点时仅当前行。返回新的勾选映射（键为 full_name）。
 */
export function applyCheckRange(
  visible: string[],
  anchorIndex: number | null,
  index: number,
  prev: Record<string, boolean>,
): Record<string, boolean> {
  const anchor = anchorIndex ?? index;
  const [from, to] = anchor <= index ? [anchor, index] : [index, anchor];
  const next = { ...prev };
  for (let i = from; i <= to; i++) {
    const name = visible[i];
    if (name) next[name] = true;
  }
  return next;
}
