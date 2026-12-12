import { describe, expect, test } from "vitest";
import type { AppError } from "./generated/AppError";
import { call, IpcError, isAppError, toAppError, type Invoker } from "./ipc";

const appError: AppError = {
  code: "INVALID_INPUT",
  messageKey: "error.INVALID_INPUT",
  params: {},
  kind: "user_action",
  correlationId: "c0ffee",
};

describe("EXF-IPC-002", () => {
  test("exf_ipc_002_a_well_formed_app_error_is_recognised", () => {
    expect(isAppError(appError)).toBe(true);
  });

  test("exf_ipc_002_anything_else_is_not_an_app_error", () => {
    expect(isAppError(null)).toBe(false);
    expect(isAppError("INVALID_INPUT")).toBe(false);
    expect(isAppError({ ...appError, kind: "other" })).toBe(false);
    expect(isAppError({ ...appError, messageKey: "error.OTHER" })).toBe(false);
    expect(isAppError({ ...appError, params: { n: 1 } })).toBe(false);
  });

  test("exf_ipc_002_a_tauri_rejection_becomes_ipc_rejected_not_a_default_value", () => {
    const e = toAppError("Command open_external not allowed by ACL");
    expect(e.code).toBe("IPC_REJECTED");
    expect(e.messageKey).toBe("error.IPC_REJECTED");
    expect(e.params["detail"]).toContain("not allowed");
    expect(toAppError(new Error("x".repeat(500))).params["detail"]).toHaveLength(200);
  });

  test("exf_ipc_002_call_resolves_output_and_rejects_with_the_app_error", async () => {
    const ok: Invoker = (cmd, args) => Promise.resolve({ cmd, args });
    await expect(call(ok, "notice_list", {})).resolves.toEqual({ cmd: "notice_list", args: {} });
    const ko: Invoker = () => Promise.reject(appError);
    const err = await call(ko, "open_external", { link: "cloud_console_guide" }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(IpcError);
    expect((err as IpcError).appError).toEqual(appError);
  });
});
