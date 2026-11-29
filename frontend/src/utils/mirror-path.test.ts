import { describe, expect, it } from "vitest";
import {
  applyOrgMap,
  defaultMirrorTargetPath,
  existingMirrorTargetPath,
  gitHost,
  mirrorBelongsTo,
  mirrorOwnedByPlatform,
  mirrorSettingsUrl,
  normalizeCodeupTargetPath,
  parseMirrorTarget,
  splitRepoPath,
} from "./mirror-path";
import type { PlatformView, PushMirrorInfo } from "../types";

function entry(pt: PlatformView["platform_type"], username: string, teamPrefix = ""): PlatformView {
  return {
    id: "p-" + pt + username,
    name: "P",
    username,
    base_url: "https://h.example.com/api",
    web_url: "https://h.example.com",
    proxy_id: null,
    org_map: [],
    team_prefix: teamPrefix,
    masked_token: "****tk",
    has_web_token: false,
    platform_type: pt,
  };
}

describe("splitRepoPath（与 Rust 相同样例）", () => {
  it("末段为仓库名，其余全为归属", () => {
    expect(splitRepoPath("jetsung/hello/world", "x")).toEqual(["jetsung/hello", "world"]);
    expect(splitRepoPath("world", "x")).toEqual(["x", "world"]);
  });
});

describe("defaultMirrorTargetPath（与 Rust 相同样例）", () => {
  it("Codeup 三段路径跟随源归属；前缀留空退回两段", () => {
    expect(defaultMirrorTargetPath(entry("codeup", "jetsung", "jetsung"), "hello", "world")).toBe(
      "jetsung/hello/world",
    );
    expect(
      defaultMirrorTargetPath(entry("codeup", "jetsung", " /jetsung/ "), "hello", "world"),
    ).toBe("jetsung/hello/world");
    expect(defaultMirrorTargetPath(entry("codeup", "jetsung", "  "), "hello", "world")).toBe(
      "hello/world",
    );
  });

  it("非 Codeup 平台：`<源仓库归属>/<仓库名>`，不吃团队前缀", () => {
    for (const pt of ["gitea", "forgejo", "gitlab", "atomgit"] as const) {
      expect(defaultMirrorTargetPath(entry(pt, "mirrorsvc", "jetsung"), "hello", "world")).toBe(
        "hello/world",
      );
    }
  });

  it("源归属缺失时退回目标平台用户名", () => {
    expect(defaultMirrorTargetPath(entry("gitea", "mirrorsvc"), "  ", "world")).toBe(
      "mirrorsvc/world",
    );
  });

  it("源仓库转移后目标行跟随新归属", () => {
    expect(defaultMirrorTargetPath(entry("codeup", "jetsung", "jetsung"), "org2", "repo1")).toBe(
      "jetsung/org2/repo1",
    );
    expect(defaultMirrorTargetPath(entry("gitea", "jetsung"), "org2", "repo1")).toBe("org2/repo1");
  });
});

describe("normalizeCodeupTargetPath（与 Rust 相同样例）", () => {
  it("两段补前缀；旧前缀替换；空前缀剥离首段", () => {
    const abc = entry("codeup", "jetsung", "abc");
    expect(normalizeCodeupTargetPath(abc, "jetsung/mirrord-test-1001", "jetsung")).toBe(
      "abc/jetsung/mirrord-test-1001",
    );
    expect(
      normalizeCodeupTargetPath(abc, "jetsung/jetsung/mirrord-test-1001", "jetsung"),
    ).toBe("abc/jetsung/mirrord-test-1001");
    expect(normalizeCodeupTargetPath(abc, "abc/jetsung/mirrord-test-1001", "jetsung")).toBe(
      "abc/jetsung/mirrord-test-1001",
    );
    const empty = entry("codeup", "jetsung", "");
    expect(normalizeCodeupTargetPath(empty, "abc/jetsung/mirrord-test-1001", "jetsung")).toBe(
      "jetsung/mirrord-test-1001",
    );
  });

  it("单段补全；多级子群组仅首段更替；非 Codeup 原样", () => {
    const abc = entry("codeup", "jetsung", "abc");
    expect(normalizeCodeupTargetPath(abc, "mirrord-test-1001", "jetsung")).toBe(
      "abc/jetsung/mirrord-test-1001",
    );
    expect(
      normalizeCodeupTargetPath(abc, "old_prefix/sub1/sub2/repo", "jetsung"),
    ).toBe("abc/sub1/sub2/repo");
    const github = entry("github", "jetsung", "team");
    expect(normalizeCodeupTargetPath(github, "jetsung/repo", "jetsung")).toBe("jetsung/repo");
  });
});

describe("mirrorBelongsTo（与 Rust 相同样例）", () => {
  it("主机一致 + 路径等于期望目标（含 .github）或用户名命名空间命中", () => {
    const github = entry("github", "jetsung");
    expect(mirrorBelongsTo(github, "h.example.com", "flowanvil/.github", "flowanvil", ".github")).toBe(true);
    expect(mirrorBelongsTo(github, "h.example.com", "jetsung/.github", "flowanvil", ".github")).toBe(true);
    expect(mirrorBelongsTo(github, "gitlab.example.com", "flowanvil/.github", "flowanvil", ".github")).toBe(false);
    expect(mirrorBelongsTo(github, "h.example.com", "someone/.github", "flowanvil", ".github")).toBe(false);
  });

  it("Codeup 三段路径：前缀/用户名命名空间命中", () => {
    const codeup = entry("codeup", "jetsung", "jetsung");
    expect(mirrorBelongsTo(codeup, "h.example.com", "jetsung/flowanvil/repo1", "flowanvil", "repo1")).toBe(true);
    expect(mirrorBelongsTo(codeup, "h.example.com", "other/jetsung/repo1", "flowanvil", "repo1")).toBe(true);
  });
});

describe("mirrorOwnedByPlatform（与 Rust 相同样例）", () => {
  it("主机一致即认领，不要求路径落在用户名命名空间下", () => {
    const github = { ...entry("github", "jetsung"), base_url: "https://api.github.com" };
    // 用户实例：framagit 的 zola-hive 已有镜像 github.com/idevsig/navhive，
    // 路径与期望目标（jetsung/zola-hive）完全不同——主机一致即认领并回填实际路径。
    expect(mirrorOwnedByPlatform(github, "github.com")).toBe(true);
    expect(mirrorOwnedByPlatform(github, "gitlab.example.com")).toBe(false);
  });

  it("全部平台同一规则：官方 base_url 归一化 git 主机后认领", () => {
    const cases: [PlatformView["platform_type"], string, string][] = [
      ["github", "https://api.github.com", "github.com"],
      ["atomgit", "https://api.atomgit.com/api/v5", "atomgit.com"],
      ["cnb", "https://api.cnb.cool", "cnb.cool"],
      ["codeup", "https://openapi-rdc.aliyuncs.com", "codeup.aliyun.com"],
      ["gitlab", "https://gitlab.com/api/v4", "gitlab.com"],
      ["gitea", "https://git.example.com/api/v1", "git.example.com"],
      ["forgejo", "https://forge.example.com/api/v1", "forge.example.com"],
    ];
    for (const [pt, baseUrl, host] of cases) {
      const target = { ...entry(pt, "jetsung"), base_url: baseUrl };
      expect(mirrorOwnedByPlatform(target, host)).toBe(true);
      expect(mirrorOwnedByPlatform(target, "other.example.com")).toBe(false);
    }
  });
});

describe("gitHost 与 parseMirrorTarget", () => {
  it("官方 API 主机映射 git 主机", () => {
    expect(
      gitHost({ ...entry("github", "u"), base_url: "https://api.github.com" }),
    ).toBe("github.com");
    expect(
      gitHost({ ...entry("codeup", "u"), base_url: "https://openapi-rdc.aliyuncs.com" }),
    ).toBe("codeup.aliyun.com");
    expect(gitHost(entry("gitea", "u"))).toBe("h.example.com");
  });

  it("解析镜像 URL 剥除凭据与 .git 后缀", () => {
    expect(parseMirrorTarget("https://u:tk@host/a/b.git")).toEqual(["host", "a/b"]);
    expect(parseMirrorTarget("https://tk@host/a/b")).toEqual(["host", "a/b"]);
    expect(parseMirrorTarget("https://host/a/b")).toEqual(["host", "a/b"]);
    expect(parseMirrorTarget("not-a-url")).toBeNull();
  });
});

describe("mirrorSettingsUrl（访问目标随页签推导）", () => {
  it("AtomGit /setting/mirror；Gitea /settings；GitLab repository 设置锚点；其他平台 null", () => {
    const owner = "jetsung";
    const repo = "demo";
    expect(mirrorSettingsUrl(entry("atomgit", "u"), owner, repo)).toBe(
      "https://h.example.com/jetsung/demo/setting/mirror",
    );
    expect(mirrorSettingsUrl(entry("gitea", "u"), owner, repo)).toBe(
      "https://h.example.com/jetsung/demo/settings",
    );
    expect(mirrorSettingsUrl(entry("forgejo", "u"), owner, repo)).toBe(
      "https://h.example.com/jetsung/demo/settings",
    );
    expect(mirrorSettingsUrl(entry("gitlab", "u"), owner, repo)).toBe(
      "https://h.example.com/jetsung/demo/-/settings/repository#js-push-remote-settings",
    );
    expect(mirrorSettingsUrl(entry("github", "u"), owner, repo)).toBeNull();
    expect(mirrorSettingsUrl(entry("codeup", "u"), owner, repo)).toBeNull();
  });
});

describe("existingMirrorTargetPath（已添加镜像的行显示实际路径）", () => {
  const codeup = entry("codeup", "jetsung", "jetsung");
  const mirror = (url: string): PushMirrorInfo => ({
    id: 1,
    url,
    force: false,
    is_private: false,
    number_of_failures: 0,
    created_at: null,
    remote_name: null,
    last_update_at: null,
  });

  it("从已添加镜像 URL 提取路径（剥域名、剥 .git）", () => {
    // 用户实例：Codeup 目标已添加 quota-watch 镜像，目标仓库应显示其实际路径而非推导值。
    expect(
      existingMirrorTargetPath(
        [mirror("https://codeup.aliyun.com/jetsung/jetsung/quota-watch.git")],
        { ...codeup, base_url: "https://openapi-rdc.aliyuncs.com/api", web_url: "https://codeup.aliyun.com" },
        "jetsung",
        "recur",
      ),
    ).toBe("jetsung/jetsung/quota-watch");
  });

  it("路径不含 .git 时原样提取", () => {
    expect(
      existingMirrorTargetPath(
        [mirror("https://h.example.com/jetsung/quota-watch")],
        codeup,
        "jetsung",
        "recur",
      ),
    ).toBe("jetsung/quota-watch");
  });

  it("用户实例：GitHub 行认领 github.com/idevsig/navhive 并回填实际路径", () => {
    // 主机一致即认领——路径 idevsig/navhive 与推导初值（jetsung/zola-hive）完全不同也回填。
    expect(
      existingMirrorTargetPath(
        [mirror("https://github.com/idevsig/navhive.git")],
        { ...entry("github", "jetsung"), base_url: "https://api.github.com" },
        "jetsung",
        "zola-hive",
      ),
    ).toBe("idevsig/navhive");
  });

  it("不属于该平台的镜像（主机不同）返回 null", () => {
    expect(
      existingMirrorTargetPath(
        [mirror("https://other.example.com/jetsung/quota-watch.git")],
        codeup,
        "jetsung",
        "recur",
      ),
    ).toBeNull();
  });

  it("空镜像列表返回 null", () => {
    expect(existingMirrorTargetPath([], codeup, "jetsung", "recur")).toBeNull();
  });
});

describe("applyOrgMap（组织映射仅替换首段）", () => {
  const map = [
    { from: "idev", to: "idevsig" },
    { from: "old", to: "new/sub" },
  ];

  it("命中：首段替换；多段归属仅首段替换", () => {
    expect(applyOrgMap("idev", map)).toBe("idevsig");
    expect(applyOrgMap("idev/team/repo", map)).toBe("idevsig/team/repo");
  });

  it("未命中、目标为空、空映射均原样", () => {
    expect(applyOrgMap("other/repo", map)).toBe("other/repo");
    expect(applyOrgMap("idev", [{ from: "idev", to: "  " }])).toBe("idev");
    expect(applyOrgMap("idev", [])).toBe("idev");
  });
});
