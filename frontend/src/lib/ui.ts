/**
 * 通用 UI 原语（纯原生 DOM，无框架）：
 * - esc：HTML 转义（所有动态文本写入 innerHTML 前必须转义）；
 * - errText：统一错误文案提取；
 * - toast：三形态（success / error / sticky），非 sticky 4 秒自动消失，
 *   sticky 不可手动关闭（仅由结果顶替）；显示期间同源全屏拦截层冻结底层交互；
 * - popover：非模态锚定菜单（点外 / Esc / 菜单项点击先收起再触发）；
 * - modal：居中模态壳（背景点击与 Esc 不关闭；仅窗体内按钮关闭）。
 */

export function esc(value: unknown): string {
  return String(value ?? "").replace(/[&<>"']/g, (ch) => {
    switch (ch) {
      case "&":
        return "&amp;";
      case "<":
        return "&lt;";
      case ">":
        return "&gt;";
      case '"':
        return "&quot;";
      default:
        return "&#39;";
    }
  });
}

export function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

// ---------- Toast ----------

export type ToastKind = "success" | "error" | "sticky";
export const TOAST_LIFETIME_MS = 4000;

let toastTimer: number | null = null;

/** 渲染 toast（null 清除）；非 sticky 4 秒后自动清除，关闭钮仅 success/error 渲染。 */
export function showToastDom(message: string, kind: ToastKind = "success"): void {
  const root = document.getElementById("toast-root");
  if (!root) return;
  if (toastTimer !== null) {
    window.clearTimeout(toastTimer);
    toastTimer = null;
  }
  root.innerHTML = `
    <div class="toast-blocker" role="presentation"></div>
    <div class="toast toast-${kind}" role="status">
      <span class="toast-message">${esc(message)}</span>
      ${
        kind !== "sticky"
          ? `<button type="button" class="toast-close" aria-label="关闭" title="关闭">✕</button>`
          : ""
      }
    </div>`;
  if (kind !== "sticky") {
    const closeBtn = root.querySelector<HTMLButtonElement>(".toast-close");
    closeBtn?.addEventListener("click", clearToastDom);
    toastTimer = window.setTimeout(clearToastDom, TOAST_LIFETIME_MS);
  }
}

export function clearToastDom(): void {
  if (toastTimer !== null) {
    window.clearTimeout(toastTimer);
    toastTimer = null;
  }
  const root = document.getElementById("toast-root");
  if (root) root.innerHTML = "";
}

// ---------- Popover 菜单 ----------

export interface PopoverItem {
  label: string;
  disabled?: boolean;
  title?: string;
  onSelect: () => void;
}

interface ActiveMenu {
  kind: string;
  close: () => void;
}

let activeMenu: ActiveMenu | null = null;

export function closePopover(): void {
  activeMenu?.close();
}

export function isPopoverOpen(kind: string): boolean {
  return activeMenu?.kind === kind;
}

export function openPopover(opts: {
  kind: string;
  anchor: HTMLElement;
  direction?: "up" | "down";
  items: PopoverItem[];
}): void {
  closePopover();
  const menu = document.createElement("div");
  menu.className = "popover-menu";
  menu.setAttribute("role", "menu");
  menu.dataset.kind = opts.kind;

  const close = () => {
    document.removeEventListener("mousedown", onPointerDown, true);
    document.removeEventListener("keydown", onKeyDown, true);
    menu.remove();
    if (activeMenu?.close === close) activeMenu = null;
  };
  const onPointerDown = (e: MouseEvent) => {
    const target = e.target as Node;
    if (menu.contains(target)) return;
    // 入口自身由入口的点击处理负责再点收起。
    if (opts.anchor.contains(target)) return;
    close();
  };
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") close();
  };

  for (const item of opts.items) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.setAttribute("role", "menuitem");
    btn.className = "popover-menu-item";
    btn.textContent = item.label;
    if (item.disabled) btn.disabled = true;
    if (item.title) btn.title = item.title;
    btn.addEventListener("click", () => {
      // 先收起再触发动作。
      close();
      item.onSelect();
    });
    menu.appendChild(btn);
  }

  document.body.appendChild(menu);
  const rect = opts.anchor.getBoundingClientRect();
  menu.style.left = `${rect.left}px`;
  if (opts.direction === "up") {
    menu.style.bottom = `${window.innerHeight - rect.top + 4}px`;
  } else {
    menu.style.top = `${rect.bottom + 4}px`;
  }
  document.addEventListener("mousedown", onPointerDown, true);
  document.addEventListener("keydown", onKeyDown, true);
  activeMenu = { kind: opts.kind, close };
}

// ---------- Modal 壳 ----------

let scrollLocks = 0;

function lockBodyScroll(): void {
  scrollLocks += 1;
  if (scrollLocks === 1) document.body.style.overflow = "hidden";
}

function unlockBodyScroll(): void {
  if (scrollLocks === 0) return;
  scrollLocks -= 1;
  if (scrollLocks === 0) document.body.style.overflow = "";
}

export interface ModalShell {
  root: HTMLDivElement;
  body: HTMLDivElement;
  close: () => void;
}

/**
 * 创建模态壳并挂到 `#modal-root`（多层按挂载顺序叠放）。
 * 背景点击与 Esc 不关闭：只经窗体内按钮调用 close()。
 */
export function createModal(opts: { title?: string | null; width?: number }): ModalShell {
  const root = document.createElement("div");
  root.className = "modal-backdrop";
  root.setAttribute("role", "presentation");
  const win = document.createElement("div");
  win.className = "modal-window";
  win.setAttribute("role", "dialog");
  win.setAttribute("aria-modal", "true");
  win.style.width = `${opts.width ?? 480}px`;
  const title = document.createElement("div");
  title.className = "modal-title";
  if (opts.title) title.textContent = opts.title;
  const body = document.createElement("div");
  body.className = "modal-body";
  win.append(title, body);
  root.appendChild(win);

  const container = document.getElementById("modal-root") ?? document.body;
  container.appendChild(root);
  lockBodyScroll();

  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    root.remove();
    unlockBodyScroll();
  };
  return { root, body, close };
}
