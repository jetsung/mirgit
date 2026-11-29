import { useMemo, useState } from "react";
import type { PlatformView, PushMirrorInfo } from "../types";
import { PLATFORM_TYPE_DISPLAY } from "../types";
import {
  defaultMirrorTargetPath,
  existingMirrorTargetPath,
  mirrorOwnedByPlatform,
  normalizeCodeupTargetPath,
  parseMirrorTarget,
} from "../utils/mirror-path";
import "./mirror-tab.css";

/**
 * 「仓库镜像」标签：
 * - 推送镜像列表：地址 / 强制 / 失败 三列，占位态高度恒定（表头 + 两行），
 *   点「刷新」前后弹窗高度不变；
 * - 目标平台表格：平台 / 平台类型 / 目标仓库（输入）/ 添加·移除 / 访问 / 创建 六列，
 *   表头只写前三列（动作列留空占位）；列宽恒定 + 裁剪，长文本悬停 title 显示全文；
 * - 数据源为全量平台（排除源平台自身）；
 * - 行内即时增删：语义前景色（添加=强调色、移除=警示色），禁用态不保留强调色；
 *   镜像列表未加载/加载中、单仓镜像满 5 条时「添加」禁用（「移除」仍可用）；
 * - 目标平台用户名为空时点击「添加」仅提示补填、不发请求（由父层拦截并提示）。
 */
export const MIRROR_TOTAL_LIMIT = 5;

/** 破坏性动作（镜像「移除」）的前景色：复用既有错误提示色。 */
export const MIRROR_REMOVE_COLOR = "rgb(200, 60, 20)";

export interface MirrorTabProps {
  /** 推送镜像列表（null = 未加载）。 */
  mirrors: PushMirrorInfo[] | null;
  loading: boolean;
  /** 单条增删/建仓执行中（锁定整个弹窗由父层负责；此处控制按钮禁用）。 */
  applying: boolean;
  platforms: PlatformView[];
  sourcePlatformId: string;
  /** 源仓库归属（owner，跟随转移）。 */
  sourceOwner: string;
  /** 源仓库路径段（AtomGit path 优先，等价 name）。 */
  sourcePath: string;
  onRefresh: () => void;
  onAdd: (target: PlatformView, path: string) => void;
  onRemove: (target: PlatformView, mirrorRef: string) => void;
  /** 「创建」：先异步检测存在性（父层经事件回推确认窗）。 */
  onCreate: (target: PlatformView, path: string) => void;
  onVisit: (url: string) => void;
}

/** 已加载镜像在目标平台上的记录（「移除」用 ref 与禁用判定）。
 *  主机一致即认领：已存在的镜像无论目标路径如何改过都必须在本行显示并可移除。 */
function matchRef(
  mirrors: PushMirrorInfo[],
  target: PlatformView,
  sourceOwner: string,
  sourcePath: string,
): string | null {
  void sourceOwner;
  void sourcePath;
  for (const m of mirrors) {
    const parsed = parseMirrorTarget(m.url);
    if (!parsed) continue;
    const [host] = parsed;
    if (mirrorOwnedByPlatform(target, host)) {
      return m.remote_name && m.remote_name !== "" ? m.remote_name : String(m.id);
    }
  }
  return null;
}

export default function MirrorTab({
  mirrors,
  loading,
  applying,
  platforms,
  sourcePlatformId,
  sourceOwner,
  sourcePath,
  onRefresh,
  onAdd,
  onRemove,
  onCreate,
  onVisit,
}: MirrorTabProps) {
  // 目标行路径草稿（每行独立可编辑；初值按平台推导并跟随源仓库归属）。
  const [targetPaths, setTargetPaths] = useState<Record<string, string>>({});
  // 用户名缺失等前置拦截提示（仅提示，不发请求）。
  const [hint, setHint] = useState<string | null>(null);
  const targets = platforms.filter((p) => p.id !== sourcePlatformId);
  const loaded = mirrors !== null && !loading;

  const targetsWithPath = useMemo(
    () =>
      targets.map((p) => {
        // 初值优先级：用户编辑草稿 > 已添加镜像的实际路径（从镜像 URL 提取，
        // 剥域名与 .git）> 按规则推导的初值。
        const existing = mirrors ? existingMirrorTargetPath(mirrors, p, sourceOwner, sourcePath) : null;
        const initial = existing ?? defaultMirrorTargetPath(p, sourceOwner, sourcePath);
        const path = targetPaths[p.id] ?? initial;
        const ref = mirrors ? matchRef(mirrors, p, sourceOwner, sourcePath) : null;
        return { platform: p, path, ref };
      }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [platforms, sourcePlatformId, sourceOwner, sourcePath, mirrors, targetPaths],
  );

  const setPath = (id: string, value: string) =>
    setTargetPaths((prev) => ({ ...prev, [id]: value }));

  return (
    <div className="mirror-tab">
      {/* 镜像列表：三列固定表头（地址 / 强制 / 失败），无「创建时间」。 */}
      <div className="mt-toolbar">
        <span className="mt-section-title">推送镜像</span>
        <button type="button" onClick={onRefresh} disabled={applying}>
          刷新
        </button>
      </div>
      {/* 占位高度恒定：未加载 / 加载中 / 空态一律表头 + 两行高度。 */}
      <div className="mt-mirror-list">
        {loading ? (
          <div className="mt-placeholder">加载中…</div>
        ) : mirrors === null ? (
          <div className="mt-placeholder">尚未加载，点击「刷新」拉取推送镜像列表</div>
        ) : mirrors.length === 0 ? (
          <div className="mt-placeholder">暂无推送镜像</div>
        ) : (
          <table className="mt-table mt-mirror-table">
            <thead>
              <tr>
                <th className="mt-col-url">地址</th>
                <th className="mt-col-fixed">强制</th>
                <th className="mt-col-fixed">失败</th>
              </tr>
            </thead>
            <tbody>
              {mirrors.map((m, i) => (
                <tr key={i}>
                  <td className="mt-col-url">
                    <span className="mt-clip" title={m.url}>
                      {m.url}
                    </span>
                  </td>
                  <td className="mt-col-fixed">{m.force ? "是" : "否"}</td>
                  <td
                    className={"mt-col-fixed" + (m.number_of_failures > 0 ? " mt-failures" : "")}
                  >
                    {m.number_of_failures}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      {/* 目标平台表格：六列，表头只写前三列（动作列留空占位）。
          外层滚动容器固定高度，标题与 sticky 表头不随行滚动。 */}
      <div className="mt-section-title mt-target-title">目标平台</div>
      <div className="mt-target-scroll">
      <table className="mt-table mt-target-table">
        <thead>
          <tr>
            <th className="mt-col-platform">平台</th>
            <th className="mt-col-type">平台类型</th>
            <th>目标仓库</th>
            {/* 添加·移除 / 访问 / 创建 三列动作列留空占位。 */}
            <th className="mt-col-action" aria-hidden="true" />
            <th className="mt-col-action" aria-hidden="true" />
            <th className="mt-col-action" aria-hidden="true" />
          </tr>
        </thead>
        <tbody>
          {targetsWithPath.map(({ platform: p, path, ref }) => {
            // 输入框未获焦点时自动补正 Codeup 团队前缀（焦点中不覆盖用户手敲）。
            const shownPath =
              p.platform_type === "codeup"
                ? normalizeCodeupTargetPath(p, path, p.username)
                : path;
            const isMatch = ref !== null;
            // 禁用规则：未加载/加载中 或 执行中 → 全部禁用；
            // 「添加」另受单仓 5 条上限约束（移除仍可用）。
            const actionDisabled = !loaded || applying;
            const addDisabled =
              actionDisabled ||
              (mirrors !== null && mirrors.length >= MIRROR_TOTAL_LIMIT && !isMatch);
            return (
              <tr key={p.id}>
                <td className="mt-col-platform">
                  <span className="mt-clip" title={p.name}>
                    {p.name}
                  </span>
                </td>
                <td className="mt-col-type">
                  <strong>{PLATFORM_TYPE_DISPLAY[p.platform_type]}</strong>
                </td>
                <td>
                  <input
                    type="text"
                    className="mt-path-input"
                    value={shownPath}
                    title={shownPath}
                    onChange={(e) => setPath(p.id, e.target.value)}
                    disabled={!loaded || applying}
                  />
                </td>
                <td className="mt-col-action">
                  {isMatch ? (
                    <button
                      type="button"
                      className="mt-remove"
                      style={actionDisabled ? undefined : { color: MIRROR_REMOVE_COLOR }}
                      disabled={actionDisabled}
                      onClick={() => onRemove(p, ref!)}
                    >
                      移除
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="mt-add"
                      disabled={addDisabled}
                      onClick={() => {
                        // 目标平台用户名缺失：仅提示补填，不发任何创建请求。
                        if (p.username.trim() === "") {
                          setHint(
                            `目标平台「${p.name}」未填写用户名，镜像推送将无法鉴权，请在「编辑平台」补填`,
                          );
                          return;
                        }
                        setHint(null);
                        onAdd(p, shownPath);
                      }}
                    >
                      添加
                    </button>
                  )}
                </td>
                <td className="mt-col-action">
                  {p.web_url && (
                    <button
                      type="button"
                      onClick={() =>
                        onVisit(`${p.web_url.replace(/\/+$/, "")}/${shownPath}`)
                      }
                    >
                      访问
                    </button>
                  )}
                </td>
                <td className="mt-col-action">
                  <button
                    type="button"
                    disabled={!loaded || applying}
                    onClick={() => onCreate(p, shownPath)}
                  >
                    创建
                  </button>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      </div>

      {hint && <div className="mt-hint">⚠ {hint}</div>}
    </div>
  );
}
