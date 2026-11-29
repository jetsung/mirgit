/**
 * 镜像路径推导（与 Rust logic.rs 的同名纯函数语义一致，单测用相同样例对齐）：
 * - splitRepoPath：末段为仓库名，其余全为归属；
 * - normalizeCodeupTargetPath：Codeup 三段路径补正团队前缀；
 * - defaultMirrorTargetPath：目标路径初值跟随源仓库归属（Codeup 为三段）；
 * - applyOrgMap：按平台组织映射替换源归属的组织段（仅首段）；
 * - mirrorBelongsTo：主机一致 + 路径等于期望目标或落在用户名/团队前缀命名空间下。
 * 注意：镜像 URL 的组装（含凭据）仍只发生在 Rust 后端，前端只推导展示初值。
 */
import type { PlatformView, PushMirrorInfo } from "../types";

export function splitRepoPath(path: string, fallbackOwner: string): [string, string] {
  const repoName = path.split("/").pop() ?? path;
  const rest = path.slice(0, path.length - repoName.length).replace(/\/+$/, "");
  return [rest === "" ? fallbackOwner : rest, repoName];
}

export function normalizeCodeupTargetPath(
  target: PlatformView,
  path: string,
  fallbackOwner: string,
): string {
  const clean = path.trim().replace(/^\/+|\/+$/g, "");
  if (clean === "") return "";
  if (target.platform_type !== "codeup") return clean;
  const prefix = target.team_prefix.trim().replace(/^\/+|\/+$/g, "");
  const segments = clean.split("/").filter((s) => s !== "");
  if (prefix === "") {
    return segments.length > 2 ? segments.slice(1).join("/") : clean;
  }
  if (segments.length === 0) return "";
  if (segments.length === 1) {
    const owner =
      fallbackOwner.trim().replace(/^\/+|\/+$/g, "") !== ""
        ? fallbackOwner.trim().replace(/^\/+|\/+$/g, "")
        : target.username.trim() !== ""
          ? target.username.trim()
          : "owner";
    return `${prefix}/${owner}/${segments[0]}`;
  }
  if (segments.length === 2) return `${prefix}/${segments[0]}/${segments[1]}`;
  return `${prefix}/${segments.slice(1).join("/")}`;
}

/**
 * 按目标平台的组织名映射规则替换源归属的组织段（首段）：
 * 首段命中某条规则的 `from` 则替换为该规则的 `to`（仅首段，子群组段不替换）；未命中原样返回。
 */
export function applyOrgMap(
  owner: string,
  orgMap: { from: string; to: string }[],
): string {
  const trimmed = owner.trim().replace(/^\/+|\/+$/g, "");
  if (trimmed === "") return "";
  const [first, rest] = [
    trimmed.split("/")[0],
    trimmed.includes("/") ? trimmed.slice(trimmed.indexOf("/") + 1) : null,
  ];
  const rule = orgMap.find(
    (r) => r.from.trim() === first && r.to.trim() !== "",
  );
  const mapped = rule ? rule.to.trim() : first;
  return rest ? `${mapped}/${rest}` : mapped;
}

export function defaultMirrorTargetPath(
  target: PlatformView,
  sourceOwner: string,
  repoName: string,
): string {
  const owner = sourceOwner.trim().replace(/^\/+|\/+$/g, "");
  const ownerFinal = owner === "" ? target.username.trim() : owner;
  // 组织名映射：源归属组织段经该平台的映射规则替换（仅首段）。
  const mappedOwner = applyOrgMap(ownerFinal, target.org_map ?? []);
  const prefix = target.team_prefix.trim().replace(/^\/+|\/+$/g, "");
  if (target.platform_type === "codeup" && prefix !== "") {
    return `${prefix}/${mappedOwner}/${repoName}`;
  }
  return `${mappedOwner}/${repoName}`;
}

/** 解析镜像 URL 的 (host, path)：剥掉 `user:token@` 凭据与 `.git` 后缀。 */
export function parseMirrorTarget(url: string): [string, string] | null {
  const m = url.match(/^[a-z][a-z0-9+.-]*:\/\/(?:[^@/]*@)?([^/]+)\/(.+?)(?:\.git)?\/?$/);
  if (!m) return null;
  return [m[1], m[2]];
}

export function gitHost(entry: PlatformView): string {
  const base = entry.base_url.trim();
  const rest = base.includes("://") ? base.split("://")[1] : base;
  const host = (rest.split("/")[0] ?? "").replace(/\/+$/, "");
  switch (host) {
    case "api.github.com":
      return "github.com";
    case "api.atomgit.com":
      return "atomgit.com";
    case "api.cnb.cool":
      return "cnb.cool";
    case "openapi-rdc.aliyuncs.com":
      return "codeup.aliyun.com";
    default:
      return host;
  }
}

/**
 * 宽松认领：镜像 URL 的主机与该平台一致即认定属于该平台（不再要求路径落在
 * 用户名/期望目标命名空间下）。用于「已添加镜像的行回填实际路径 + 提供 移除」——
 * 平台侧已存在的镜像无论目标路径如何改过，都必须在本行显示并可移除，
 * 否则会被误当成未添加而重复创建。创建去重仍用严格的 mirrorBelongsTo。
 */
export function mirrorOwnedByPlatform(target: PlatformView, mirrorHost: string): boolean {
  return gitHost(target) === mirrorHost;
}

export function mirrorBelongsTo(
  target: PlatformView,
  mirrorHost: string,
  mirrorPath: string,
  sourceOwner: string,
  repoName: string,
): boolean {
  if (gitHost(target) !== mirrorHost) return false;
  const expected = defaultMirrorTargetPath(target, sourceOwner, repoName);
  if (mirrorPath === expected) return true;
  if (target.username === "") return true;
  if (mirrorPath.split("/")[0] === target.username) return true;
  if (target.platform_type === "codeup") {
    const prefix = target.team_prefix.trim().replace(/^\/+|\/+$/g, "");
    return (
      mirrorPath.split("/")[1] === target.username ||
      (prefix !== "" && mirrorPath.split("/")[0] === prefix)
    );
  }
  return false;
}

/**
 * 该目标平台已添加镜像的仓库路径（从镜像 URL 提取：剥域名、剥 `.git`）。
 * 用于「目标仓库」输入框初值——已有镜像的行显示已添加的实际路径，
 * 而不是按规则推导的初值；未命中镜像返回 null（消费侧回退推导初值）。
 */
export function existingMirrorTargetPath(
  mirrors: PushMirrorInfo[],
  target: PlatformView,
  sourceOwner: string,
  sourcePath: string,
): string | null {
  // 主机一致即认领，归属与仓库名参数仅为保持既有调用签名。
  void sourceOwner;
  void sourcePath;
  for (const m of mirrors) {
    const parsed = parseMirrorTarget(m.url);
    if (!parsed) continue;
    const [host, path] = parsed;
    if (mirrorOwnedByPlatform(target, host)) {
      return path.replace(/\.git$/, "");
    }
  }
  return null;
}

/** 镜像设置页地址（随平台类型；Gitea/Forgejo 同一实现）。 */
export function mirrorSettingsUrl(entry: PlatformView, owner: string, repo: string): string | null {
  const base = entry.web_url.trim().replace(/\/+$/, "");
  if (base === "") return null;  switch (entry.platform_type) {
    case "atomgit":
      return `${base}/${owner}/${repo}/setting/mirror`;
    case "gitlab":
      return `${base}/${owner}/${repo}/-/settings/repository#js-push-remote-settings`;
    case "gitea":
    case "forgejo":
      return `${base}/${owner}/${repo}/settings`;
    default:
      return null;
  }
}
