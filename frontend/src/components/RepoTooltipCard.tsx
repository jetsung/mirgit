import type { PlatformType, RepoSummary } from "../types";
import "./repo-tooltip-card.css";

/**
 * 仓库名单元格的悬停结构化详情卡片（类似 HTML title 但内容结构化）：
 * 加粗仓库全名、可见性、完整描述（可折行）、主页、网页地址、更新时间，
 * 分隔线下方推送镜像区块：镜像地址剥除凭据（绝不暴露裸令牌）、
 * 强制状态与失败计数（失败 > 0 用警示色）；无镜像或源平台不支持时弱化提示。
 * 卡片限宽 420px，移开鼠标自动隐藏（显隐由父层 onMouseEnter/Leave 控制）。
 */
export interface RepoTooltipCardProps {
  repo: RepoSummary;
  /** 源平台是否支持推送镜像（不支持时展示弱化提示）。 */
  supportsMirror: boolean;
  /** 源平台网页仓库地址（可选）。 */
  webUrl?: string | null;
}

/** 剥除镜像 URL 中的 `user:token@` 凭据段（与 Rust logic::sanitize_mirror_url 一致）。 */
export function sanitizeMirrorUrl(url: string): string {
  const m = url.match(/^([a-z][a-z0-9+.-]*:\/\/)([^@/]*)@(.*)$/);
  return m ? `${m[1]}${m[3]}` : url;
}

function Field({ name, value }: { name: string; value: string }) {
  return (
    <div className="tip-field">
      <span className="tip-name">{name}：</span>
      <span className="tip-value">{value}</span>
    </div>
  );
}

export default function RepoTooltipCard({
  repo,
  supportsMirror,
  webUrl,
}: RepoTooltipCardProps) {
  // 后端 push_mirrors 空时不序列化（skip_serializing_if），前端须防御 undefined。
  const mirrors = repo.push_mirrors ?? [];
  const mirrorCount = mirrors.length;
  return (
    <div className="repo-tooltip-card">
      <div className="tip-head">
        <span className="tip-fullname">{repo.full_name}</span>
        <span className="tip-visibility">[{repo.private ? "私有" : "公开"}]</span>
      </div>
      <Field name="描述" value={repo.description ?? "（无描述）"} />
      {repo.website && repo.website.trim() !== "" && (
        <Field name="主页" value={repo.website.trim()} />
      )}
      {webUrl && webUrl.trim() !== "" && <Field name="网址" value={webUrl.trim()} />}
      <Field name="更新" value={repo.updated_at ?? "—"} />
      <hr className="tip-separator" />
      <div className="tip-mirror-head">推送镜像 ({mirrorCount})</div>
      {!supportsMirror ? (
        <div className="tip-weak">当前平台不支持推送镜像配置</div>
      ) : mirrorCount === 0 ? (
        <div className="tip-weak">暂无配置的推送镜像</div>
      ) : (
        <ul className="tip-mirror-list">
          {mirrors.map((m, i) => (
            <li key={i} className="tip-mirror-item">
              <span className="tip-mirror-url">{sanitizeMirrorUrl(m.url)}</span>
              {m.force && <span className="tip-mirror-force">强制</span>}
              {m.number_of_failures > 0 && (
                <span className="tip-mirror-failures">
                  失败: {m.number_of_failures}
                </span>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** 平台类型是否支持推送镜像（与 Rust providers::supports_push_mirrors 对齐）。 */
export function supportsPushMirrors(pt: PlatformType): boolean {
  return pt === "gitea" || pt === "forgejo" || pt === "atomgit" || pt === "gitlab";
}
