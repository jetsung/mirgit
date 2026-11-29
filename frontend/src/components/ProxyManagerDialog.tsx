import { useEffect, useState } from "react";
import Modal from "./Modal";
import type { ProxyEntry } from "../types";
import "./proxy-manager.css";
import "./confirm.css";

/** 代理 URL 校验：必须携带 http/https/socks5 协议前缀（与后端 commands::proxy_url_error 一致）。 */
export function proxyUrlError(url: string): string | null {
  const t = url.trim().toLowerCase();
  const ok = t.startsWith("http://") || t.startsWith("https://") || t.startsWith("socks5://");
  return ok
    ? null
    : "代理地址必须以 http://、https:// 或 socks5:// 开头";
}

/**
 * 代理管理弹窗：代理列表（名称与地址、删除）与新增区（校验协议前缀）；
 * 删除代理由后端命令自动解除所有平台绑定。纯本地列表展示，仅经窗体内按钮关闭。
 */
export interface ProxyManagerDialogProps {
  open: boolean;
  proxies: ProxyEntry[];
  onAdd: (name: string, url: string) => Promise<void>;
  onDelete: (proxyId: string) => Promise<void>;
  onClose: () => void;
}

export default function ProxyManagerDialog({
  open,
  proxies,
  onAdd,
  onDelete,
  onClose,
}: ProxyManagerDialogProps) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setName("");
      setUrl("");
      setError(null);
    }
  }, [open]);

  const add = async () => {
    if (name.trim() === "") {
      setError("代理名称不能为空");
      return;
    }
    const urlErr = proxyUrlError(url);
    if (urlErr) {
      setError(urlErr);
      return;
    }
    setError(null);
    try {
      await onAdd(name.trim(), url.trim());
      setName("");
      setUrl("");
    } catch (e) {
      setError(String(e));
    }
  };

  const remove = async (id: string) => {
    setError(null);
    try {
      await onDelete(id);
    } catch (e) {
      setError(String(e));
    }
  };

  return (
    <Modal open={open} title="代理管理" width={420}>
      <div className="proxy-manager">
        <ul className="proxy-list">
          {proxies.length === 0 && <li className="proxy-empty">暂无代理，全部平台直连</li>}
          {proxies.map((p) => (
            <li key={p.id} className="proxy-item">
              <span className="proxy-name">{p.name}</span>
              <span className="proxy-url">{p.url}</span>
              <button type="button" onClick={() => remove(p.id)}>
                删除
              </button>
            </li>
          ))}
        </ul>

        <div className="proxy-add">
          <input
            type="text"
            className="proxy-name-input"
            style={{ flex: "1 1 0", minWidth: 0 }}
            placeholder="名称"
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
          <input
            type="text"
            className="proxy-url-input"
            style={{ flex: "1.5 1 0", minWidth: 0 }}
            placeholder="socks5://127.0.0.1:1080"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
          />
          <button type="button" onClick={add}>
            添加
          </button>
        </div>

        {error && <div className="proxy-error">⚠ {error}</div>}

        <div className="confirm-actions">
          <button type="button" onClick={onClose}>
            关闭
          </button>
        </div>
      </div>
    </Modal>
  );
}
