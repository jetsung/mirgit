import { useEffect, useState } from "react";
import Modal from "./Modal";
import { getGlobalSettings, setGlobalSettings, type GlobalSettings } from "../api";
import "./global-settings-dialog.css";

/**
 * 全局设置弹窗（左下角设置菜单「全局设置」打开）：
 * 单次 HTTP 请求超时秒数（默认 30，合法范围 1–600，与后端校验一致）。
 * 保存：校验 → 后端命令落盘并立即生效（之后构建的所有 provider 客户端使用新值）；
 * 失败窗体内提示并保持打开。纯设置读写，无令牌。
 */
export interface GlobalSettingsDialogProps {
  open: boolean;
  onClose: () => void;
  /** 保存成功后的提示（父层经 toast 呈现）。 */
  onSaved?: (settings: GlobalSettings) => void;
}

export default function GlobalSettingsDialog({
  open,
  onClose,
  onSaved,
}: GlobalSettingsDialogProps) {
  const [timeoutSecs, setTimeoutSecs] = useState("30");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // 打开时读取当前设置（草稿初始化；编辑期间外部变化不覆盖草稿）。
  useEffect(() => {
    if (open) {
      setError(null);
      setSaving(false);
      getGlobalSettings()
        .then((s) => setTimeoutSecs(String(s.request_timeout_secs)))
        .catch((e) => setError(String(e)));
    }
  }, [open]);

  const save = async () => {
    const secs = Number(timeoutSecs.trim());
    if (!Number.isInteger(secs)) {
      setError("请求超时必须是整数秒");
      return;
    }
    if (secs < 1 || secs > 600) {
      setError("请求超时需在 1 到 600 秒之间");
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const saved = await setGlobalSettings(secs);
      onSaved?.(saved);
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal open={open} title="全局设置" width={380}>
      <div className="global-settings">
        <label className="gs-field">
          <span className="gs-name">请求超时（秒）</span>
          <input
            type="number"
            min={1}
            max={600}
            value={timeoutSecs}
            onChange={(e) => setTimeoutSecs(e.target.value)}
          />
        </label>
        <p className="gs-hint">
          所有平台 API 请求共用该超时（默认 30 秒，范围 1–600）。
          保存后立即生效；过短可能导致大仓库列表拉取失败。
        </p>
        {error && <div className="gs-error">⚠ {error}</div>}
        <div className="confirm-actions">
          <button type="button" disabled={saving} onClick={save}>
            保存
          </button>
          <button type="button" onClick={onClose}>
            取消
          </button>
        </div>
      </div>
    </Modal>
  );
}
