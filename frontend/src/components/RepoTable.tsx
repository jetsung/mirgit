import { useEffect, useRef } from "react";
import type { RepoSummary } from "../types";
import { truncate_chars } from "../utils/display";
import "./repo-table.css";

/**
 * 中央仓库表：四列（仓库 / 描述 / 可见性 / 最后更新），列标题加粗且固定（滚动不随内容移动）。
 * - 「仓库」列按内容增长但最小 220px，窗口收窄时由「描述」列吸收缩减；
 * - 「最后更新」列单行完整显示不折行；
 * - 描述默认截断 30 字符（... 结尾）+ 悬停 tooltip 显示完整内容；
 *   窗口最大化时不截断、完整显示并自动折行。
 */
export interface RepoTableProps {
  repos: RepoSummary[];
  /** 当前是否处于窗口最大化（true：描述完整显示并折行）。 */
  maximized: boolean;
  selectedFullName: string | null;
  onSelectRepo: (repo: RepoSummary) => void;
  /** 仓库名单元格右键菜单。 */
  onRepoContextMenu: (repo: RepoSummary, anchor: HTMLElement) => void;
  /** 勾选集（批量操作；按 full_name 键控）。 */
  checkedSet: Record<string, boolean>;
  /** 切换勾选：普通单击翻转该行；Shift+单击由父层圈定起点到当前行的范围。 */
  onToggleCheck: (repo: RepoSummary, shiftKey: boolean) => void;
  /** 表头全选框三态（由父层从过滤后可见列表派生）。 */
  selectAll: "all" | "some" | "none";
  /** 点击表头全选框：全选/半选态取消可见行勾选，未选态勾选全部可见行。 */
  onToggleSelectAll: () => void;
  /** 仓库名单元格内容（供上层叠加悬停卡片等交互；缺省渲染全名）。 */
  renderNameCell?: (repo: RepoSummary) => React.ReactNode;
  /** 列头点击排序（可选；不传则列头不可点击）。 */
  onSortClick?: (column: RepoSortColumnKey) => void;
  /** 当前排序状态（列头指示符 ▲/▼）。 */
  sortState?: { column: RepoSortColumnKey; ascending: boolean } | null;
}

/** 可排序列的键（与 utils/repo-filter 的 RepoSortColumn 一致）。 */
export type RepoSortColumnKey = "path" | "description" | "visibility" | "updated";

const SORT_KEYS: Record<RepoSortColumnKey, string> = {
  path: "仓库",
  description: "描述",
  visibility: "可见性",
  updated: "最后更新",
};

export default function RepoTable({
  repos,
  maximized,
  selectedFullName,
  onSelectRepo,
  onRepoContextMenu,
  checkedSet,
  onToggleCheck,
  selectAll,
  onToggleSelectAll,
  renderNameCell,
  onSortClick,
  sortState,
}: RepoTableProps) {
  const sortIndicator = (key: RepoSortColumnKey) =>
    sortState?.column === key ? (sortState.ascending ? " ▲" : " ▼") : "";
  // 点击时刻的 Shift 按下状态（click 记录 → onChange 消费，同 MirrorTab 勾选模式）。
  const shiftRef = useRef(false);
  // indeterminate 不是 HTML 属性，React JSX 不认，需直接同步 DOM 节点。
  const selectAllRef = useRef<HTMLInputElement | null>(null);
  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = selectAll === "some";
    }
  }, [selectAll]);

  const headerCell = (key: RepoSortColumnKey, className: string) => (
    <th
      className={`${className}${onSortClick ? " sortable" : ""}`}
      onClick={onSortClick ? () => onSortClick(key) : undefined}
    >
      {SORT_KEYS[key]}
      {sortIndicator(key)}
    </th>
  );

  return (
    <div className="repo-table-wrap">
      <table className="repo-table">
        <thead className="repo-table-head">
          <tr>
            <th className="col-check">
              <input
                ref={(el) => {
                  if (el) el.indeterminate = selectAll === "some";
                }}
                type="checkbox"
                checked={selectAll === "all"}
                aria-label="全选"
                onChange={onToggleSelectAll}
              />
            </th>
            {headerCell("path", "col-repo")}
            {headerCell("description", "col-desc")}
            {headerCell("visibility", "col-visibility")}
            {headerCell("updated", "col-updated")}
          </tr>
        </thead>
        <tbody>
          {repos.length === 0 && (
            <tr>
              <td colSpan={5} className="repo-table-empty">
                没有匹配的仓库
              </td>
            </tr>
          )}
          {repos.map((repo) => (
            <tr
              key={repo.full_name}
              className={
                "repo-row" +
                (repo.full_name === selectedFullName ? " selected" : "")
              }
            >
              <td className="col-check">
                <input
                  type="checkbox"
                  checked={checkedSet[repo.full_name] === true}
                  aria-label={`勾选 ${repo.full_name}`}
                  onClick={(e) => {
                    shiftRef.current = e.shiftKey;
                  }}
                  onChange={() => onToggleCheck(repo, shiftRef.current)}
                />
              </td>
              <td className="col-repo">
                <button
                  type="button"
                  className="repo-name"
                  onClick={() => onSelectRepo(repo)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    onRepoContextMenu(repo, e.currentTarget);
                  }}
                >
                  {renderNameCell ? renderNameCell(repo) : repo.full_name}
                </button>
              </td>
              <td className="col-desc">
                <span
                  className={maximized ? "desc-full" : "desc-truncated"}
                  title={repo.description ?? undefined}
                >
                  {maximized
                    ? (repo.description ?? "")
                    : truncate_chars(repo.description ?? "", 30)}
                </span>
              </td>
              <td className="col-visibility">
                <span className={repo.private ? "vis-private" : "vis-public"}>
                  {repo.private ? "私有" : "公开"}
                </span>
              </td>
              <td className="col-updated">{repo.updated_at ?? "—"}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
