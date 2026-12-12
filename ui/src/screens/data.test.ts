// Données locales (jalon 4, lot B) : section de Paramètres (EXF-DAT-025,
// EXF-DAT-024) et écran de récupération (ENF-RES-006).
import { afterEach, describe, expect, test } from "vitest";
import type { Mounted } from "../component";
import { appError, fakeCtx, settle, type FakeCtx, type Handlers } from "../fakeCtx";
import { formatBytes, formatDateTime } from "../i18n/format";
import { translate } from "../i18n/i18n";
import type { AuthStatus } from "../ipc/generated/AuthStatus";
import type { DataStatusView } from "../ipc/generated/DataStatusView";
import type { Settings } from "../ipc/generated/Settings";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { guardRecovery, recoveryNeeded, recoveryScreen } from "./recovery";
import { settingsScreen } from "./settings";

const NOW = Date.UTC(2026, 11, 11, 12, 0, 0);
const DAY = 24 * 3_600_000;
const t = (key: string, params?: Readonly<Record<string, string>>): string => translate("fr", key, params);

const auth: AuthStatus = {
  state: "connected",
  vault_cause: null,
  account_email: null,
  scopes: null,
  testing_expiry: null,
  expiry_banner: false,
  login_pending: false,
  login_error: null,
  warnings: [],
};

const settings: Settings = {
  client_id: "",
  scopes: "full",
  testing_project: false,
  rates: [],
  daily_cap_cu: 20,
  session_cap_cu: 10,
  idle_timeout_min: 30,
  env_overrides: [],
};

const status = (over: Partial<DataStatusView> = {}): DataStatusView => ({
  integrity: "ok",
  recovery_needed: false,
  read_only: false,
  sizes: { main_bytes: 1_500_000, outputs_bytes: 2048, backups_bytes: 3_000_000_000 },
  backups: [
    { file_name: "collabview-2026-12-10.sqlite3", kind: "daily", schema_version: 4, taken_at: NOW - 2 * DAY },
    { file_name: "collabview-2026-12-11.sqlite3", kind: "pre_migration", schema_version: 3, taken_at: NOW - DAY },
  ],
  open_error: null,
  ...over,
});

const base: Handlers = {
  auth_status: () => auth,
  settings_get: () => settings,
  data_status: () => status(),
};

type Screen = (ctx: Ctx) => (parent: HTMLElement, props: RouteProps) => Mounted<RouteProps>;

const mounted: Mounted<RouteProps>[] = [];
afterEach(() => {
  for (const v of mounted.splice(0)) v.dispose();
  window.location.hash = "";
});

function mount(f: FakeCtx, screen: Screen): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  mounted.push(screen(f.ctx)(host, { segments: [] }));
  return host;
}

function click(host: HTMLElement, action: string): HTMLButtonElement {
  const b = host.querySelector<HTMLButtonElement>(`button[data-action="${action}"]`);
  if (b === null) throw new Error(`bouton ${action} absent`);
  b.click();
  return b;
}

const dd = (host: HTMLElement, label: string): string | null | undefined =>
  [...host.querySelectorAll("dt")].find((d) => d.textContent === label)?.nextElementSibling?.textContent;

describe("EXF-DAT-025 (Paramètres)", () => {
  test("exf_dat_025_settings_shows_the_sizes_of_both_databases_and_of_the_backups", async () => {
    const f = fakeCtx(base);
    const host = mount(f, settingsScreen);
    await settle();
    expect(f.calls.map((c) => c.cmd)).toContain("data_status");
    expect(dd(host, t("settings.data.main"))).toBe(formatBytes(1_500_000, "fr"));
    expect(dd(host, t("settings.data.outputs"))).toBe(formatBytes(2048, "fr"));
    expect(dd(host, t("settings.data.backupsSize"))).toBe(formatBytes(3_000_000_000, "fr"));
    expect(dd(host, t("settings.data.main"))).toMatch(/^1,5\s?Mo$/);
    const items = [...host.querySelectorAll("ul.backups li")].map((li) => li.textContent);
    expect(items).toEqual([
      t("settings.data.backup", { when: formatDateTime(new Date(NOW - 2 * DAY), "fr"), kind: "quotidienne" }),
      t("settings.data.backup", { when: formatDateTime(new Date(NOW - DAY), "fr"), kind: "avant migration" }),
    ]);
  });

  test("exf_dat_025_without_open_database_sizes_are_said_unavailable", async () => {
    const f = fakeCtx({ ...base, data_status: () => status({ sizes: null, backups: [] }) });
    const host = mount(f, settingsScreen);
    await settle();
    expect(host.textContent).toContain(t("settings.data.sizes.none"));
    expect(host.textContent).toContain(t("settings.data.backups.none"));
  });
});

describe("EXF-DAT-024 (Paramètres)", () => {
  test("exf_dat_024_export_closed_picker_shows_nothing", async () => {
    const f = fakeCtx({ ...base, data_export: () => ({ exported: null }) });
    const host = mount(f, settingsScreen);
    await settle();
    const before = host.querySelectorAll(".form-status p, .form-status .error-view").length;
    click(host, "settings.data.export");
    await settle();
    expect(f.calls.filter((c) => c.cmd === "data_export")).toEqual([{ cmd: "data_export", input: {} }]);
    expect(host.querySelectorAll(".form-status p, .form-status .error-view").length).toBe(before);
    expect(host.querySelector("[role=alert]")).toBeNull();
  });

  test("exf_dat_024_export_written_shows_folder_rows_and_prompt_files", async () => {
    const f = fakeCtx({
      ...base,
      data_export: () => ({
        exported: { dir_name: "collabview-export-20261211-120000", rows: { projects: 2, prompts: 5, runs: 1200 }, prompt_files: 5, bytes: 4096 },
      }),
    });
    const host = mount(f, settingsScreen);
    await settle();
    click(host, "settings.data.export");
    await settle();
    expect(host.textContent).toContain(
      t("settings.data.export.done", {
        dir: "collabview-export-20261211-120000",
        rows: "1 207",
        prompts: "5",
        size: formatBytes(4096, "fr"),
      }),
    );
  });

  test("exf_dat_024_declined_confirmation_is_not_shown_as_an_error_but_other_errors_are", async () => {
    const answers = [appError("NOT_CONFIRMED", {}, "user_action"), appError("RUNTIMES_ACTIVE", { count: "2" }, "user_action")];
    const f = fakeCtx({
      ...base,
      data_delete_all: () => {
        const next = answers.shift();
        if (next === undefined) throw new Error("appel de trop");
        return next;
      },
    });
    const host = mount(f, settingsScreen);
    await settle();
    click(host, "settings.data.deleteAll");
    await settle();
    expect(f.calls.filter((c) => c.cmd === "data_delete_all").map((c) => c.input)).toEqual([{}]);
    expect(host.querySelector("[role=alert]")).toBeNull();
    expect(host.textContent).toContain(t("error.NOT_CONFIRMED"));
    click(host, "settings.data.deleteAll");
    await settle();
    expect(host.querySelector("[role=alert]")?.textContent).toContain("RUNTIMES_ACTIVE");
  });
});

describe("ENF-RES-006", () => {
  test("enf_res_006_db_corrupt_from_a_command_or_a_notice_or_data_status_requires_recovery", async () => {
    const f = fakeCtx({ ...base, auth_status: () => appError("DB_CORRUPT", {}, "fatal") });
    expect(recoveryNeeded(f.ctx.store.get())).toBe(false);
    await f.ctx.api("auth_status", {}).catch(() => undefined);
    expect(recoveryNeeded(f.ctx.store.get())).toBe(true);

    const g = fakeCtx(base);
    g.ctx.store.set((s) => ({
      ...s,
      notices: [{ level: "error", code: "DB_CORRUPT", messageKey: "notice.DB_CORRUPT", params: {}, active: true }],
    }));
    expect(recoveryNeeded(g.ctx.store.get())).toBe(true);

    const h = fakeCtx(base);
    h.ctx.store.set((s) => ({ ...s, dataStatus: { loading: false, data: status({ recovery_needed: true }), error: null } }));
    expect(recoveryNeeded(h.ctx.store.get())).toBe(true);
  });

  test("enf_res_006_guard_shows_the_recovery_screen_on_db_corrupt_and_keeps_it", async () => {
    const f = fakeCtx(base);
    window.location.hash = "#/projects";
    const stop = guardRecovery(f.ctx, window);
    expect(window.location.hash).toBe("#/projects");
    f.ctx.store.set((s) => ({ ...s, dbCorrupt: true }));
    expect(window.location.hash).toBe("#/recovery");
    window.location.hash = "#/settings";
    await settle();
    expect(window.location.hash).toBe("#/recovery");
    window.location.hash = "#/diagnostic";
    await settle();
    expect(window.location.hash).toBe("#/diagnostic");
    stop();
  });

  test("enf_res_006_restore_is_disabled_without_backup", async () => {
    const f = fakeCtx({ ...base, data_status: () => status({ integrity: "corrupt", recovery_needed: true, sizes: null, backups: [] }) });
    const host = mount(f, recoveryScreen);
    await settle();
    const restore = host.querySelector<HTMLButtonElement>('button[data-action="recovery.restore"]');
    expect(restore?.disabled).toBe(true);
    expect(host.textContent).toContain(t("recovery.restore.none"));
    expect(host.querySelector<HTMLButtonElement>('button[data-action="recovery.startEmpty"]')?.disabled).toBe(false);
  });

  test("enf_res_006_restore_shows_the_latest_backup_date_and_sends_restore_latest_then_goes_home", async () => {
    const after = status({ integrity: "ok", recovery_needed: false });
    const f = fakeCtx({
      ...base,
      data_status: () => status({ integrity: "corrupt", recovery_needed: true }),
      data_recover: () => ({ set_aside: "collabview.sqlite3.corrupt-1", restored_from: "collabview-2026-12-11.sqlite3", status: after }),
      notice_list: () => [],
    });
    f.ctx.store.set((s) => ({ ...s, dbCorrupt: true }));
    window.location.hash = "#/recovery";
    const host = mount(f, recoveryScreen);
    await settle();
    expect(host.textContent).toContain(
      t("recovery.restore.latest", { when: formatDateTime(new Date(NOW - DAY), "fr"), kind: "avant migration" }),
    );
    click(host, "recovery.restore");
    await settle();
    expect(f.calls.filter((c) => c.cmd === "data_recover").map((c) => c.input)).toEqual([{ action: "restore_latest" }]);
    expect(recoveryNeeded(f.ctx.store.get())).toBe(false);
    expect(window.location.hash).toBe("#/");
  });

  test("enf_res_006_start_empty_sends_start_empty_and_a_declined_confirmation_stays_put", async () => {
    const answers = [
      appError("NOT_CONFIRMED", {}, "user_action"),
      { set_aside: "collabview.sqlite3.corrupt-2", restored_from: null, status: status({ recovery_needed: false, backups: [] }) },
    ];
    const f = fakeCtx({
      ...base,
      data_status: () => status({ integrity: "corrupt", recovery_needed: true }),
      data_recover: () => {
        const next = answers.shift();
        if (next === undefined) throw new Error("appel de trop");
        return next;
      },
      notice_list: () => [],
    });
    window.location.hash = "#/recovery";
    const host = mount(f, recoveryScreen);
    await settle();
    click(host, "recovery.startEmpty");
    await settle();
    expect(window.location.hash).toBe("#/recovery");
    expect(host.querySelector("[role=alert]")).toBeNull();
    expect(host.textContent).toContain(t("error.NOT_CONFIRMED"));
    click(host, "recovery.startEmpty");
    await settle();
    expect(f.calls.filter((c) => c.cmd === "data_recover").map((c) => c.input)).toEqual([
      { action: "start_empty" },
      { action: "start_empty" },
    ]);
    expect(window.location.hash).toBe("#/");
  });

  test("enf_res_006_recovery_refused_by_rust_is_shown_with_its_code", async () => {
    const f = fakeCtx({
      ...base,
      data_status: () => status({ recovery_needed: true }),
      data_recover: () => appError("RECOVERY_NOT_NEEDED", {}, "user_action"),
    });
    window.location.hash = "#/recovery";
    const host = mount(f, recoveryScreen);
    await settle();
    click(host, "recovery.restore");
    await settle();
    expect(host.querySelector("[role=alert]")?.textContent).toContain("RECOVERY_NOT_NEEDED");
    expect(window.location.hash).toBe("#/recovery");
  });
});
