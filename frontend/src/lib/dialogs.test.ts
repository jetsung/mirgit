import { describe, expect, it } from "vitest";
import { validateTransferTarget } from "./dialogs";

describe("validateTransferTarget", () => {
  it("接受正常单段与多段归属并裁剪首尾空白", () => {
    expect(validateTransferTarget("alice", " acme ")).toEqual({ ok: true, target: "acme" });
    expect(validateTransferTarget("alice", "group/sub")).toEqual({
      ok: true,
      target: "group/sub",
    });
  });

  it("拒绝空目标、相同归属（忽略大小写）、空白与非法路径段", () => {
    for (const raw of ["", "   "]) {
      const r = validateTransferTarget("alice", raw);
      expect(r.ok).toBe(false);
    }
    const same = validateTransferTarget("alice", " ALICE ");
    expect(same.ok).toBe(false);
    if (!same.ok) expect(same.message).toContain("相同");

    for (const raw of ["a b", "/acme", "acme/", "group//sub"]) {
      const r = validateTransferTarget("alice", raw);
      expect(r.ok).toBe(false);
    }
  });
});
