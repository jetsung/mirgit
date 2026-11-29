import "./top-bar.css";

/**
 * 顶栏：`平台：X` | 刷新 | 瞬时消息。
 * - 选择平台不自动拉取，仅点「刷新」时加载（拉取由父层经命令触发）；
 * - 刷新进行中：按钮禁用（防重复），「进行中」冻结提示由 sticky toast 承担
 *   （同源全屏拦截层，冻结底层交互；结果 toast 到达时顶替）；
 * - 仓库删除进行中时「刷新」禁用（防止晚到的列表覆盖把已删行拉回）；
 * - 瞬时消息超出可用宽度时截断显示，悬停以 title 提示完整内容。
 */
export interface TopBarProps {
  /** 当前选中平台名（未选择时为 null）。 */
  platformName: string | null;
  /** 刷新进行中（禁用刷新按钮；进行中提示由 sticky toast 展示）。 */
  loading: boolean;
  /** 仓库删除进行中（禁用刷新按钮）。 */
  repoDeleting: boolean;
  /** 瞬时消息（截断显示 + 悬停全文）。 */
  message: string | null;
  onRefresh: () => void;
}

export default function TopBar({
  platformName,
  loading,
  repoDeleting,
  message,
  onRefresh,
}: TopBarProps) {
  const refreshDisabled = loading || repoDeleting;
  const refreshHint = repoDeleting ? "仓库删除进行中，完成后可刷新" : undefined;

  return (
    <header className="top-bar">
      <span className="top-platform">平台：{platformName ?? "（未选择）"}</span>
      <button
        type="button"
        className="top-refresh"
        disabled={refreshDisabled}
        title={refreshHint}
        onClick={onRefresh}
      >
        刷新
      </button>
      {message && (
        <span className="top-message" title={message}>
          {message}
        </span>
      )}
    </header>
  );
}
