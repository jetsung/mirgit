import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import * as api from "./api";
import PlatformSidebar from "./components/PlatformSidebar";
import TopBar from "./components/TopBar";
import RepoTable from "./components/RepoTable";
import RepoTooltipCard, { supportsPushMirrors } from "./components/RepoTooltipCard";
import PlatformDialog from "./components/PlatformDialog";
import PlatformDeleteConfirm from "./components/PlatformDeleteConfirm";
import ProxyManagerDialog from "./components/ProxyManagerDialog";
import GlobalSettingsDialog from "./components/GlobalSettingsDialog";
import AboutDialog from "./components/AboutDialog";
import RepoEditDialog from "./components/RepoEditDialog";
import CreateTargetConfirm, {
  type CreateTargetConfirmState,
} from "./components/CreateTargetConfirm";
import RepoDeleteConfirm, { type RepoDeletePending } from "./components/RepoDeleteConfirm";
import PopoverMenu, { PopoverMenuItem } from "./components/PopoverMenu";
import Toast, { type ToastState } from "./components/Toast";
import {
  applyCheckRange,
  applySelectAll,
  computeSelectAllState,
  repoMatchesSearch,
  sortRepos,
  toggleRepoSort,
  type RepoSortColumn,
} from "./utils/repo-filter";
import BatchMirrorDialog, {
  batchItemKey,
  type BatchRunParams,
} from "./components/BatchMirrorDialog";
import {
  mirrorSettingsUrl,
  normalizeCodeupTargetPath,
  splitRepoPath,
} from "./utils/mirror-path";
import type {
  ConfigView,
  PlatformView,
  PushMirrorInfo,
  RepoSummary,
} from "./types";
import "./App.css";

/**
 * 主窗体：三栏布局 + 弹窗群 + toast + 事件订阅。
 * 后端持有业务快照（配置/缓存/任务标志），前端持有 UI 草稿（选中、搜索、排序、弹窗）。
 */
export default function App() {
  // ----- 配置与选择 -----
  const [config, setConfig] = useState<ConfigView>({ platforms: [], proxies: [] });
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [repos, setRepos] = useState<RepoSummary[]>([]);
  const [loading, setLoading] = useState(false);
  const [repoDeleting, setRepoDeleting] = useState(false);
  const [message, setMessage] = useState<string | null>(null);

  // ----- 仓库表草稿 -----
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<{ column: RepoSortColumn; ascending: boolean } | null>(null);
  const [selectedRepo, setSelectedRepo] = useState<RepoSummary | null>(null);
  const [hoverRepo, setHoverRepo] = useState<{
    repo: RepoSummary;
    x: number;
    y: number;
  } | null>(null);
  const [rowMenu, setRowMenu] = useState<{ repo: RepoSummary; anchor: HTMLElement } | null>(null);
  // 批量操作集：仓库表勾选（按 full_name 键控，搜索过滤不清除）与 Shift 圈定起点（可见行序）。
  const [checkedRepos, setCheckedRepos] = useState<Record<string, boolean>>({});
  const [checkAnchor, setCheckAnchor] = useState<number | null>(null);
  const [batchMirrorOpen, setBatchMirrorOpen] = useState(false);
  // 批次执行状态（驱动器回写弹窗状态矩阵与汇总）。
  const [batchRunning, setBatchRunning] = useState(false);
  const [batchStatus, setBatchStatus] = useState<Record<string, "running" | "ok" | "failed" | "skipped">>({});
  const [batchSummary, setBatchSummary] = useState<string | null>(null);
  // 批次驱动器挂起等待的事件 resolver（同一时刻仅一项执行，事件归属确定）。
  const batchOpResolverRef = useRef<((ok: boolean) => void) | null>(null);
  const batchRepoCheckRef = useRef<((exists: boolean) => void) | null>(null);
  const [maximized, setMaximized] = useState(false);

  // ----- 弹窗状态 -----
  const [platformDialog, setPlatformDialog] = useState<{ mode: "add" | "edit"; platform: PlatformView | null } | null>(null);
  const [platformDelete, setPlatformDelete] = useState<PlatformView | null>(null);
  const [proxyManagerOpen, setProxyManagerOpen] = useState(false);
  const [globalSettingsOpen, setGlobalSettingsOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [aboutVersion, setAboutVersion] = useState("0.1.0");
  const [repoEditOpen, setRepoEditOpen] = useState(false);
  const [mirrors, setMirrors] = useState<PushMirrorInfo[] | null>(null);
  const [mirrorsLoading, setMirrorsLoading] = useState(false);
  const [mirrorApplying, setMirrorApplying] = useState(false);
  const [createTarget, setCreateTarget] = useState<CreateTargetConfirmState | null>(null);
  const [repoDeletePending, setRepoDeletePending] = useState<RepoDeletePending | null>(null);

  const [toast, setToast] = useState<ToastState | null>(null);

  const selectedPlatform = config.platforms.find((p) => p.id === selectedId) ?? null;
  const selectedPlatformRef = useRef<PlatformView | null>(null);
  selectedPlatformRef.current = selectedPlatform;

  const showToast = useCallback((m: string, kind: ToastState["kind"]) => {
    setToast({ message: m, kind });
    setMessage(m);
  }, []);

  const showError = useCallback(
    (m: string) => showToast(m, "error"),
    [showToast],
  );

  // ----- 平台列表拖拽排序（乐观更新，落盘失败回滚） -----
  const reorderPlatforms = useCallback(
    (fromId: string, toId: string) => {
      const ids = config.platforms.map((p) => p.id);
      const from = ids.indexOf(fromId);
      const to = ids.indexOf(toId);
      if (from < 0 || to < 0 || from === to) return;
      ids.splice(to, 0, ids.splice(from, 1)[0]);
      const prev = config.platforms;
      const byId = new Map(prev.map((p) => [p.id, p]));
      const reordered = ids.map((id) => byId.get(id)!);
      setConfig((c) => ({ ...c, platforms: reordered }));
      api.reorderPlatforms(ids).catch((e) => {
        // 落盘失败：回滚内存顺序并提示。
        setConfig((c) => ({ ...c, platforms: prev }));
        showError(String(e));
      });
    },
    [config.platforms, showError],
  );

  // ----- 初始加载：配置 + 选中状态恢复 + 仓库缓存视图 -----
  // 后端 selected_platform_id 是选中状态的真源：页面重载（WebView「重新加载」）后
  // 前端状态清空，据此恢复平台选择，避免「平台未选择却有列表」的不一致。
  useEffect(() => {
    (async () => {
      try {
        const cfg = await api.getConfig();
        setConfig(cfg);
        const selected = await api.getSelectedPlatform();
        if (selected) setSelectedId(selected);
        const rs = await api.getRepos();
        setRepos(rs);
      } catch (e) {
        showError(String(e));
      }
    })();
  }, [showError]);

  // 关于弹窗版本号（编译期版本经 Tauri core API）。
  useEffect(() => {
    if (!aboutOpen) return;
    import("@tauri-apps/api/app")
      .then((m) => m.getVersion())
      .then(setAboutVersion)
      .catch(() => setAboutVersion("0.1.0"));
  }, [aboutOpen]);

  // ----- 事件订阅（后台任务结果推送） -----
  useEffect(() => {
    const unlisteners: Array<Promise<() => void>> = [
      api.onProgress((p) => showToast(p.message, "sticky")),
      api.onReposLoaded((e) => {
        setLoading(false);
        setRepos(e.repos);
        showToast(`已加载 ${e.repos.length} 个仓库`, "success");
      }),
      api.onRepoDetailsLoaded((e) => {
        // 详情仅同步列表行内容字段；正在编辑的草稿由 RepoEditDialog 自行保护。
        setRepos((prev) =>
          prev.map((r) =>
            r.owner === e.details.owner && r.name === e.details.name
              ? {
                  ...r,
                  description: e.details.description,
                  website: e.details.website,
                  private: e.details.private,
                  updated_at: e.details.updated_at,
                }
              : r,
          ),
        );
      }),
      api.onRepoUpdated((e) => {
        setRepos((prev) =>
          prev.map((r) =>
            r.owner === e.details.owner && r.name === e.details.name
              ? {
                  ...r,
                  description: e.details.description,
                  website: e.details.website,
                  private: e.details.private,
                  updated_at: e.details.updated_at,
                }
              : r,
          ),
        );
      }),
      api.onRepoDeleted((e) => {
        setRepoDeleting(false);
        setRepos((prev) =>
          prev.filter((r) => !(r.owner === e.owner && r.name === e.name)),
        );
        if (selectedRepo && selectedRepo.owner === e.owner && selectedRepo.name === e.name) {
          setSelectedRepo(null);
        }
      }),
      api.onMirrorsLoaded((e) => {
        setMirrorsLoading(false);
        setMirrors(e.mirrors);
        if (e.source === "action") {
          setMirrorApplying(false);
          showToast("镜像列表已更新", "success");
        }
      }),
      api.onTargetRepoChecked((e) => {
        // 批次驱动器挂起等待时优先消费本事件（同一时刻仅一项执行），不走单条确认窗流程。
        if (batchRepoCheckRef.current) {
          const resolve = batchRepoCheckRef.current;
          batchRepoCheckRef.current = null;
          resolve(e.exists);
          return;
        }
        const target = config.platforms.find((p) => p.id === e.target_platform_id);
        if (!target) return;
        if (e.exists) {
          const [owner, repoName] = splitRepoPath(e.path, target.username);
          setToast({
            message: `仓库 ${owner}/${repoName} 已存在于 ${target.name}，无需创建`,
            kind: "success",
          });
        } else {
          // 「检测中…」的 sticky toast 需主动撤掉，否则一直悬在确认窗下。
          setToast(null);
          setCreateTarget({ target, path: e.path, description: e.description });
        }
      }),
      api.onOperationResult((e) => {
        // 批次驱动器挂起等待时优先消费本事件（行归属由串行互斥保证）。
        if (batchOpResolverRef.current) {
          const resolve = batchOpResolverRef.current;
          batchOpResolverRef.current = null;
          resolve(e.ok);
        }
        // 任何操作结果到达即代表后台操作结束：复位删除/镜像执行中标志
        // （镜像增删成功但列表拉取失败时不推送 mirrors-loaded，靠本事件复位防锁死）。
        setRepoDeleting(false);
        setMirrorApplying(false);
        // 刷新失败时后端不发 repos-loaded，只发本事件——loading 必须在此复位，
        // 否则刷新按钮永久禁用（如请求超时后按钮卡死）。
        setLoading(false);
        if (e.ok) showToast(e.message, "success");
        else showError(e.message);
      }),
    ];
    return () => {
      unlisteners.forEach((p) => p.then((un) => un()).catch(() => {}));
    };
  }, [config.platforms, selectedRepo, showError, showToast]);

  // ----- 窗口最大化监听（描述完整折行判定） -----
  useEffect(() => {
    const update = () => {
      setMaximized(
        window.innerWidth >= window.screen.width - 8 &&
          window.innerHeight >= window.screen.height - 8,
      );
    };
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, []);

  // ----- 搜索过滤与排序（切平台清空搜索） -----
  const filteredRepos = useMemo(() => {
    const matched = repos.filter((r) => repoMatchesSearch(r, search));
    return sortRepos(matched, sort?.column ?? null, sort?.ascending ?? true);
  }, [repos, search, sort]);

  // 仓库勾选（批量操作集）：普通单击翻转该行；Shift+单击圈定起点到当前行（含两端）。
  // 按当前可见行序（过滤排序后）圈定，键控 full_name，搜索过滤不清除、切平台清空。
  const toggleRepoCheck = useCallback(
    (repo: RepoSummary, shiftKey: boolean) => {
      const visible = filteredRepos.map((r) => r.full_name);
      const index = visible.indexOf(repo.full_name);
      if (index < 0) return;
      if (shiftKey) {
        setCheckedRepos((prev) => applyCheckRange(visible, checkAnchor, index, prev));
        setCheckAnchor(index);
        return;
      }
      setCheckedRepos((prev) => ({
        ...prev,
        [repo.full_name]: !(prev[repo.full_name] === true),
      }));
      setCheckAnchor(index);
    },
    [filteredRepos, checkAnchor],
  );

  // 表头全选三态（纯派生）：只看过滤后可见行的勾选情况，勾选集任何变化自动联动。
  const visibleNames = useMemo(
    () => filteredRepos.map((r) => r.full_name),
    [filteredRepos],
  );
  const selectAllState = useMemo(
    () => computeSelectAllState(visibleNames, checkedRepos),
    [visibleNames, checkedRepos],
  );
  // 全选切换：全选/半选态点击 → 取消可见行勾选；未选态点击 → 勾选全部可见行。
  const toggleSelectAll = useCallback(() => {
    setCheckedRepos((prev) =>
      applySelectAll(visibleNames, prev, selectAllState === "none"),
    );
  }, [visibleNames, selectAllState]);

  // ----- 批量设置镜像：逐仓库逐平台串行批次驱动器（design.md 决策 4-7） -----
  // 每项复用单条命令链路（节流排队 + 总超时）；行间 await 本项结果事件
  // （同一时刻仅一项执行，事件归属由互斥保证）；单项失败不中断批次。
  const runBatch = useCallback(
    async (params: BatchRunParams) => {
      setBatchRunning(true);
      setBatchStatus({});
      setBatchSummary(null);
      const total = params.items.length;
      let ok = 0;
      let failed = 0;
      let skipped = 0;
      // 批次涉及的仓库（结束后刷新镜像缓存）。
      const touched = new Map<string, { owner: string; path: string }>();
      try {
        for (let i = 0; i < total; i++) {
          const item = params.items[i];
          const key = batchItemKey(item.repo.full_name, item.platform.id);
          const repoPath = item.repo.path || item.repo.name;
          touched.set(item.repo.full_name, { owner: item.repo.owner, path: repoPath });
          setBatchStatus((prev) => ({ ...prev, [key]: "running" }));
          showToast(`正在批量处理第 ${i + 1}/${total} 项…`, "sticky");
          // 仅更新密钥：无镜像的项跳过（不发任何平台请求）。
          if (params.mode === "update-secrets" && item.ref === null) {
            setBatchStatus((prev) => ({ ...prev, [key]: "skipped" }));
            skipped++;
            continue;
          }
          // 建仓（仅添加模式勾选且需要新增镜像的项）：先检测存在性，缺失则创建。
          if (params.createRepo && params.mode !== "update-secrets" && item.ref === null) {
            const exists = await new Promise<boolean>((resolve) => {
              batchRepoCheckRef.current = resolve;
              void api.checkTargetRepo(
                item.platform.id,
                item.path,
                item.repo.description ?? "",
              );
            });
            if (!exists) {
              const created = await new Promise<boolean>((resolve) => {
                batchOpResolverRef.current = resolve;
                void api.createTargetRepo(
                  item.platform.id,
                  item.path,
                  params.visibility === "private",
                  item.repo.description ?? "",
                );
              });
              if (!created) {
                setBatchStatus((prev) => ({ ...prev, [key]: "failed" }));
                failed++;
                continue;
              }
            }
            // 已存在：跳过创建，继续镜像操作。
          }
          // 已有镜像：先删后加（用本次组装的凭据重建）。
          if (item.ref !== null) {
            const delOk = await new Promise<boolean>((resolve) => {
              batchOpResolverRef.current = resolve;
              void api.removeMirror(item.ref!, item.repo.owner, repoPath);
            });
            if (!delOk) {
              setBatchStatus((prev) => ({ ...prev, [key]: "failed" }));
              failed++;
              continue;
            }
          }
          const addOk = await new Promise<boolean>((resolve) => {
            batchOpResolverRef.current = resolve;
            void api.addMirror(item.platform.id, item.path, item.repo.owner, repoPath);
          });
          setBatchStatus((prev) => ({ ...prev, [key]: addOk ? "ok" : "failed" }));
          if (addOk) ok++;
          else failed++;
        }
      } finally {
        setBatchRunning(false);
        setBatchSummary(`成功 ${ok}、失败 ${failed}、跳过 ${skipped}`);
        showToast(
          failed > 0
            ? `批量镜像完成：成功 ${ok}、失败 ${failed}、跳过 ${skipped}`
            : `批量镜像完成：成功 ${ok}、跳过 ${skipped}`,
          failed > 0 ? "error" : "success",
        );
        // 刷新受影响仓库的镜像缓存（list_mirrors 事件回写仓库缓存）。
        for (const { owner, path } of touched.values()) {
          void api.listMirrors(owner, path);
        }
      }
    },
    [showToast],
  );

  // ----- 平台选择（不自动拉取） -----
  const selectPlatform = useCallback(
    async (id: string) => {
      if (id === selectedId) return;
      setSelectedId(id);
      setSearch("");
      setSort(null);
      setSelectedRepo(null);
      // 批量操作集随平台切换清空（跨平台的仓库集无意义）。
      setCheckedRepos({});
      setCheckAnchor(null);
      try {
        await api.selectPlatform(id);
        const rs = await api.getRepos();
        setRepos(rs);
        // 切换平台是轻量操作：不弹 toast（toast 会冻结交互 4 秒，打断连续切换），
        // 仅顶栏瞬时消息提示缓存状态；toast 只由「刷新」等触发。
        const name = config.platforms.find((p) => p.id === id)?.name ?? "";
        setMessage(
          rs.length > 0
            ? `已选择平台 "${name}"（缓存 ${rs.length} 个仓库），点击刷新更新`
            : `已选择平台 "${name}"，点击刷新加载仓库`,
        );
      } catch (e) {
        showError(String(e));
      }
    },
    [selectedId, config.platforms, showError],
  );

  // ----- 刷新（删除进行中互斥；进行中用 sticky toast 冻结底层交互，结果 toast 顶替） -----
  const refresh = useCallback(async () => {
    if (!selectedId) return;
    setLoading(true);
    showToast("正在刷新仓库列表…", "sticky");
    try {
      await api.refreshRepos(selectedId);
    } catch (e) {
      setLoading(false);
      showError(String(e));
    }
  }, [selectedId, showToast, showError]);

  // ----- 仓库行操作 -----
  const selectRepo = useCallback(
    (repo: RepoSummary) => {
      setSelectedRepo(repo);
      api.fetchRepoDetails(repo.owner, repo.name).catch((e) => showError(String(e)));
    },
    [showError],
  );

  // ----- 镜像操作 -----
  const sourcePath = selectedRepo ? (selectedRepo.path !== "" ? selectedRepo.path : selectedRepo.name) : "";

  const openRepoEdit = useCallback(
    async (repo: RepoSummary) => {
      setSelectedRepo(repo);
      setRepoEditOpen(true);
      setMirrors(null);
      setMirrorsLoading(false);
      const platform = selectedPlatformRef.current;
      if (platform && supportsPushMirrors(platform.platform_type)) {
        setMirrorsLoading(true);
        try {
          await api.listMirrors(repo.owner, repo.path !== "" ? repo.path : repo.name);
        } catch (e) {
          setMirrorsLoading(false);
          showError(String(e));
        }
      }
    },
    [showError],
  );

  const handleMirrorAdd = useCallback(
    (target: PlatformView, path: string) => {
      if (!selectedRepo) return;
      setMirrorApplying(true);
      showToast(`正在为 ${target.name} 创建推送镜像…`, "sticky");
      api
        .addMirror(target.id, path, selectedRepo.owner, sourcePath)
        .catch((e) => {
          setMirrorApplying(false);
          showError(String(e));
        });
    },
    [selectedRepo, sourcePath, showToast, showError],
  );

  const handleMirrorRemove = useCallback(
    (target: PlatformView, mirrorRef: string) => {
      if (!selectedRepo) return;
      setMirrorApplying(true);
      showToast(`正在移除 ${target.name} 的推送镜像…`, "sticky");
      api
        .removeMirror(mirrorRef, selectedRepo.owner, sourcePath)
        .catch((e) => {
          setMirrorApplying(false);
          showError(String(e));
        });
    },
    [selectedRepo, sourcePath, showToast, showError],
  );

  const handleMirrorCreate = useCallback(
    (target: PlatformView, rawPath: string) => {
      // Codeup 行路径规范化后检测存在性；载荷携带源仓库描述（后端组装）。
      const path = normalizeCodeupTargetPath(target, rawPath, target.username);
      setToast({
        message: `正在检测 ${target.name} 的仓库 ${path}…`,
        kind: "sticky",
      });
      api
        .checkTargetRepo(target.id, path, selectedRepo?.description ?? "")
        .catch((e) => showError(String(e)));
    },
    [selectedRepo, showError],
  );

  const handleCreateTarget = useCallback(
    (privated: boolean) => {
      const draft = createTarget;
      setCreateTarget(null);
      if (!draft) return;
      showToast(
        `正在在 ${draft.target.name} 创建仓库 ${draft.path}…`,
        "sticky",
      );
      api
        .createTargetRepo(draft.target.id, draft.path, privated, draft.description)
        .catch((e) => showError(String(e)));
    },
    [createTarget, showToast, showError],
  );

  // ----- 平台保存（名称唯一等校验在后端） -----
  const savePlatform = useCallback(
    async (draft: Parameters<typeof api.savePlatform>[0]) => {
      const view = await api.savePlatform(draft);
      setConfig(await api.getConfig());
      showToast(`已保存平台「${view.name}」`, "success");
      setPlatformDialog(null);
    },
    [showToast],
  );

  const deletePlatformConfirm = useCallback(
    async (platform: PlatformView) => {
      try {
        await api.deletePlatform(platform.id);
        const cfg = await api.getConfig();
        setConfig(cfg);
        if (selectedId === platform.id) {
          setSelectedId(null);
          setRepos([]);
        }
        showToast(`已删除平台「${platform.name}」`, "success");
      } catch (e) {
        showError(String(e));
      } finally {
        setPlatformDelete(null);
      }
    },
    [selectedId, showToast, showError],
  );

  // ----- 仓库删除（确认窗确认后才发 DELETE） -----
  const confirmDeleteRepo = useCallback(() => {
    const draft = repoDeletePending;
    setRepoDeletePending(null);
    if (!draft) return;
    setRepoDeleting(true);
    showToast(`正在删除仓库 ${draft.owner}/${draft.name} …`, "sticky");
    api.deleteRepo(draft.owner, draft.name).catch((e) => {
      setRepoDeleting(false);
      showError(String(e));
    });
  }, [repoDeletePending, showToast, showError]);

  // ----- 悬停卡片定位 -----
  const hoverCard = hoverRepo && (
    <div
      style={{ position: "fixed", left: hoverRepo.x, top: hoverRepo.y }}
      onMouseLeave={() => setHoverRepo(null)}
    >
      <RepoTooltipCard
        repo={hoverRepo.repo}
        supportsMirror={supportsPushMirrors(selectedPlatform?.platform_type ?? "gitea")}
        webUrl={
          selectedPlatform && selectedPlatform.web_url
            ? `${selectedPlatform.web_url.replace(/\/+$/, "")}/${hoverRepo.repo.owner}/${hoverRepo.repo.path || hoverRepo.repo.name}`
            : null
        }
      />
    </div>
  );

  // 源平台仓库网页地址（RepoEditDialog 的「访问」目标推导）。
  const repoWebUrl = useMemo(() => {
    if (!selectedPlatform || !selectedRepo) return null;
    const base = selectedPlatform.web_url.replace(/\/+$/, "");
    if (base === "") return null;
    return `${base}/${selectedRepo.owner}/${selectedRepo.path || selectedRepo.name}`;
  }, [selectedPlatform, selectedRepo]);

  const mirrorSettings = useMemo(() => {
    if (!selectedPlatform || !selectedRepo) return null;
    return mirrorSettingsUrl(
      selectedPlatform,
      selectedRepo.owner,
      selectedRepo.path || selectedRepo.name,
    );
  }, [selectedPlatform, selectedRepo]);

  return (
    <div className="app-shell">
      <PlatformSidebar
        platforms={config.platforms}
        selectedId={selectedId}
        onSelect={(id) => selectPlatform(id)}
        onReorder={reorderPlatforms}
        onVisit={(p) => p.web_url && api.openInBrowser(p.web_url).catch((e) => showError(String(e)))}
        onEdit={(p) => setPlatformDialog({ mode: "edit", platform: p })}
        onDelete={(p) => setPlatformDelete(p)}
        onAdd={() => setPlatformDialog({ mode: "add", platform: null })}
        onOpenProxyManager={() => setProxyManagerOpen(true)}
        onOpenGlobalSettings={() => setGlobalSettingsOpen(true)}
        onOpenAbout={() => setAboutOpen(true)}
      />

      <div className="app-main">
        <TopBar
          platformName={selectedPlatform?.name ?? null}
          loading={loading}
          repoDeleting={repoDeleting}
          message={message}
          onRefresh={() => refresh()}
        />

        <div className="repo-toolbar">
          <input
            type="search"
            className="repo-search"
            placeholder="搜索仓库（路径 / 描述 / 公开·私有 public·private）"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          <span className="repo-count">
            {search.trim() === ""
              ? `${repos.length} 个仓库`
              : `匹配 ${filteredRepos.length} / ${repos.length}`}
          </span>
          <button
            type="button"
            className="batch-mirror-btn"
            disabled={Object.values(checkedRepos).every((v) => !v)}
            title="为勾选的仓库批量设置推送镜像"
            onClick={() => setBatchMirrorOpen(true)}
          >
            批量设置镜像
          </button>
        </div>

        <RepoTable
          repos={filteredRepos}
          maximized={maximized}
          selectedFullName={selectedRepo?.full_name ?? null}
          onSelectRepo={selectRepo}
          checkedSet={checkedRepos}
          onToggleCheck={toggleRepoCheck}
          selectAll={selectAllState}
          onToggleSelectAll={toggleSelectAll}
          onRepoContextMenu={(repo, anchor) => {
            // 右键打开上下文菜单时同步关闭悬停详情卡片。
            setHoverRepo(null);
            setRowMenu({ repo, anchor });
          }}
          onSortClick={(key) => setSort((cur) => toggleRepoSort(cur, key))}
          sortState={sort}
          renderNameCell={(repo) => (
            <span
              onMouseEnter={(e) => {
                const rect = e.currentTarget.getBoundingClientRect();
                setHoverRepo({ repo, x: rect.right + 8, y: rect.top });
              }}
              onMouseLeave={() => setHoverRepo(null)}
            >
              {repo.full_name}
            </span>
          )}
        />
      </div>

      {/* 仓库名右键菜单：访问 / 编辑 / 删除（删除只打开确认窗）。 */}
      <PopoverMenu
        open={rowMenu !== null}
        anchor={rowMenu?.anchor ?? null}
        onRequestClose={() => setRowMenu(null)}
      >
        <PopoverMenuItem
          label="访问"
          onSelect={() => {
            const { repo } = rowMenu!;
            setRowMenu(null);
            const base = selectedPlatform?.web_url.replace(/\/+$/, "") ?? "";
            if (base !== "") {
              api
                .openInBrowser(`${base}/${repo.owner}/${repo.path || repo.name}`)
                .catch((e) => showError(String(e)));
            }
          }}
        />
        <PopoverMenuItem
          label="编辑"
          onSelect={() => {
            const { repo } = rowMenu!;
            setRowMenu(null);
            openRepoEdit(repo);
          }}
        />
        <PopoverMenuItem
          label="删除"
          onSelect={() => {
            const { repo } = rowMenu!;
            setRowMenu(null);
            // 只打开确认窗：确认才发 DELETE。
            const groupUrl =
              selectedPlatform?.platform_type === "cnb"
                ? `${(selectedPlatform.web_url || "").replace(/\/+$/, "")}/${repo.owner.split("/")[0]}/-/settings/groupControl`
                : null;
            setRepoDeletePending({
              owner: repo.owner,
              name: repo.name,
              full_name: repo.full_name,
            });
            void groupUrl;
          }}
        />
      </PopoverMenu>

      {hoverCard}

      {/* 弹窗群 */}
      <PlatformDialog
        open={platformDialog !== null}
        platform={platformDialog?.platform ?? null}
        proxies={config.proxies}
        onSave={savePlatform}
        onCancel={() => setPlatformDialog(null)}
      />
      <PlatformDeleteConfirm
        open={platformDelete !== null}
        platform={platformDelete}
        onConfirm={deletePlatformConfirm}
        onCancel={() => setPlatformDelete(null)}
      />
      <ProxyManagerDialog
        open={proxyManagerOpen}
        proxies={config.proxies}
        onAdd={async (name, url) => {
          const proxies = await api.addProxy(name, url);
          setConfig((c) => ({ ...c, proxies }));
        }}
        onDelete={async (proxyId) => {
          const proxies = await api.deleteProxy(proxyId);
          setConfig((c) => ({ ...c, proxies }));
          showToast("已删除代理并解除平台绑定", "success");
        }}
        onClose={() => setProxyManagerOpen(false)}
      />
      <GlobalSettingsDialog
        open={globalSettingsOpen}
        onClose={() => setGlobalSettingsOpen(false)}
        onSaved={(s) =>
          showToast(`全局设置已保存：请求超时 ${s.request_timeout_secs} 秒`, "success")
        }
      />
      <BatchMirrorDialog
        open={batchMirrorOpen}
        repos={repos.filter((r) => checkedRepos[r.full_name] === true)}
        platforms={config.platforms}
        sourcePlatformId={selectedId ?? ""}
        batchRunning={batchRunning}
        batchStatus={batchStatus}
        batchSummary={batchSummary}
        onClose={() => setBatchMirrorOpen(false)}
        onRun={runBatch}
      />
      <AboutDialog
        open={aboutOpen}
        version={aboutVersion}
        onClose={() => setAboutOpen(false)}
      />
      <RepoEditDialog
        open={repoEditOpen}
        repo={selectedRepo}
        supportsMirror={
          supportsPushMirrors(selectedPlatform?.platform_type ?? "gitea") && mirrorSettings !== null
        }
        repoUrl={repoWebUrl}
        mirrorSettingsUrl={mirrorSettings}
        onSave={async (owner, name, update) => {
          await api.updateRepo(owner, name, update);
          showToast(`仓库 ${owner}/${name} 已更新到平台并同步`, "success");
        }}
        onVisit={(url) => api.openInBrowser(url).catch((e) => showError(String(e)))}
        onClose={() => setRepoEditOpen(false)}
        sourcePlatformId={selectedId}
        platforms={config.platforms}
        mirrors={mirrors}
        mirrorsLoading={mirrorsLoading}
        mirrorApplying={mirrorApplying}
        onMirrorRefresh={() => {
          if (!selectedRepo) return;
          setMirrorsLoading(true);
          api
            .listMirrors(selectedRepo.owner, sourcePath)
            .catch((e) => {
              setMirrorsLoading(false);
              showError(String(e));
            });
        }}
        onMirrorAdd={handleMirrorAdd}
        onMirrorRemove={handleMirrorRemove}
        onMirrorCreate={handleMirrorCreate}
      />
      <CreateTargetConfirm
        draft={createTarget}
        onConfirm={handleCreateTarget}
        onCancel={() => setCreateTarget(null)}
      />
      <RepoDeleteConfirm
        draft={repoDeletePending}
        platformName={selectedPlatform?.name ?? ""}
        platformType={selectedPlatform?.platform_type ?? "gitea"}
        groupControlUrl={
          selectedPlatform?.platform_type === "cnb" && repoDeletePending
            ? `${(selectedPlatform.web_url || "").replace(/\/+$/, "")}/${repoDeletePending.owner.split("/")[0]}/-/settings/groupControl`
            : null
        }
        deleting={repoDeleting}
        onConfirm={confirmDeleteRepo}
        onCancel={() => setRepoDeletePending(null)}
        onVisit={(url) => api.openInBrowser(url).catch((e) => showError(String(e)))}
      />

      <Toast toast={toast} onClose={() => setToast(null)} />
    </div>
  );
}
