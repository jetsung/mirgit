/**
 * 弹窗集合（纯原生 DOM + 事件委托，无框架）：
 * 平台添加/编辑、平台删除确认、全局设置、创建目标仓库确认、仓库删除确认、仓库迁移确认。
 * 所有动态文本经 esc() 转义；背景点击与 Esc 不关闭（Modal 语义）。
 */
import * as api from "../api";
import type { GlobalSettings } from "../api";
import {
  PLATFORM_TYPE_DISPLAY,
  type McpStatus,
  type McpTokenSource,
  type OfficialUrls,
  type PlatformDraft,
  type PlatformType,
  type PlatformView,
} from "../types";
import { createModal, errText, esc } from "./ui";

// ---------- 平台添加/编辑 ----------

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
    org_map: platform?.org_map ?? [],
  };
}

/** 组织映射文本（每行 `源组织=目标组织`）↔ 规则列表：非法行忽略，整体覆盖保存。 */
export function parseOrgMapText(text: string): { from: string; to: string }[] {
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

export function openPlatformDialog(opts: {
  platform: PlatformView | null;
  /** 成功返回则由调用方抛错给窗体显示；成功由同一次调用完成保存（不自动关闭由本组件做）。 */
  onSave: (draft: PlatformDraft) => Promise<void>;
}): void {
  const { platform } = opts;
  const editing = platform !== null;
  const draft = draftFrom(platform);
  const modal = createModal({ title: editing ? "编辑平台" : "添加平台", width: 420 });
  const types = Object.keys(PLATFORM_TYPE_DISPLAY) as PlatformType[];
  const typeOptions = types
    .map((t) => `<option value="${t}"${t === draft.platform_type ? " selected" : ""}>${esc(PLATFORM_TYPE_DISPLAY[t])}</option>`)
    .join("");

  // 编辑模式：平台类型 / 访问地址 / API 基址只读（需求：不可再编辑）；
  // 添加模式：类型可选，访问地址与 API 基址按类型预设切换（固定只读 / 默认可编辑）。
  const urlField = (label: string, key: "web_url" | "base_url", placeholder: string, roText: string) => {
    if (editing) {
      return `
      <label class="pd-field">
        <span class="pd-name">${label}</span>
        <span class="pd-readonly">${esc(roText)}</span>
      </label>`;
    }
    return `
      <label class="pd-field">
        <span class="pd-name">${label}</span>
        <span class="pd-readonly" data-ro="${key}" style="display:none"></span>
        <input type="text" data-f="${key}" placeholder="${placeholder}" />
      </label>`;
  };

  modal.body.innerHTML = `
    <div class="platform-dialog">
      <label class="pd-field">
        <span class="pd-name">名称</span>
        <input type="text" data-f="name" value="${esc(draft.name)}" />
      </label>
      <label class="pd-field">
        <span class="pd-name">平台类型</span>
        ${editing
          ? `<span class="pd-readonly">${esc(PLATFORM_TYPE_DISPLAY[draft.platform_type])}</span>`
          : `<select data-f="platform_type">${typeOptions}</select>`}
      </label>
      ${urlField("访问地址", "web_url", "https://git.example.com", draft.web_url || "—")}
      ${urlField("API 基址", "base_url", "https://git.example.com/api/v1", draft.base_url || "—")}
      <label class="pd-field">
        <span class="pd-name">用户名</span>
        <input type="text" data-f="username" placeholder="用于 https://username:token@host 克隆凭据，可留空" value="${esc(draft.username)}" />
      </label>
      <label class="pd-field" data-show="codeup" style="display:none">
        <span class="pd-name">团队前缀</span>
        <input type="text" data-f="team_prefix" placeholder="镜像/建仓路径前缀，例：jetsung" value="${esc(draft.team_prefix)}" />
      </label>
      <label class="pd-field">
        <span class="pd-name">组织映射（源组织=目标组织，每行一条）</span>
        <textarea class="pd-orgmap" rows="3" data-f="org_map" placeholder="例：idev=idevsig&#10;批量镜像目标路径的组织段按此替换">${esc(orgMapToText(platform?.org_map ?? []))}</textarea>
      </label>
      <label class="pd-field">
        <span class="pd-name">令牌</span>
        <input type="password" data-f="token" value="" placeholder="${editing ? "留空表示沿用原令牌" : ""}" />
      </label>
      <label class="pd-field" data-show="atomgit" style="display:none">
        <span class="pd-name">网页令牌</span>
        <input type="password" data-f="web_token" value="" placeholder="网页端内部 API 的登录态；F12 从 web-api 请求头复制" />
      </label>
      <div class="pd-error" style="display:none"></div>
      <div class="pd-actions">
        <button type="button" data-act="save">保存</button>
        <button type="button" data-act="cancel">取消</button>
      </div>
    </div>`;

  const q = <T extends Element>(sel: string) => modal.body.querySelector<T>(sel) as T;
  const showFields = (t: PlatformType) => {
    q<HTMLElement>('[data-show="codeup"]').style.display = t === "codeup" ? "" : "none";
    q<HTMLElement>('[data-show="atomgit"]').style.display = t === "atomgit" ? "" : "none";
  };
  showFields(draft.platform_type);

  const typeSelect = editing
    ? null
    : q<HTMLSelectElement>('select[data-f="platform_type"]');
  const webInput = editing ? null : q<HTMLInputElement>('input[data-f="web_url"]');
  const baseInput = editing ? null : q<HTMLInputElement>('input[data-f="base_url"]');
  const webRo = editing ? null : q<HTMLElement>('[data-ro="web_url"]');
  const baseRo = editing ? null : q<HTMLElement>('[data-ro="base_url"]');

  // 当前类型的地址预设（在途请求由 presetPending 持有，保存时等待，避免竞态）。
  let preset: OfficialUrls | null = null;
  let presetSeq = 0;
  let presetPending: Promise<OfficialUrls | null> = Promise.resolve(null);

  const loadPreset = (t: PlatformType): Promise<OfficialUrls | null> => {
    const seq = ++presetSeq;
    preset = null;
    webInput!.value = "";
    baseInput!.value = "";
    webRo!.textContent = "";
    baseRo!.textContent = "";
    webRo!.style.display = "none";
    baseRo!.style.display = "none";
    webInput!.style.display = "";
    baseInput!.style.display = "";
    presetPending = api
      .officialUrls(t)
      .then((urls) => {
        if (seq !== presetSeq) return null;
        preset = urls;
        if (urls.fixed) {
          // 固定地址（GitHub/AtomGit/Codeup）：只读展示，不可编辑。
          webRo!.textContent = urls.web;
          baseRo!.textContent = urls.api;
          webRo!.style.display = "";
          baseRo!.style.display = "";
          webInput!.style.display = "none";
          baseInput!.style.display = "none";
        } else {
          // 默认地址（Gitea/Forgejo/CNB/GitLab）：预填但允许改为自建实例地址。
          webInput!.value = urls.web;
          baseInput!.value = urls.api;
        }
        return urls;
      })
      .catch(() => {
        // 预设获取失败：保持可编辑空输入框，用户可手填。
        if (seq !== presetSeq) return null;
        return null;
      });
    return presetPending;
  };

  if (typeSelect) {
    void loadPreset(draft.platform_type);
    /** 切换类型：清空其它表单字段，地址按新类型预设重填。 */
    typeSelect.addEventListener("change", () => {
      const t = typeSelect.value as PlatformType;
      for (const k of ["name", "username", "team_prefix", "token", "web_token", "org_map"]) {
        q<HTMLInputElement | HTMLTextAreaElement>(`[data-f="${k}"]`).value = "";
      }
      showFields(t);
      void loadPreset(t);
    });
  }

  const saveBtn = q<HTMLButtonElement>('[data-act="save"]');
  const errEl = q<HTMLElement>(".pd-error");

  saveBtn.addEventListener("click", async () => {
    const val = (k: string) => q<HTMLInputElement | HTMLTextAreaElement>(`[data-f="${k}"]`).value;
    const theType: PlatformType = editing ? platform.platform_type : (typeSelect!.value as PlatformType);
    let base_url: string;
    let web_url: string;
    if (editing) {
      // 平台类型 / 访问地址 / API 基址不可编辑：提交原值。
      base_url = platform.base_url;
      web_url = platform.web_url;
    } else {
      // 固定地址类型用预设（等预设请求完成）；默认类型用输入框当前值。
      const p = preset ?? (await presetPending);
      if (p && p.fixed) {
        base_url = p.api;
        web_url = p.web;
      } else {
        base_url = val("base_url");
        web_url = val("web_url");
      }
    }
    const payload: PlatformDraft = {
      id: platform?.id ?? null,
      name: val("name"),
      platform_type: theType,
      base_url,
      web_url,
      username: val("username"),
      team_prefix: val("team_prefix"),
      token: val("token"),
      web_token: val("web_token"),
      org_map: parseOrgMapText(val("org_map")),
    };
    saveBtn.disabled = true;
    errEl.style.display = "none";
    try {
      await opts.onSave(payload);
      modal.close();
    } catch (e) {
      errEl.style.display = "";
      errEl.textContent = `⚠ ${errText(e)}`;
    } finally {
      saveBtn.disabled = false;
    }
  });

  q<HTMLButtonElement>('[data-act="cancel"]').addEventListener("click", () => modal.close());
}

// ---------- 平台删除确认 ----------

export function openPlatformDeleteConfirm(opts: {
  platform: PlatformView;
  onConfirm: (platform: PlatformView) => Promise<void>;
}): void {
  const modal = createModal({ title: "删除平台", width: 340 });
  modal.body.innerHTML = `
    <div class="confirm-dialog">
      <p>确定删除平台 "${esc(opts.platform.name)}"（${esc(PLATFORM_TYPE_DISPLAY[opts.platform.platform_type])}）吗？</p>
      <p class="confirm-weak">其作为源或目标的仓库映射将一并删除。</p>
      <div class="confirm-actions">
        <button type="button" class="danger" data-act="confirm">确认删除</button>
        <button type="button" data-act="cancel">取消</button>
      </div>
    </div>`;
  modal.body.querySelector<HTMLButtonElement>('[data-act="confirm"]')!.addEventListener("click", async () => {
    await opts.onConfirm(opts.platform);
    modal.close();
  });
  modal.body.querySelector<HTMLButtonElement>('[data-act="cancel"]')!.addEventListener("click", () => modal.close());
}

// ---------- 全局设置 ----------

/** MCP 令牌来源的中文说明（与后端 TokenSource::as_str 对应）。 */
const MCP_SOURCE_LABEL: Record<McpTokenSource, string> = {
  env: "环境变量 MIRGIT_MCP_TOKEN",
  config: "配置文件 mcp_token",
  settings: "设置页生成的令牌",
  none: "未配置",
};

export function openGlobalSettingsDialog(opts: {
  onSaved?: (settings: GlobalSettings) => void;
  /** 读取失败等错误经 toast 呈现（由调用方统一）。 */
  onError?: (message: string) => void;
}): void {
  const modal = createModal({ title: "全局设置", width: 440 });
  modal.body.innerHTML = `
    <div class="global-settings">
      <label class="gs-field">
        <span class="gs-name">请求超时（秒）</span>
        <input type="number" min="1" max="600" data-f="timeout" />
      </label>
      <p class="gs-hint">
        所有平台 API 请求共用该超时（默认 30 秒，范围 1–600）。
        保存后立即生效；过短可能导致大仓库列表拉取失败。
      </p>

      <div class="gs-section">
        <p class="gs-section-title">MCP 服务</p>
        <div class="gs-mcp-row">
          <span class="gs-mcp-label">端点</span>
          <code class="gs-mcp-value" data-mcp="endpoint"></code>
        </div>
        <div class="gs-mcp-row">
          <span class="gs-mcp-label">状态</span>
          <span class="gs-mcp-status" data-mcp="status">读取中…</span>
        </div>
        <p class="gs-mcp-note" data-mcp="source-note" style="display:none"></p>
        <div class="gs-mcp-token" data-mcp="token-box" style="display:none">
          <input type="text" readonly data-mcp="token-input" aria-label="MCP 明文令牌" />
          <button type="button" data-act="copy-token">复制</button>
        </div>
        <p class="gs-mcp-note" data-mcp="token-note" style="display:none">
          明文令牌仅显示这一次，关闭弹窗后不再可见，请立即复制保存。
        </p>
        <div class="gs-mcp-actions">
          <button type="button" data-act="gen-token">生成令牌</button>
          <button type="button" data-act="del-token">停用</button>
        </div>
        <p class="gs-mcp-note">
          客户端以 HTTP 方式连接：<code>Authorization: Bearer &lt;令牌&gt;</code>。
          来源优先级：环境变量 MIRGIT_MCP_TOKEN &gt; 配置文件 mcp_token &gt; 设置页生成的令牌。
        </p>
        <div class="gs-mcp-error" data-mcp="error" style="display:none"></div>
      </div>

      <div class="gs-error" style="display:none"></div>
      <div class="confirm-actions">
        <button type="button" data-act="save">保存</button>
        <button type="button" data-act="cancel">取消</button>
      </div>
    </div>`;
  const input = modal.body.querySelector<HTMLInputElement>('input[data-f="timeout"]')!;
  const errEl = modal.body.querySelector<HTMLElement>(".gs-error")!;
  const saveBtn = modal.body.querySelector<HTMLButtonElement>('[data-act="save"]')!;
  let saving = false;

  const showErr = (msg: string) => {
    errEl.style.display = "";
    errEl.textContent = `⚠ ${msg}`;
  };

  opts.onError ??= () => {};

  api
    .getGlobalSettings()
    .then((s) => {
      input.value = String(s.request_timeout_secs);
    })
    .catch((e) => showErr(errText(e)));

  saveBtn.addEventListener("click", async () => {
    if (saving) return;
    const secs = Number(input.value.trim());
    if (!Number.isInteger(secs)) {
      showErr("请求超时必须是整数秒");
      return;
    }
    if (secs < 1 || secs > 600) {
      showErr("请求超时需在 1 到 600 秒之间");
      return;
    }
    saving = true;
    saveBtn.disabled = true;
    errEl.style.display = "none";
    try {
      const saved = await api.setGlobalSettings(secs);
      opts.onSaved?.(saved);
      modal.close();
    } catch (e) {
      showErr(errText(e));
    } finally {
      saving = false;
      saveBtn.disabled = false;
    }
  });

  // ----- MCP 服务区块：令牌状态、生成/重置/停用与一次性明文复制 -----

  const mcpEndpointEl = modal.body.querySelector<HTMLElement>('[data-mcp="endpoint"]')!;
  const mcpStatusEl = modal.body.querySelector<HTMLElement>('[data-mcp="status"]')!;
  const mcpSourceNoteEl = modal.body.querySelector<HTMLElement>('[data-mcp="source-note"]')!;
  const mcpTokenBox = modal.body.querySelector<HTMLElement>('[data-mcp="token-box"]')!;
  const mcpTokenInput = modal.body.querySelector<HTMLInputElement>('[data-mcp="token-input"]')!;
  const mcpTokenNote = modal.body.querySelector<HTMLElement>('[data-mcp="token-note"]')!;
  const mcpErrEl = modal.body.querySelector<HTMLElement>('[data-mcp="error"]')!;
  const genBtn = modal.body.querySelector<HTMLButtonElement>('[data-act="gen-token"]')!;
  const delBtn = modal.body.querySelector<HTMLButtonElement>('[data-act="del-token"]')!;
  const copyBtn = modal.body.querySelector<HTMLButtonElement>('[data-act="copy-token"]')!;

  mcpEndpointEl.textContent = `${window.location.origin}/mcp`;

  let mcpBusy = false;
  let mcpPlainToken: string | null = null;

  const showMcpErr = (msg: string) => {
    mcpErrEl.style.display = "";
    mcpErrEl.textContent = `⚠ ${msg}`;
  };
  const clearMcpErr = () => {
    mcpErrEl.style.display = "none";
  };
  const clearPlainToken = () => {
    mcpPlainToken = null;
    mcpTokenInput.value = "";
    mcpTokenBox.style.display = "none";
    mcpTokenNote.style.display = "none";
    copyBtn.textContent = "复制";
  };
  const renderMcp = (status: McpStatus) => {
    mcpStatusEl.classList.toggle("enabled", status.enabled);
    mcpStatusEl.classList.toggle("disabled", !status.enabled);
    if (status.enabled) {
      mcpStatusEl.textContent = `已启用 · 来源：${MCP_SOURCE_LABEL[status.source]} · 令牌 ${status.masked_token}`;
    } else {
      mcpStatusEl.textContent = "未启用（尚未配置访问令牌）";
    }
    if (status.source === "env" || status.source === "config") {
      mcpSourceNoteEl.textContent = `当前由${MCP_SOURCE_LABEL[status.source]}提供令牌；生成或停用设置页令牌不会改变实际生效来源。`;
      mcpSourceNoteEl.style.display = "";
    } else {
      mcpSourceNoteEl.style.display = "none";
    }
    genBtn.textContent = status.source === "settings" ? "重置令牌" : "生成令牌";
  };
  const refreshMcp = async () => {
    try {
      renderMcp(await api.getMcpSettings());
    } catch (e) {
      mcpStatusEl.classList.remove("enabled");
      mcpStatusEl.classList.add("disabled");
      mcpStatusEl.textContent = `读取失败：${errText(e)}`;
    }
  };
  void refreshMcp();

  genBtn.addEventListener("click", async () => {
    if (mcpBusy) return;
    mcpBusy = true;
    genBtn.disabled = true;
    delBtn.disabled = true;
    clearMcpErr();
    try {
      const generated = await api.generateMcpToken();
      mcpPlainToken = generated.token;
      mcpTokenInput.value = generated.token;
      mcpTokenBox.style.display = "";
      mcpTokenNote.style.display = "";
      copyBtn.textContent = "复制";
      // 重新读取生效状态（环境变量/配置文件来源优先时仍报告原来源）。
      const status = await api.getMcpSettings().catch(() => null);
      renderMcp(
        status ?? {
          enabled: true,
          source: generated.source,
          masked_token: generated.masked_token,
        },
      );
    } catch (e) {
      showMcpErr(errText(e));
    } finally {
      mcpBusy = false;
      genBtn.disabled = false;
      delBtn.disabled = false;
    }
  });

  delBtn.addEventListener("click", async () => {
    if (mcpBusy) return;
    mcpBusy = true;
    genBtn.disabled = true;
    delBtn.disabled = true;
    clearMcpErr();
    try {
      await api.deleteMcpToken();
      clearPlainToken();
      await refreshMcp();
    } catch (e) {
      showMcpErr(errText(e));
    } finally {
      mcpBusy = false;
      genBtn.disabled = false;
      delBtn.disabled = false;
    }
  });

  copyBtn.addEventListener("click", async () => {
    if (!mcpPlainToken) return;
    try {
      await navigator.clipboard.writeText(mcpPlainToken);
      copyBtn.textContent = "已复制";
    } catch {
      copyBtn.textContent = "复制失败，请手动复制";
      mcpTokenInput.focus();
      mcpTokenInput.select();
    }
  });

  modal.body.querySelector<HTMLButtonElement>('[data-act="cancel"]')!.addEventListener("click", () => modal.close());
}

// ---------- 创建目标仓库确认 ----------

export interface CreateTargetState {
  target: PlatformView;
  /** 规范化后的完整目标路径（owner/repo，Codeup 可为三段）。 */
  path: string;
  /** 源仓库描述（建仓载荷携带）。 */
  description: string;
}

function splitShownPath(path: string, fallbackOwner: string): [string, string] {
  const repoName = path.split("/").pop() ?? path;
  const owner = path.slice(0, path.length - repoName.length).replace(/\/+$/, "");
  return [owner === "" ? fallbackOwner : owner, repoName];
}

export function openCreateTargetConfirm(opts: {
  draft: CreateTargetState;
  onConfirm: (privated: boolean) => void;
}): void {
  const { draft } = opts;
  let privated = false;
  const modal = createModal({ title: "创建目标仓库", width: 360 });
  const [owner, repoName] = splitShownPath(draft.path, draft.target.username);
  modal.body.innerHTML = `
    <div class="create-target">
      <div class="ct-field">
        <span class="ct-name">目标平台：</span>
        <span>${esc(draft.target.name)}</span>
      </div>
      <div class="ct-field">
        <span class="ct-name">平台类型：</span>
        <span>${esc(PLATFORM_TYPE_DISPLAY[draft.target.platform_type])}</span>
      </div>
      <div class="ct-field">
        <span class="ct-name">仓库路径：</span>
        <span>${esc(owner)}/${esc(repoName)}</span>
      </div>
      <div class="ct-field ct-inline">
        <span class="ct-name">仓库可见性：</span>
        <button type="button" class="ct-vis active" data-vis="false">公开</button>
        <button type="button" class="ct-vis" data-vis="true">私有</button>
      </div>
      <div class="confirm-actions">
        <button type="button" data-act="confirm">创建</button>
        <button type="button" data-act="cancel">取消</button>
      </div>
    </div>`;
  const visBtns = Array.from(modal.body.querySelectorAll<HTMLButtonElement>(".ct-vis"));
  for (const btn of visBtns) {
    btn.addEventListener("click", () => {
      privated = btn.dataset.vis === "true";
      for (const b of visBtns) b.classList.toggle("active", b === btn);
    });
  }
  modal.body.querySelector<HTMLButtonElement>('[data-act="confirm"]')!.addEventListener("click", () => {
    modal.close();
    opts.onConfirm(privated);
  });
  modal.body.querySelector<HTMLButtonElement>('[data-act="cancel"]')!.addEventListener("click", () => modal.close());
}

// ---------- 仓库删除确认 ----------

export interface RepoDeletePending {
  owner: string;
  name: string;
  /** `org/repo` 显示路径（仅用于文案，请求参数用 owner/name）。 */
  full_name: string;
}

// ---------- 仓库迁移确认 ----------

export interface RepoTransferPending {
  owner: string;
  name: string;
  /** `org/repo` 显示路径（仅用于文案，请求参数用 owner/name）。 */
  full_name: string;
}

/** 校验迁移目标归属：返回裁剪后的目标路径或行内错误文案。 */
export function validateTransferTarget(
  owner: string,
  raw: string,
): { ok: true; target: string } | { ok: false; message: string } {
  const target = raw.trim();
  if (target === "") {
    return { ok: false, message: "请输入目标用户/组织名" };
  }
  if (/\s/.test(target)) {
    return { ok: false, message: "目标不能包含空白字符" };
  }
  if (target.startsWith("/") || target.endsWith("/") || target.includes("//")) {
    return { ok: false, message: "目标路径不能以 / 开头或结尾，也不能包含空路径段" };
  }
  if (target.toLowerCase() === owner.trim().toLowerCase()) {
    return { ok: false, message: "目标不能与当前归属相同" };
  }
  return { ok: true, target };
}

function transferGuidance(platformType: string): string {
  switch (platformType) {
    case "github":
      return "GitHub：迁移到个人账号需对方接受后才会完成；当前账号需具备仓库 admin 权限。";
    case "gitlab":
      return "GitLab：令牌需具备 api scope，且当前用户对项目与目标命名空间有权限（通常为 Owner）。";
    case "cnb":
      return "CNB：令牌需同时具备 repo-manage:rw 与 repo-code:rw 权限。";
    case "codeup":
      return "Codeup：目标代码组（或组织）需已存在，且当前账号对源仓库与目标代码组均有管理权限。";
    default:
      return "目标用户/组织需已存在，且当前账号具有管理该仓库的权限。";
  }
}

export function openRepoTransferConfirm(opts: {
  draft: RepoTransferPending;
  platformName: string;
  platformType: string;
  /** 当前仓库列表中已有的归属候选（可重复，弹窗内自行去重）。 */
  owners: string[];
  onConfirm: (target: string) => void;
}): void {
  const typeLabel =
    PLATFORM_TYPE_DISPLAY[opts.platformType as PlatformType] ?? opts.platformType;
  const owners = Array.from(new Set(opts.owners))
    .filter((o) => o !== opts.draft.owner)
    .sort((a, b) => a.localeCompare(b));
  const modal = createModal({ title: "迁移仓库", width: 380 });
  modal.body.innerHTML = `
    <div class="repo-transfer-confirm">
      <div class="rt-field">
        <span class="rt-name">当前平台：</span>
        <span>${esc(opts.platformName)}（${esc(typeLabel)}）</span>
      </div>
      <div class="rt-field">
        <span class="rt-name">仓库：</span>
        <span>${esc(opts.draft.full_name)}</span>
      </div>
      <label class="rt-field rt-input-row">
        <span class="rt-name">目标用户/组织：</span>
        <input type="text" class="rt-input" list="repo-transfer-owners" placeholder="例如 acme 或 group/sub" autocomplete="off" />
      </label>
      <datalist id="repo-transfer-owners">
        ${owners.map((o) => `<option value="${esc(o)}"></option>`).join("")}
      </datalist>
      <p class="rt-weak">${esc(transferGuidance(opts.platformType))}</p>
      <div class="rt-error" role="alert" hidden></div>
      <div class="confirm-actions">
        <button type="button" data-act="confirm">确认迁移</button>
        <button type="button" data-act="cancel">取消</button>
      </div>
    </div>`;
  const input = modal.body.querySelector<HTMLInputElement>(".rt-input")!;
  const errorEl = modal.body.querySelector<HTMLElement>(".rt-error")!;
  const showError = (message: string) => {
    errorEl.textContent = message;
    errorEl.removeAttribute("hidden");
    input.focus();
  };
  const submit = () => {
    const result = validateTransferTarget(opts.draft.owner, input.value);
    if (!result.ok) {
      showError(result.message);
      return;
    }
    modal.close();
    opts.onConfirm(result.target);
  };
  modal.body.querySelector<HTMLButtonElement>('[data-act="confirm"]')!.addEventListener("click", submit);
  modal.body.querySelector<HTMLButtonElement>('[data-act="cancel"]')!.addEventListener("click", () => modal.close());
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      submit();
    }
  });
  input.focus();
}

export function openRepoDeleteConfirm(opts: {
  draft: RepoDeletePending;
  platformName: string;
  platformType: string;
  /** CNB 组织管控设置页（仅 CNB 非空）。 */
  groupControlUrl: string | null;
  onConfirm: () => void;
  onVisit: (url: string) => void;
}): void {
  const isGitlab = opts.platformType === "gitlab";
  const isCnb = opts.platformType === "cnb";
  const typeLabel =
    PLATFORM_TYPE_DISPLAY[opts.platformType as PlatformType] ?? opts.platformType;
  const modal = createModal({ title: "删除仓库", width: 360 });
  modal.body.innerHTML = `
    <div class="repo-delete-confirm">
      <p>
        确定删除 ${esc(opts.platformName)}（${esc(typeLabel)}）上的仓库 ${esc(opts.draft.full_name)} 吗？
      </p>
      <p class="rd-weak">仓库及其提交历史将被销毁，本应用无法恢复。</p>
      ${
        isGitlab
          ? `<p class="rd-weak">GitLab 会先把项目放入回收站，在彻底删除前仍可由管理员在该平台上恢复。</p>`
          : ""
      }
      ${
        isCnb && opts.groupControlUrl
          ? `<p class="rd-weak">若删除被拒：CNB 的组织默认关闭「危险操作 → 允许通过 Open API 删除组织下资源」，需先在组织管控中开启后再试。</p>
             <div class="rd-visit"><button type="button" data-act="visit">前往组织管控设置</button></div>`
          : ""
      }
      <div class="confirm-actions">
        <button type="button" class="danger" data-act="confirm">确认删除</button>
        <button type="button" data-act="cancel">取消</button>
      </div>
    </div>`;
  modal.body.querySelector<HTMLButtonElement>('[data-act="confirm"]')!.addEventListener("click", () => {
    modal.close();
    opts.onConfirm();
  });
  modal.body.querySelector<HTMLButtonElement>('[data-act="cancel"]')!.addEventListener("click", () => modal.close());
  modal.body.querySelector<HTMLButtonElement>('[data-act="visit"]')?.addEventListener("click", () => {
    if (opts.groupControlUrl) opts.onVisit(opts.groupControlUrl);
  });
}
