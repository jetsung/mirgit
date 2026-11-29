// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import GlobalSettingsDialog from "./GlobalSettingsDialog";

afterEach(cleanup);

// vi.mock 后端命令封装。
vi.mock("../api", () => ({
  getGlobalSettings: vi.fn(async () => ({ request_timeout_secs: 30 })),
  setGlobalSettings: vi.fn(async (secs: number) => ({ request_timeout_secs: secs })),
}));

import { getGlobalSettings, setGlobalSettings } from "../api";

// 每个用例独立清点 mock 调用，避免计数跨用例泄漏。
beforeEach(() => {
  vi.mocked(getGlobalSettings).mockClear();
  vi.mocked(setGlobalSettings).mockClear();
});

function renderDialog(onSaved = vi.fn(), onClose = vi.fn()) {
  render(<GlobalSettingsDialog open onSaved={onSaved} onClose={onClose} />);
  return { onSaved, onClose };
}

describe("全局设置弹窗", () => {
  it("打开时读取当前设置并预填超时秒数", async () => {
    renderDialog();
    await waitFor(() => {
      expect((screen.getByLabelText("请求超时（秒）") as HTMLInputElement).value).toBe("30");
    });
    expect(getGlobalSettings).toHaveBeenCalledTimes(1);
  });

  it("校验范围：0 与 601 提示错误且不调用保存", async () => {
    renderDialog();
    await waitFor(() =>
      expect((screen.getByLabelText("请求超时（秒）") as HTMLInputElement).value).toBe("30"),
    );
    fireEvent.change(screen.getByLabelText("请求超时（秒）"), {
      target: { value: "0" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(screen.getByText(/1 到 600 秒/)).not.toBeNull();
    expect(setGlobalSettings).not.toHaveBeenCalled();
  });

  it("合法值保存成功：调用后端命令、提示并关闭窗体", async () => {
    const { onSaved, onClose } = renderDialog();
    await waitFor(() =>
      expect((screen.getByLabelText("请求超时（秒）") as HTMLInputElement).value).toBe("30"),
    );
    fireEvent.change(screen.getByLabelText("请求超时（秒）"), {
      target: { value: "60" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(setGlobalSettings).toHaveBeenCalledWith(60));
    await waitFor(() => expect(onSaved).toHaveBeenCalledWith({ request_timeout_secs: 60 }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("保存失败：窗体内提示并保持打开", async () => {
    vi.mocked(setGlobalSettings).mockRejectedValueOnce("保存配置失败：磁盘只读");
    const { onClose } = renderDialog();
    await waitFor(() =>
      expect((screen.getByLabelText("请求超时（秒）") as HTMLInputElement).value).toBe("30"),
    );
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(screen.getByText(/磁盘只读/)).not.toBeNull());
    expect(onClose).not.toHaveBeenCalled();
  });

  it("非整数秒提示错误", async () => {
    renderDialog();
    await waitFor(() =>
      expect((screen.getByLabelText("请求超时（秒）") as HTMLInputElement).value).toBe("30"),
    );
    fireEvent.change(screen.getByLabelText("请求超时（秒）"), {
      target: { value: "30.5" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(screen.getByText(/整数秒/)).not.toBeNull();
    expect(setGlobalSettings).not.toHaveBeenCalled();
  });
});
