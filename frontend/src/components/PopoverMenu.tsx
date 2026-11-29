import {
  createContext,
  useContext,
  useEffect,
  useRef,
  type ReactNode,
} from "react";
import "./popover-menu.css";

/** 菜单内部上下文：注入「先收起」回调，菜单项点击时先收起再触发动作。 */
const MenuCloseContext = createContext<() => void>(() => {});

/**
 * 非模态浮出菜单：无遮罩、不居中（锚定在触发元素附近）。
 * 收起路径共四种：点击菜单外区域、按 Esc、再次点击入口、菜单项点击（先收起再触发）。
 */
export interface PopoverMenuProps {
  open: boolean;
  /** 入口锚点元素（菜单相对其定位；组件自身不渲染入口）。 */
  anchor: HTMLElement | null;
  /** 弹出方向：down=锚点下方（默认），up=锚点上方（视口边缘的入口必须向上，否则菜单在视口外）。 */
  direction?: "up" | "down";
  /** 任一收起路径触发时调用。 */
  onRequestClose: () => void;
  children: ReactNode;
}

export default function PopoverMenu({
  open,
  anchor,
  direction = "down",
  onRequestClose,
  children,
}: PopoverMenuProps) {
  const menuRef = useRef<HTMLDivElement | null>(null);

  // 收起路径 1：点击菜单外区域（含入口本身——入口的再次点击由入口负责调用 onRequestClose，
  // 这里把入口也视为「菜单外」以免双重处理，入口用 stopPropagation 控制）。
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (menuRef.current?.contains(target)) return;
      if (anchor?.contains(target)) return; // 入口自行处理再点收起
      onRequestClose();
    };
    // 收起路径 2：按 Esc。
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onRequestClose();
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, anchor, onRequestClose]);

  if (!open) return null;

  // 定位：down=锚点下方；up=锚点上方（左下角等视口边缘入口必须向上，否则菜单在视口外）。
  const rect = anchor?.getBoundingClientRect();
  const style: React.CSSProperties = rect
    ? direction === "up"
      ? { left: rect.left, bottom: window.innerHeight - rect.top + 4 }
      : { left: rect.left, top: rect.bottom + 4 }
    : { left: 8, bottom: 8 };

  return (
    <MenuCloseContext.Provider value={onRequestClose}>
      <div className="popover-menu" ref={menuRef} style={style} role="menu">
        {children}
      </div>
    </MenuCloseContext.Provider>
  );
}

/** 菜单项：点击先收起（由父层 onRequestClose 处理）再触发动作。 */
export interface PopoverMenuItemProps {
  label: string;
  disabled?: boolean;
  title?: string;
  onSelect: () => void;
}

export function PopoverMenuItem({
  label,
  disabled,
  title,
  onSelect,
}: PopoverMenuItemProps) {
  const close = useContext(MenuCloseContext);
  return (
    <button
      type="button"
      role="menuitem"
      className="popover-menu-item"
      disabled={disabled}
      title={title}
      onClick={() => {
        // 先收起再触发：收起由菜单容器注入，动作由调用方提供。
        close();
        onSelect();
      }}
    >
      {label}
    </button>
  );
}
