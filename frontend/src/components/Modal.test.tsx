// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import Modal from "./Modal";

afterEach(cleanup);

describe("Modal 开关规则", () => {
  it("open=false 不渲染任何内容", () => {
    const { container } = render(
      <Modal open={false} title="标题">
        内容
      </Modal>,
    );
    expect(container.querySelector(".modal-backdrop")).toBeNull();
  });

  it("open=true 渲染居中弹窗与标题", () => {
    render(
      <Modal open title="添加平台">
        <button>保存</button>
      </Modal>,
    );
    expect(screen.getByRole("dialog")).not.toBeNull();
    expect(screen.getByText("添加平台")).not.toBeNull();
  });

  it("点击背景（backdrop）不关闭弹窗", () => {
    const onClose = vi.fn();
    render(
      <Modal open title="标题" onClose={onClose}>
        内容
      </Modal>,
    );
    fireEvent.click(screen.getByRole("presentation"));
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog")).not.toBeNull();
  });

  it("按 Esc 不关闭弹窗", () => {
    const onClose = vi.fn();
    render(
      <Modal open title="标题" onClose={onClose}>
        内容
      </Modal>,
    );
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog")).not.toBeNull();
  });

  it("多层弹窗按挂载顺序叠放（后挂载者 DOM 在后、层级在上）", () => {
    render(
      <>
        <Modal open title="下层">
          下层内容
        </Modal>
        <Modal open title="上层">
          上层内容
        </Modal>
      </>,
    );
    const backdrops = document.querySelectorAll(".modal-backdrop");
    expect(backdrops.length).toBe(2);
    // 后挂载的 backdrop 在 DOM 中靠后（同 z-index 下自然覆盖前者）。
    expect(
      Boolean(
        backdrops[1].compareDocumentPosition(backdrops[0]) &
          Node.DOCUMENT_POSITION_PRECEDING,
      ),
    ).toBe(true);
  });
});
