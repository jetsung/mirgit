import { useRef, useState } from "react";
import type { PlatformView } from "../types";
import { PLATFORM_TYPE_DISPLAY } from "../types";
import PopoverMenu, { PopoverMenuItem } from "./PopoverMenu";
import "./platform-sidebar.css";

/**
 * 左侧平台栏：
 * - 每个平台一行可选中条目（文本 `名称 (类型)`），无行内常显按钮；
 * - 右键打开上下文菜单（访问/编辑/删除；站点地址为空时「访问」置灰）；
 * - 选中平台后下方信息块：站点 / API / 令牌（脱敏，仅末 4 位），字段名加粗、值弱化、允许换行；
 * - 「添加平台」位于滚动区内容末尾（无选中平台时紧跟列表/空态之后）；
 * - 侧栏宽度可拖拽调整：最小 200、最大不超过主窗体宽度的 1/3；
 * - 左下角固定三横线设置按钮（不随列表长度移动），浮出「代理设置 / 关于」菜单。
 */
export interface PlatformSidebarProps {
  platforms: PlatformView[];
  selectedId: string | null;
  onSelect: (id: string) => void;
  onVisit: (platform: PlatformView) => void;
  onEdit: (platform: PlatformView) => void;
  onDelete: (platform: PlatformView) => void;
  onAdd: () => void;
  onOpenProxyManager: () => void;
  onOpenGlobalSettings: () => void;
  onOpenAbout: () => void;
  /** 拖拽排序：把 fromId 平台移动到 toId 平台的位置（父层负责重排与落盘）。 */
  onReorder: (fromId: string, toId: string) => void;
}

const SIDEBAR_MIN_WIDTH = 200;

export default function PlatformSidebar({
  platforms,
  selectedId,
  onSelect,
  onVisit,
  onEdit,
  onDelete,
  onAdd,
  onOpenProxyManager,
  onOpenGlobalSettings,
  onOpenAbout,
  onReorder,
}: PlatformSidebarProps) {
  const [width, setWidth] = useState(260);
  const [contextMenu, setContextMenu] = useState<{
    platform: PlatformView;
    anchor: HTMLElement;
  } | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const settingsAnchorRef = useRef<HTMLButtonElement | null>(null);
  // 拖拽排序状态：draggingId=正在拖动的条目；dragOverId=悬停目标（显示插入位置指示）。
  const [draggingId, setDraggingId] = useState<string | null>(null);
  const [dragOverId, setDragOverId] = useState<string | null>(null);

  const selected = platforms.find((p) => p.id === selectedId) ?? null;
  const maxWidth = Math.floor(window.innerWidth / 3);
  const clampedWidth = Math.min(Math.max(width, SIDEBAR_MIN_WIDTH), Math.max(maxWidth, SIDEBAR_MIN_WIDTH));

  // 宽度拖拽：200 ~ 主窗体宽度的 1/3。
  const startDrag = (e: React.MouseEvent) => {
    e.preventDefault();
    const startX = e.clientX;
    const startWidth = clampedWidth;
    const onMove = (ev: MouseEvent) => {
      const next = Math.min(
        Math.max(startWidth + ev.clientX - startX, SIDEBAR_MIN_WIDTH),
        Math.max(maxWidth, SIDEBAR_MIN_WIDTH),
      );
      setWidth(next);
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const closeContextMenu = () => setContextMenu(null);
  const closeSettings = () => setSettingsOpen(false);

  return (
    <aside className="platform-sidebar" style={{ width: clampedWidth }}>
      <div className="sidebar-scroll">
        <ul className="platform-list">
          {platforms.map((p) => (
            <li
              key={p.id}
              draggable
              onDragStart={(e) => {
                // dataTransfer 必须写入数据，Firefox/WebView 才会启动拖拽。
                e.dataTransfer.effectAllowed = "move";
                e.dataTransfer.setData("text/plain", p.id);
                setDraggingId(p.id);
              }}
              onDragOver={(e) => {
                if (draggingId === null || draggingId === p.id) return;
                e.preventDefault(); // 允许放置
                e.dataTransfer.dropEffect = "move";
                setDragOverId(p.id);
              }}
              onDrop={(e) => {
                e.preventDefault();
                const fromId = draggingId ?? e.dataTransfer.getData("text/plain");
                if (fromId && fromId !== p.id) onReorder(fromId, p.id);
                setDraggingId(null);
                setDragOverId(null);
              }}
              onDragEnd={() => {
                setDraggingId(null);
                setDragOverId(null);
              }}
              className={
                "platform-item" +
                (draggingId === p.id ? " dragging" : "") +
                (dragOverId === p.id && draggingId !== p.id ? " drag-over" : "")
              }
            >
              <button
                type="button"
                className={
                  "platform-row" + (p.id === selectedId ? " selected" : "")
                }
                onClick={() => onSelect(p.id)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  setContextMenu({ platform: p, anchor: e.currentTarget });
                }}
              >
                {p.name} ({PLATFORM_TYPE_DISPLAY[p.platform_type]})
              </button>
            </li>
          ))}
          {platforms.length === 0 && (
            <li className="sidebar-empty">尚无平台，点击下方「添加平台」开始</li>
          )}
        </ul>

        {selected && (
          <div className="platform-info">
            <div className="info-field">
              <span className="info-name">站点</span>
              <span className="info-value">{selected.web_url || "（未填写）"}</span>
            </div>
            <div className="info-field">
              <span className="info-name">API</span>
              <span className="info-value">{selected.base_url || "（未填写）"}</span>
            </div>
            <div className="info-field">
              <span className="info-name">令牌</span>
              <span className="info-value">{selected.masked_token || "（未填写）"}</span>
            </div>
          </div>
        )}
      </div>

      {/* 右键上下文菜单：访问（web_url 为空置灰）/ 编辑 / 删除。 */}
      <PopoverMenu
        open={contextMenu !== null}
        anchor={contextMenu?.anchor ?? null}
        onRequestClose={closeContextMenu}
      >
        <PopoverMenuItem
          label="访问"
          disabled={!contextMenu?.platform.web_url}
          onSelect={() => {
            closeContextMenu();
            if (contextMenu) onVisit(contextMenu.platform);
          }}
        />
        <PopoverMenuItem
          label="编辑"
          onSelect={() => {
            closeContextMenu();
            if (contextMenu) onEdit(contextMenu.platform);
          }}
        />
        <PopoverMenuItem
          label="删除"
          onSelect={() => {
            closeContextMenu();
            if (contextMenu) onDelete(contextMenu.platform);
          }}
        />
      </PopoverMenu>

      {/* 左下角三横线设置菜单：固定在侧栏底部，不随列表长度移动。 */}
      <div className="sidebar-settings">
        <button
          type="button"
          ref={settingsAnchorRef}
          className={"settings-button" + (settingsOpen ? " open" : "")}
          aria-label="设置"
          onClick={() => setSettingsOpen((v) => !v)}
        >
          <span className="hamburger-line" />
          <span className="hamburger-line" />
          <span className="hamburger-line" />
        </button>
        <PopoverMenu
          open={settingsOpen}
          anchor={settingsAnchorRef.current}
          direction="up"
          onRequestClose={closeSettings}
        >
          <PopoverMenuItem
            label="添加平台"
            onSelect={() => {
              closeSettings();
              onAdd();
            }}
          />
          <PopoverMenuItem
            label="代理设置"
            onSelect={() => {
              closeSettings();
              onOpenProxyManager();
            }}
          />
          <PopoverMenuItem
            label="全局设置"
            onSelect={() => {
              closeSettings();
              onOpenGlobalSettings();
            }}
          />
          <PopoverMenuItem
            label="关于"
            onSelect={() => {
              closeSettings();
              onOpenAbout();
            }}
          />
        </PopoverMenu>
      </div>

      <div className="sidebar-resizer" onMouseDown={startDrag} />
    </aside>
  );
}
