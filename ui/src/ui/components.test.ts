import { describe, expect, test, vi } from "vitest";
import type { AppError } from "../ipc/generated/AppError";
import type { AppNotice } from "../ipc/generated/AppNotice";
import { formatDateTime } from "../i18n/format";
import { hasKey, translate } from "../i18n/i18n";
import { applyNotice, banners } from "./banners";
import { el } from "./dom";
import { maskDetail } from "./mask";
import { copiedText, errorView } from "./errorView";
import { statusBadge } from "./statusBadge";

const t = (key: string, params?: Readonly<Record<string, string>>): string => translate("fr", key, params);
const has = (key: string): boolean => hasKey("fr", key);

const notice = (code: AppNotice["code"], active = true, level: AppNotice["level"] = "warn"): AppNotice => ({
  level,
  code,
  messageKey: `notice.${code}`,
  params: code === "TEST_BUILD" ? {} : { detail: "d" },
  active,
});

describe("ENF-RES-011", () => {
  const rateLimited = (nextAttempt: string): AppNotice => ({
    level: "warn",
    code: "COLAB_RATE_LIMITED",
    messageKey: "notice.COLAB_RATE_LIMITED",
    params: { next_attempt: nextAttempt },
    active: true,
  });

  test("enf_res_011_banner_shows_next_attempt_in_local_time_not_raw_utc", () => {
    const raw = "2026-12-12T10:02:00Z";
    for (const lang of ["fr", "en"] as const) {
      const host = document.createElement("div");
      const tl = (key: string, params?: Readonly<Record<string, string>>): string => translate(lang, key, params);
      banners(host, { notices: [rateLimited(raw)], t: tl, lang });
      const text = host.querySelector(".banner__text")?.textContent ?? "";
      expect(text, lang).toContain(formatDateTime(new Date(raw), lang));
      expect(text, lang).not.toContain(raw);
      expect(text, lang).not.toContain("UTC");
    }
  });

  test("enf_res_011_unreadable_or_missing_next_attempt_puts_only_that_banner_in_error", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      for (const params of [{ next_attempt: "bientôt" }, {}]) {
        const host = document.createElement("div");
        const bad: AppNotice = { ...rateLimited("x"), params };
        banners(host, { notices: [bad, notice("TEST_BUILD")], t, lang: "fr" });
        const broken = host.querySelector('[data-code="COLAB_RATE_LIMITED"]');
        expect(broken?.getAttribute("data-state")).toBe("unreadable");
        expect(broken?.getAttribute("role")).toBe("alert");
        expect(broken?.className).toContain("banner--error");
        expect(broken?.textContent).toContain("COLAB_RATE_LIMITED");
        expect(broken?.textContent).not.toContain("bientôt");
        expect(host.querySelector('[data-code="TEST_BUILD"]')?.textContent).toContain("Build de test");
      }
      expect(errors).toHaveBeenCalledTimes(2);
    } finally {
      errors.mockRestore();
    }
  });
});

describe("ENF-ERR-003", () => {
  test("enf_err_003_banners_stack_in_order_and_stay_until_cleared", () => {
    let list = applyNotice([], notice("TEST_BUILD"));
    list = applyNotice(list, notice("CONFIG_IO", true, "error"));
    list = applyNotice(list, notice("TEST_BUILD"));
    expect(list.map((n) => n.code)).toEqual(["TEST_BUILD", "CONFIG_IO"]);
    list = applyNotice(list, notice("TEST_BUILD", false));
    expect(list.map((n) => n.code)).toEqual(["CONFIG_IO"]);
  });

  test("enf_err_003_banner_shows_icon_and_translated_text_with_role", () => {
    const host = document.createElement("div");
    const view = banners(host, { notices: [notice("TEST_BUILD"), notice("CONFIG_IO", true, "error")], t, lang: "fr" });
    const items = host.querySelectorAll(".banner");
    expect(items).toHaveLength(2);
    expect(items[0]?.getAttribute("role")).toBe("status");
    expect(items[1]?.getAttribute("role")).toBe("alert");
    expect(items[0]?.textContent).toContain("Build de test");
    expect(items[1]?.querySelector("[aria-hidden='true']")?.textContent).not.toBe("");
    // EXF-UI-004 : non masquable, aucun bouton (de fermeture ou autre).
    expect(host.querySelectorAll("button, [role='button'], [tabindex]")).toHaveLength(0);
    view.dispose();
    expect(host.childElementCount).toBe(0);
  });
});

describe("ENF-ACC-004", () => {
  test("enf_acc_004_status_badge_never_relies_on_colour_alone", () => {
    const host = document.createElement("div");
    const badge = statusBadge(host, { tone: "error", label: "Erreur" });
    const icon = host.querySelector(".badge__icon");
    expect(icon?.textContent).not.toBe("");
    expect(icon?.getAttribute("aria-hidden")).toBe("true");
    expect(host.querySelector(".badge__label")?.textContent).toBe("Erreur");
    badge.update({ tone: "ok", label: "OK" });
    expect(host.querySelector(".badge")?.className).toBe("badge badge--ok");
    badge.dispose();
    expect(host.childElementCount).toBe(0);
  });
});

describe("EXF-IPC-002 (affichage)", () => {
  const error: AppError = {
    code: "OPEN_EXTERNAL_FAILED",
    messageKey: "error.OPEN_EXTERNAL_FAILED",
    params: { detail: "<img src=x onerror=alert(1)>" },
    kind: "retryable",
    correlationId: "abc-123",
  };

  test("exf_ipc_002_error_view_shows_message_then_copyable_code_and_correlation", async () => {
    const host = document.createElement("div");
    const writeText = vi.fn(() => Promise.resolve());
    const onRetry = vi.fn();
    const view = errorView(host, { error, t, has, clipboard: { writeText }, onRetry });
    expect(host.querySelector(".error-view__message")?.textContent).toContain("Le système n'a pas pu ouvrir");
    expect(host.textContent).toContain("OPEN_EXTERNAL_FAILED");
    expect(host.textContent).toContain("abc-123");
    const [copy, retry] = host.querySelectorAll("button");
    copy?.click();
    await Promise.resolve();
    expect(writeText).toHaveBeenCalledWith("OPEN_EXTERNAL_FAILED abc-123");
    retry?.click();
    expect(onRetry).toHaveBeenCalledOnce();
    // Le détail est du texte, jamais du HTML (ENF-UIS-003).
    expect(host.querySelector("img")).toBeNull();
    expect(host.querySelector("details")?.textContent).toContain("<img src=x");
    view.dispose();
    expect(host.childElementCount).toBe(0);
  });

  test("exf_ipc_002_no_retry_for_non_retryable_and_copy_failure_is_announced", async () => {
    const host = document.createElement("div");
    errorView(host, {
      error: { ...error, kind: "fatal", correlationId: "" },
      t,
      has,
      clipboard: { writeText: () => Promise.reject(new Error("denied")) },
      onRetry: () => {},
    });
    expect(host.querySelectorAll("button")).toHaveLength(1);
    host.querySelector("button")?.click();
    await new Promise((r) => setTimeout(r, 0));
    expect(host.querySelector(".error-view__status")?.textContent).toBe(t("error.action.copyFailed"));
    expect(copiedText({ ...error, correlationId: "" })).toBe("OPEN_EXTERNAL_FAILED");
  });
});

describe("EXF-UI-007 (paramètres du message)", () => {
  test("exf_ui_007_generic_message_receives_the_error_params_masked", () => {
    const host = document.createElement("div");
    errorView(host, {
      error: {
        code: "RUNTIMES_ACTIVE",
        messageKey: "error.RUNTIMES_ACTIVE",
        params: { count: "2" },
        kind: "user_action",
        correlationId: "c-1",
      },
      t,
      has,
      clipboard: { writeText: () => Promise.resolve() },
    });
    expect(host.querySelector(".error-view__message")?.textContent).toContain(t("error.RUNTIMES_ACTIVE", { count: "2" }));
    const masked = document.createElement("div");
    errorView(masked, {
      error: {
        code: "MAINTENANCE_FAILED",
        messageKey: "error.MAINTENANCE_FAILED",
        params: { task: "https://abc.colab.dev/x", error_code: "gaiaID=123" },
        kind: "retryable",
        correlationId: "c-2",
      },
      t,
      has,
      clipboard: { writeText: () => Promise.resolve() },
    });
    const text = masked.querySelector(".error-view__message")?.textContent ?? "";
    expect(text).not.toContain("colab.dev");
    expect(text).not.toContain("123");
  });
});

describe("ENF-UIS-003", () => {
  test("enf_uis_003_dom_helper_refuses_event_and_style_attributes", () => {
    expect(() => el("div", { attrs: { onclick: "x" } })).toThrow(/interdit/);
    expect(() => el("div", { attrs: { style: "x" } })).toThrow(/interdit/);
    expect(el("p", { text: "<b>x</b>" }).childElementCount).toBe(0);
  });
});

describe("EXF-UI-007 (masquage)", () => {
  test("exf_ui_007_mask_covers_case_subdomains_ports_and_underscores", () => {
    const out = maskDetail(
      "GAIAID=42 gaiaid=43 gaiaID=44 ; WSS://A_B.Us-East1.Prod.R.COLAB.DEV:443/api?x=1 ; https://x.colab.dev",
      "<m>",
    );
    expect(out).toBe("GAIAID=<m> gaiaid=<m> gaiaID=<m> ; <m> ; <m>");
  });
});
