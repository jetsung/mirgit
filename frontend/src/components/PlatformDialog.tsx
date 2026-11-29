import { useEffect, useState } from "react";
import Modal from "./Modal";
import type { PlatformDraft, PlatformType, PlatformView, ProxyEntry } from "../types";
import { PLATFORM_TYPE_DISPLAY } from "../types";
import { officialUrls } from "../api";
import "./platform-dialog.css";

/**
 * 平台添加/编辑弹窗：
 * - 字段顺序：名称、平台类型、访问地址、API 基址、用户名、团队前缀（仅 Codeup 显示）、
 *   令牌、网页令牌（仅 AtomGit 显示）、代理；
 * - 编辑模式平台类型只读（改类型与既有 URL/令牌冲突，需删除重建）；
 * - 官方地址在类型切换时自动补全（不覆盖用户已输入的自定义地址）；
 * - 背景点击与 Esc 不关闭（Modal 组件语义）；名称唯一由后端校验，失败在窗体内提示并保持打开。
 */
export interface PlatformDialogProps {
  open: boolean;
  /** 编辑的平台（null = 新增模式）。 */
  platform: PlatformView | null;
  proxies: ProxyEntry[];
  onSave: (draft: PlatformDraft) => Promise<void>;
  onCancel: () => void;
}

function draftFrom(platform: PlatformView | null): PlatformDraft {
  return {
    id: platform?.id ?? null,
    name: platform?.name ?? "",
    platform_type: platform?.platform_type ?? "gitea",
    base_url: platform?.base_url ?? "",
    web_url: platform?.web_url ?? "",
    username: platform?.username ?? "",
    team_prefix: platform?.team_prefix ?? "",
    token: "",
    web_token: "",
    proxy_id: platform?.proxy_id ?? null,
    org_map: platform?.org_map ?? [],
  };
}

/**
 * 组织映射文本（每行 `源组织=目标组织`）↔ 规则列表：
 * 非法行（缺 `=`、空段）忽略；保存时整体覆盖。
 */
function parseOrgMapText(text: string): { from: string; to: string }[] {
  const rules: { from: string; to: string }[] = [];
  for (const line of text.split("\n")) {
    const idx = line.indexOf("=");
    if (idx <= 0) continue;
    const from = line.slice(0, idx).trim();
    const to = line.slice(idx + 1).trim();
    if (from === "" || to === "") continue;
    rules.push({ from, to });
  }
  return rules;
}

function orgMapToText(rules: { from: string; to: string }[]): string {
  return rules.map((r) => `${r.from}=${r.to}`).join("\n");
}

export default function PlatformDialog({
  open,
  platform,
  proxies,
  onSave,
  onCancel,
}: PlatformDialogProps) {
  const [draft, setDraft] = useState<PlatformDraft>(() => draftFrom(platform));
  // 组织映射编辑文本（每行 `源组织=目标组织`；保存时解析为规则列表）。
  const [orgMapText, setOrgMapText] = useState(() => orgMapToText(platform?.org_map ?? []));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const editing = platform !== null;

  useEffect(() => {
    if (open) {
      setDraft(draftFrom(platform));
      setOrgMapText(orgMapToText(platform?.org_map ?? []));
      setError(null);
      setSaving(false);
    }
  }, [open, platform]);

  const set = <K extends keyof PlatformDraft>(key: K, value: PlatformDraft[K]) =>
    setDraft((d) => ({ ...d, [key]: value }));

  /** 切换类型时自动补全官方地址：基址为空或仍为官方默认时覆盖，自定义地址不覆盖。 */
  const changeType = async (t: PlatformType) => {
    set("platform_type", t);
    try {
      const urls = await officialUrls(t);
      const curApi = draft.base_url.trim();
      if (urls.api && (curApi === "" || isKnownOfficial(curApi))) {
        set("base_url", urls.api);
      }
      const curWeb = draft.web_url.trim();
      if (
        urls.web &&
        (curWeb === "" || curWeb === "https://github.com" || curWeb === "https://atomgit.com")
      ) {
        set("web_url", urls.web);
      }
    } catch {
      // 自动补全失败不阻塞：用户可手填。
    }
  };

  const submit = async () => {
    setSaving(true);
    setError(null);
    try {
      // 组织映射：多行文本解析为规则列表（非法行忽略），整体覆盖保存。
      await onSave({ ...draft, org_map: parseOrgMapText(orgMapText) });
      // 成功由父层关闭窗体；失败保持打开并显示错误。
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal open={open} title={editing ? "编辑平台" : "添加平台"} width={420}>
      <div className="platform-dialog">
        <label className="pd-field">
          <span className="pd-name">名称</span>
          <input
            type="text"
            value={draft.name}
            onChange={(e) => set("name", e.target.value)}
          />
        </label>

        <label className="pd-field">
          <span className="pd-name">平台类型</span>
          {editing ? (
            // 编辑模式类型只读。
            <span className="pd-readonly">
              {PLATFORM_TYPE_DISPLAY[draft.platform_type]}
            </span>
          ) : (
            <select
              value={draft.platform_type}
              onChange={(e) => changeType(e.target.value as PlatformType)}
            >
              {(Object.keys(PLATFORM_TYPE_DISPLAY) as PlatformType[]).map((t) => (
                <option key={t} value={t}>
                  {PLATFORM_TYPE_DISPLAY[t]}
                </option>
              ))}
            </select>
          )}
        </label>

        <label className="pd-field">
          <span className="pd-name">访问地址</span>
          <input
            type="text"
            value={draft.web_url}
            placeholder="https://git.example.com"
            onChange={(e) => set("web_url", e.target.value)}
          />
        </label>

        <label className="pd-field">
          <span className="pd-name">API 基址</span>
          <input
            type="text"
            value={draft.base_url}
            placeholder="https://git.example.com/api/v1"
            onChange={(e) => set("base_url", e.target.value)}
          />
        </label>

        <label className="pd-field">
          <span className="pd-name">用户名</span>
          <input
            type="text"
            value={draft.username}
            placeholder="用于 https://username:token@host 克隆凭据，可留空"
            onChange={(e) => set("username", e.target.value)}
          />
        </label>

        {draft.platform_type === "codeup" && (
          <label className="pd-field">
            <span className="pd-name">团队前缀</span>
            <input
              type="text"
              value={draft.team_prefix}
              placeholder="镜像/建仓路径前缀，例：jetsung"
              onChange={(e) => set("team_prefix", e.target.value)}
            />
          </label>
        )}

        <label className="pd-field">
          <span className="pd-name">组织映射（源组织=目标组织，每行一条）</span>
          <textarea
            className="pd-orgmap"
            rows={3}
            value={orgMapText}
            placeholder={"例：idev=idevsig\n批量镜像目标路径的组织段按此替换"}
            onChange={(e) => setOrgMapText(e.target.value)}
          />
        </label>

        <label className="pd-field">
          <span className="pd-name">令牌</span>
          <input
            type="password"
            value={draft.token}
            placeholder={editing ? "留空表示沿用原令牌" : ""}
            onChange={(e) => set("token", e.target.value)}
          />
        </label>

        {draft.platform_type === "atomgit" && (
          <label className="pd-field">
            <span className="pd-name">网页令牌</span>
            <input
              type="password"
              value={draft.web_token}
              placeholder="网页端内部 API 的登录态；F12 从 web-api 请求头复制"
              onChange={(e) => set("web_token", e.target.value)}
            />
          </label>
        )}

        <label className="pd-field">
          <span className="pd-name">代理</span>
          <select
            value={draft.proxy_id ?? ""}
            onChange={(e) => set("proxy_id", e.target.value || null)}
          >
            <option value="">直连</option>
            {proxies.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
        </label>

        {error && <div className="pd-error">⚠ {error}</div>}

        <div className="pd-actions">
          <button type="button" disabled={saving} onClick={submit}>
            保存
          </button>
          <button type="button" onClick={onCancel}>
            取消
          </button>
        </div>
      </div>
    </Modal>
  );
}

/** 与后端 logic::official_api_base 的官方地址集一致（前端快速判定）。 */
const OFFICIAL_BASES = new Set([
  "https://api.github.com",
  "https://api.atomgit.com/api/v5",
  "https://api.cnb.cool",
  "https://openapi-rdc.aliyuncs.com",
]);

function isKnownOfficial(base: string): boolean {
  return OFFICIAL_BASES.has(base.trim().replace(/\/+$/, ""));
}
