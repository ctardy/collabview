import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import type { Mounted } from "../component";
import { appError, fakeCtx, settle, type FakeCtx, type Handlers } from "../fakeCtx";
import { formatDateTime } from "../i18n/format";
import { CATALOGS, hasKey, translate } from "../i18n/i18n";
import type { AppError } from "../ipc/generated/AppError";
import type { AppNotice } from "../ipc/generated/AppNotice";
import type { AuthStatus } from "../ipc/generated/AuthStatus";
import type { CatalogView } from "../ipc/generated/CatalogView";
import type { DataStatusView } from "../ipc/generated/DataStatusView";
import type { DoctorReport } from "../ipc/generated/DoctorReport";
import type { RuntimeListView } from "../ipc/generated/RuntimeListView";
import type { Settings } from "../ipc/generated/Settings";
import type { UsageSummary } from "../ipc/generated/UsageSummary";
import type { RouteProps } from "../router";
import { mountShell } from "../shell";
import type { Ctx, DataKey } from "../state";
import { errorView } from "../ui/errorView";
import { diagnosticScreen } from "./diagnostic";
import { gpuScreen } from "./gpu";
import { homeScreen } from "./home";
import { runtimesScreen } from "./runtimes";
import { recoveryScreen } from "./recovery";
import { settingsScreen } from "./settings";
import { setupScreen } from "./setup";

const NOW = Date.UTC(2026, 11, 11, 12, 0, 0);
const HOUR = 3_600_000;

const auth = (over: Partial<AuthStatus> = {}): AuthStatus => ({
  state: "connected",
  vault_cause: null,
  account_email: "compte@exemple.test",
  scopes: ["https://www.googleapis.com/auth/colaboratory"],
  testing_expiry: null,
  expiry_banner: false,
  login_pending: false,
  login_error: null,
  warnings: [],
  ...over,
});

const catalog = (over: Partial<CatalogView> = {}): CatalogView => ({
  subscription: "SUBSCRIPTION_TIER_PRO",
  specs: [
    { variant: "VARIANT_GPU", accelerator: "T4", shape: "SHAPE_STANDARD", eligible: true, rate: { cu_per_hour: 1.24, source: "unverified_default" } },
    { variant: "VARIANT_GPU", accelerator: "A100", shape: "SHAPE_HIGHMEM", eligible: true, rate: { cu_per_hour: 9, source: "user_entered" } },
    { variant: "VARIANT_TPU", accelerator: "V5E1", shape: "SHAPE_STANDARD", eligible: false, rate: null },
  ],
  fetched_at: NOW - 60_000,
  stale: null,
  ...over,
});

const runtimes = (over: Partial<RuntimeListView> = {}): RuntimeListView => withTotal({
  items: [
    {
      id: "rt-1",
      variant: "VARIANT_CPU",
      accelerator: "NONE",
      shape: "SHAPE_STANDARD",
      first_seen_at: NOW - HOUR,
      rate: { cu_per_hour: 0.08, source: "unverified_default" },
      estimated_cu: 0.08,
      minimum: true,
      pilot: null,
    },
  ],
  fetched_at: NOW,
  stale: null,
  pilot: null,
  pilot_error: null,
  ...over,
});

/** Liste sur une seule page : `total` suit les éléments (EXF-IPC-004). */
function withTotal(v: Omit<RuntimeListView, "next_cursor" | "total"> & Partial<RuntimeListView>): RuntimeListView {
  return { next_cursor: null, total: v.items.length, ...v };
}

const usage = (over: Partial<UsageSummary> = {}): UsageSummary => ({
  day: "2026-12-11",
  consumed: { known_cu: 0.08, unknown_rate_runtimes: 0, minimum: true },
  rate_sources: ["unverified_default"],
  daily_cap_cu: 20,
  balance: null,
  ...over,
});

const settings = (over: Partial<Settings> = {}): Settings => ({
  client_id: "fake.apps.googleusercontent.com",
  scopes: "full",
  testing_project: false,
  rates: [
    { accelerator: "T4", cu_per_hour: 1.24, source: "unverified_default" },
    { accelerator: "A100", cu_per_hour: 9, source: "user_entered" },
  ],
  daily_cap_cu: 20,
  session_cap_cu: 10,
  idle_timeout_min: 30,
  env_overrides: [],
  ...over,
});

const doctor: DoctorReport = {
  checks: [
    { id: "version", status: "ok", detail: "collabview 0.1.0" },
    { id: "database", status: "not_applicable", detail: "jalon 4" },
    { id: "subscription", status: "error", detail: "COLAB_UNAVAILABLE" },
  ],
  exit_code: 2,
};

const dataStatus: DataStatusView = {
  integrity: "ok",
  recovery_needed: false,
  read_only: false,
  sizes: { main_bytes: 1_500_000, outputs_bytes: 2048, backups_bytes: 3_000_000 },
  backups: [],
  open_error: null,
};

const all: Handlers = {
  auth_status: () => auth(),
  catalog_get: () => catalog(),
  runtime_list: () => runtimes(),
  usage_summary: () => usage(),
  settings_get: () => settings(),
  doctor_run: () => doctor,
  data_status: () => dataStatus,
};

/** Commandes qui ne répondent jamais : la zone reste en chargement. */
const never = <T,>(): T => new Promise<never>(() => {}) as unknown as T;
const hanging: Handlers = {
  auth_status: never,
  catalog_get: never,
  runtime_list: never,
  usage_summary: never,
  settings_get: never,
  doctor_run: never,
  data_status: never,
};

type Screen = (ctx: Ctx) => (parent: HTMLElement, props: RouteProps) => Mounted<RouteProps>;

function mount(f: FakeCtx, screen: Screen): { host: HTMLElement; view: Mounted<RouteProps> } {
  const host = document.createElement("div");
  document.body.append(host);
  const view = screen(f.ctx)(host, { segments: [] });
  return { host, view };
}

const t = (key: string, params?: Readonly<Record<string, string>>): string => translate("fr", key, params);

describe("EXF-UI-002", () => {
  // Zone : écran, partie du store, donnée vide, donnée non vide.
  const zones: { name: string; screen: Screen; key: DataKey; label: string; empty: unknown; data: unknown }[] = [
    { name: "abonnement", screen: homeScreen, key: "catalog", label: "home.subscription", empty: null, data: catalog() },
    { name: "consommation", screen: homeScreen, key: "usage", label: "home.usage", empty: null, data: usage() },
    { name: "types GPU", screen: gpuScreen, key: "catalog", label: "gpu.zone", empty: catalog({ specs: [] }), data: catalog() },
    { name: "runtimes", screen: runtimesScreen, key: "runtimes", label: "runtimes.zone", empty: runtimes({ items: [] }), data: runtimes() },
    { name: "compte", screen: settingsScreen, key: "auth", label: "settings.account", empty: null, data: auth() },
    { name: "configuration", screen: settingsScreen, key: "settings", label: "settings.config", empty: null, data: settings() },
    { name: "données locales", screen: settingsScreen, key: "dataStatus", label: "settings.data", empty: null, data: dataStatus },
    { name: "récupération", screen: recoveryScreen, key: "dataStatus", label: "recovery.zone", empty: null, data: dataStatus },
    { name: "diagnostic", screen: diagnosticScreen, key: "doctor", label: "diagnostic.zone", empty: { checks: [], exit_code: 0 }, data: doctor },
    { name: "connexion", screen: setupScreen, key: "auth", label: "setup.login", empty: null, data: auth() },
  ];

  test("exf_ui_002_each_data_zone_draws_loading_error_empty_and_data", async () => {
    for (const z of zones) {
      const f = fakeCtx(hanging);
      const { host, view } = mount(f, z.screen);
      const zone = (): HTMLElement => {
        const found = host.querySelector<HTMLElement>(`section.zone[aria-label="${t(z.label)}"]`);
        if (found === null) throw new Error(`zone ${z.name} absente`);
        return found;
      };
      await settle();
      expect(zone().dataset["state"], z.name).toBe("loading");
      expect(zone().textContent, z.name).toContain(t("state.loading"));
      const error = appError("COLAB_RATE_LIMITED");
      f.ctx.store.set((s) => ({ ...s, [z.key]: { loading: false, data: null, error } }));
      expect(zone().dataset["state"], z.name).toBe("error");
      expect(zone().textContent, z.name).toContain("COLAB_RATE_LIMITED");
      expect(zone().textContent, z.name).toContain("corr-1234");
      if (z.empty !== null) {
        f.ctx.store.set((s) => ({ ...s, [z.key]: { loading: false, data: z.empty, error: null } }));
        expect(zone().dataset["state"], z.name).toBe("empty");
        expect(zone().querySelector(".empty-state")?.textContent, z.name).not.toBe("");
      }
      f.ctx.store.set((s) => ({ ...s, [z.key]: { loading: false, data: z.data, error: null } }));
      expect(zone().dataset["state"], z.name).toBe("data");
      view.dispose();
      host.remove();
    }
  });
});

describe("EXF-UI-003", () => {
  test("exf_ui_003_colab_rate_limited_shows_code_and_correlation_and_copy_puts_both", async () => {
    const f = fakeCtx({});
    const host = document.createElement("div");
    errorView(host, { error: appError("COLAB_RATE_LIMITED"), t: f.ctx.t, has: f.ctx.has, clipboard: f.ctx.clipboard });
    const codes = [...host.querySelectorAll("code")].map((c) => c.textContent);
    expect(codes).toEqual(["COLAB_RATE_LIMITED", "corr-1234"]);
    host.querySelector<HTMLButtonElement>("button")?.click();
    await settle();
    expect(f.copied).toEqual(["COLAB_RATE_LIMITED corr-1234"]);
  });
});

describe("EXF-UI-007", () => {
  const show = (error: AppError, lang: "fr" | "en" = "fr"): HTMLElement => {
    const f = fakeCtx({}, lang);
    const host = document.createElement("div");
    errorView(host, { error, t: f.ctx.t, has: f.ctx.has, clipboard: f.ctx.clipboard });
    return host;
  };

  test("exf_ui_007_every_code_has_a_generic_message_in_fr_and_en", () => {
    const source = readFileSync("src/ipc/generated/ErrorCode.ts", "utf8");
    const codes = [...source.matchAll(/"([A-Z][A-Z0-9_]*)"/g)].map((m) => m[1] ?? "");
    expect(codes.length).toBeGreaterThan(40);
    for (const code of codes) {
      for (const lang of ["fr", "en"] as const) {
        expect(CATALOGS[lang][`error.${code}`], `${lang} ${code}`).toBeTruthy();
      }
    }
    for (const kind of ["retryable", "user_action", "fatal"]) {
      expect(hasKey("fr", `error.kind.${kind}`) && hasKey("en", `error.kind.${kind}`)).toBe(true);
    }
  });

  test("exf_ui_007_failed_precondition_shows_the_generic_message_then_the_folded_reason", () => {
    const host = show(appError("COLAB_FAILED_PRECONDITION", { reason: "SOME_REASON", message: "refus" }, "user_action"));
    const message = host.querySelector(".error-view__message")?.textContent ?? "";
    expect(message).toContain(t("error.COLAB_FAILED_PRECONDITION"));
    expect(message).not.toContain("SOME_REASON");
    const details = host.querySelector("details");
    expect(details?.open).toBe(false);
    expect(details?.textContent).toContain("SOME_REASON");
  });

  test("exf_ui_007_no_runtimes_has_its_own_message_and_gaia_id_is_masked_everywhere", () => {
    const raw = "CreateAssignment: assign quota exhausted (gaiaID=123456789 variant=DEFAULT): no backends available";
    for (const lang of ["fr", "en"] as const) {
      const host = show(appError("COLAB_FAILED_PRECONDITION", { reason: "NO_RUNTIMES", message: raw, detail: raw }, "user_action"), lang);
      const message = host.querySelector(".error-view__message")?.textContent ?? "";
      expect(message).toContain(translate(lang, "error.COLAB_FAILED_PRECONDITION.NO_RUNTIMES"));
      expect(message).not.toContain("quota");
      expect(host.querySelector("details")?.textContent).toContain(`gaiaID=${translate(lang, "error.masked")}`);
      expect(host.textContent).not.toContain("123456789");
    }
  });

  test("exf_ui_007_unknown_code_falls_back_to_its_kind_and_runtime_hosts_are_masked", () => {
    const error: AppError = {
      code: "COLAB_REJECTED",
      messageKey: "error.NOT_A_KEY",
      params: { detail: "GET https://abc123.us-east1.prod.r.colab.dev/api/status refusé ; hôte x9.colab.dev" },
      kind: "fatal",
      correlationId: "c",
    };
    const host = show(error);
    expect(host.querySelector(".error-view__message")?.textContent).toContain(t("error.kind.fatal"));
    const details = host.querySelector("details")?.textContent ?? "";
    expect(details).not.toContain("colab.dev");
    expect(details).not.toContain("abc123");
    expect(details).toContain(t("error.masked"));
  });
});

describe("EXF-UI-001", () => {
  test("exf_ui_001_top_bar_shows_connection_active_runtimes_cost_with_cap_and_emergency_button", async () => {
    const f = fakeCtx(all);
    const root = document.createElement("div");
    document.body.append(root);
    const media = { matches: false, addEventListener: () => {}, removeEventListener: () => {} } as unknown as MediaQueryList;
    const shell = mountShell(root, f.ctx, media);
    f.ctx.store.set((s) => ({
      ...s,
      auth: { loading: false, data: auth(), error: null },
      runtimes: { loading: false, data: runtimes(), error: null },
      usage: { loading: false, data: usage(), error: null },
    }));
    const value = (name: string): string =>
      root.querySelector(`[data-indicator="${name}"] .indicator__value`)?.textContent ?? "";
    expect(value("auth")).toContain(t("auth.state.connected"));
    expect(value("runtimes")).toBe("1");
    expect(value("cost")).toContain("≥ 0,08 CU");
    expect(value("cost")).toContain("estimés");
    expect(value("cost")).toContain(t("cost.source.unverified_default"));
    // Jalon 3 : coût du jour / plafond, et le bouton d'arrêt d'urgence.
    expect(value("cost")).toContain("/ plafond 20 CU");
    // Boutons de la barre : arrêt d'urgence, puis aide `?` (EXF-UI-010).
    const buttons = [...root.querySelectorAll<HTMLElement>(".topbar button")];
    expect(buttons.map((b) => b.dataset["action"])).toEqual(["emergency-stop", "help"]);
    expect(buttons[0]?.textContent).toBe(t("emergency.button"));
    expect(buttons[0]?.getAttribute("aria-keyshortcuts")).toBe("Control+Alt+Shift+S");
    shell.dispose();
    root.remove();
  });
});

describe("EXF-CST-001", () => {
  test("exf_cst_001_every_consumption_value_says_estimated_and_its_rate_source", async () => {
    const f = fakeCtx({
      ...all,
      runtime_list: () =>
        runtimes({
          items: [
            { ...runtimes().items[0]!, id: "rt-a", rate: { cu_per_hour: 0.08, source: "unverified_default" } },
            { ...runtimes().items[0]!, id: "rt-b", accelerator: "A100", rate: { cu_per_hour: 9, source: "user_entered" }, estimated_cu: 9 },
          ],
        }),
      usage_summary: () => usage({ rate_sources: ["unverified_default", "user_entered"] }),
    });
    const gpu = mount(f, gpuScreen);
    await settle();
    const rates = [...gpu.host.querySelectorAll(".spec__rate")].map((e) => e.textContent ?? "");
    expect(rates[0]).toBe("1,24 CU/h (estimé ; défaut non vérifié)");
    expect(rates[1]).toBe("9 CU/h (estimé ; saisi (date inconnue))");
    gpu.view.dispose();
    const rt = mount(f, runtimesScreen);
    await settle();
    const text = rt.host.textContent ?? "";
    expect(text).toContain("≥ 0,08 CU estimés (défaut non vérifié)");
    expect(text).toContain("≥ 9 CU estimés (saisi (date inconnue))");
    rt.view.dispose();
    const home = mount(f, homeScreen);
    await settle();
    expect(home.host.textContent).toContain("≥ 0,08 CU estimés (défaut non vérifié, saisi (date inconnue))");
    home.view.dispose();
    const st = mount(f, settingsScreen);
    await settle();
    const settingRates = [...st.host.querySelectorAll(".rates li")].map((e) => e.textContent);
    expect(settingRates).toEqual(["T4 : 1,24 CU/h (défaut non vérifié)", "A100 : 9 CU/h (saisi (date inconnue))"]);
    st.view.dispose();
  });
});

describe("EXF-CST-004", () => {
  // Partie du jalon 3 (critère découpé le 2026-12-12) : consommation
  // estimée par runtime et par jour local ; « par run » au jalon 5. Les
  // valeurs, calculées sur données construites, sont prouvées côté Rust
  // (`exf_cst_004_estimated_usage_per_runtime_and_per_local_day_on_constructed_data`).
  test("exf_cst_004_each_runtime_and_the_local_day_show_their_estimate", async () => {
    // Heures construites en heure locale : le jour demandé est le jour
    // local, quel que soit le fuseau de la machine de test.
    for (const [now, day] of [
      [new Date(2026, 11, 11, 23, 30).getTime(), "2026-12-11"],
      [new Date(2026, 11, 12, 0, 30).getTime(), "2026-12-12"],
    ] as const) {
      const f = fakeCtx({
        ...all,
        runtime_list: () =>
          runtimes({
            items: [
              { ...runtimes().items[0]!, id: "rt-1", estimated_cu: 0.64 },
              { ...runtimes().items[0]!, id: "rt-2", estimated_cu: 0.4 },
            ],
          }),
        usage_summary: (input) => usage({ day: input.day, consumed: { known_cu: 0.72, unknown_rate_runtimes: 0, minimum: true } }),
      });
      f.ctx.now = () => now;
      const home = mount(f, homeScreen);
      await settle();
      expect(f.calls.filter((c) => c.cmd === "usage_summary").map((c) => c.input)).toEqual([{ day }]);
      expect(home.host.textContent).toContain(t("home.usage.today"));
      expect(home.host.textContent).toContain("≥ 0,72 CU estimés (défaut non vérifié)");
      home.view.dispose();
      home.host.remove();
      const rt = mount(f, runtimesScreen);
      await settle();
      const rows = [...rt.host.querySelectorAll<HTMLElement>("li")].map((li) => li.textContent ?? "");
      expect(rows.find((r) => r.includes("rt-1"))).toContain("≥ 0,64 CU estimés (défaut non vérifié)");
      expect(rows.find((r) => r.includes("rt-2"))).toContain("≥ 0,4 CU estimés (défaut non vérifié)");
      rt.view.dispose();
      rt.host.remove();
    }
  });
});

describe("EXF-RTM-001", () => {
  test("exf_rtm_001_gpu_lists_three_types_and_the_non_eligible_one_is_visible_but_not_selectable", async () => {
    const f = fakeCtx(all);
    const { host, view } = mount(f, gpuScreen);
    await settle();
    const items = [...host.querySelectorAll<HTMLElement>("li.spec")];
    expect(items.map((li) => li.dataset["accelerator"])).toEqual(["T4", "A100", "V5E1"]);
    expect(items[0]?.textContent).toContain("T4 · VARIANT_GPU · SHAPE_STANDARD");
    expect(items[1]?.textContent).toContain("SHAPE_HIGHMEM");
    const radios = items.map((li) => li.querySelector("input"));
    expect(radios.map((r) => r?.disabled)).toEqual([false, false, true]);
    expect(items[2]?.textContent).toContain("Non éligible pour ce compte");
    expect(items[2]?.textContent).toContain(t("cost.rate.unknown"));
    const reason = radios[2]?.getAttribute("aria-describedby") ?? "";
    expect(host.querySelector(`#${reason}`)?.textContent).toBe("Non éligible pour ce compte");
    expect(f.calls.filter((c) => c.cmd === "catalog_get").map((c) => c.input)).toEqual([{ refresh: false }]);
    view.dispose();
  });
});

describe("ENF-RES-001", () => {
  test("enf_res_001_offline_data_keep_their_age_and_the_reason", async () => {
    const stale = appError("COLAB_UNAVAILABLE", { detail: "Colab indisponible" });
    const f = fakeCtx({ ...all, runtime_list: () => runtimes({ fetched_at: NOW - 2 * 60_000, stale }) });
    const { host, view } = mount(f, runtimesScreen);
    await settle();
    const age = host.querySelector(".age--stale")?.textContent ?? "";
    expect(age).toContain(t("data.stale"));
    expect(age).toContain("COLAB_UNAVAILABLE");
    expect(age).toMatch(/2\smin/);
    // La donnée reste affichée.
    expect(host.querySelector("[data-runtime='rt-1']")).not.toBeNull();
    view.dispose();
  });
});

describe("EXF-AUTH-017", () => {
  test("exf_auth_017_settings_shows_the_expiry_from_google_from_testing_or_unknown", async () => {
    const at = NOW + 7 * 24 * HOUR;
    const cases: [AuthStatus["testing_expiry"], string][] = [
      [{ at, source: "token_response" }, `${formatDateTime(new Date(at), "fr")} (donnée par Google)`],
      [{ at, source: "testing_declared" }, `${formatDateTime(new Date(at), "fr")} (${t("settings.expiry.source.testing_declared")})`],
      [null, t("settings.expiry.unknown")],
    ];
    for (const [expiry, expected] of cases) {
      const f = fakeCtx({ ...all, auth_status: () => auth({ testing_expiry: expiry }) });
      const { host, view } = mount(f, settingsScreen);
      await settle();
      const dts = [...host.querySelectorAll("dt")];
      const dt = dts.find((d) => d.textContent === t("settings.expiry"));
      expect(dt?.nextElementSibling?.textContent).toBe(expected);
      view.dispose();
    }
  });
});

describe("EXF-AUTH-012", () => {
  test("exf_auth_012_expiry_banner_appears_only_when_rust_flags_it_with_the_date", () => {
    const f = fakeCtx(all);
    const root = document.createElement("div");
    const media = { matches: false, addEventListener: () => {}, removeEventListener: () => {} } as unknown as MediaQueryList;
    const shell = mountShell(root, f.ctx, media);
    const at = NOW + 23 * HOUR;
    const set = (expiry_banner: boolean): void =>
      f.ctx.store.set((s) => ({
        ...s,
        auth: { loading: false, data: auth({ testing_expiry: { at, source: "testing_declared" }, expiry_banner }), error: null },
      }));
    set(false);
    expect(root.querySelector("[data-code='AUTH_EXPIRY']")).toBeNull();
    set(true);
    const banner = root.querySelector("[data-code='AUTH_EXPIRY']");
    expect(banner?.textContent).toContain(formatDateTime(new Date(at), "fr"));
    expect(banner?.querySelector("button")).toBeNull();
    shell.dispose();
  });
});

describe("EXF-CFG-005 (écran)", () => {
  test("partial_cfg_005_testing_box_saves_only_testing_project_and_shows_the_saved_value", async () => {
    let saved: unknown;
    const f = fakeCtx({
      ...all,
      settings_save: (input) => {
        saved = input;
        return settings({ testing_project: true });
      },
    });
    const { host, view } = mount(f, settingsScreen);
    await settle();
    const box = host.querySelector<HTMLInputElement>("#testing-project");
    if (box === null) throw new Error("case absente");
    expect(box.checked).toBe(false);
    box.checked = true;
    box.dispatchEvent(new Event("change"));
    await settle();
    expect(saved).toEqual({ testing_project: true });
    expect(host.querySelector<HTMLInputElement>("#testing-project")?.checked).toBe(true);
    expect(host.textContent).toContain(t("settings.saved"));
    // L'échéance est relue après l'enregistrement.
    expect(f.calls.filter((c) => c.cmd === "auth_status").length).toBeGreaterThanOrEqual(2);
    view.dispose();
  });

  test("partial_cfg_005_refused_save_shows_the_error_and_rereads_the_file_value", async () => {
    const f = fakeCtx({ ...all, settings_save: () => appError("CONFIG_IO", { detail: "config.toml" }, "user_action") });
    const { host, view } = mount(f, settingsScreen);
    await settle();
    const box = host.querySelector<HTMLInputElement>("#testing-project");
    if (box === null) throw new Error("case absente");
    box.checked = true;
    box.dispatchEvent(new Event("change"));
    await settle();
    expect(host.textContent).toContain("CONFIG_IO");
    expect(host.querySelector<HTMLInputElement>("#testing-project")?.checked).toBe(false);
    view.dispose();
  });
});

describe("EXF-AUTH-008", () => {
  test("exf_auth_008_assistant_shows_the_seven_steps_in_order_and_imports_natively", async () => {
    const f = fakeCtx({
      ...all,
      auth_status: () => auth({ state: "not_configured", account_email: null, scopes: null }),
      settings_get: () => settings({ client_id: "" }),
      auth_import_client_file: () => ({ outcome: "imported", status: auth({ state: "disconnected" }) }),
      open_external: () => null,
    });
    const { host, view } = mount(f, setupScreen);
    await settle();
    const steps = [...host.querySelectorAll<HTMLElement>("ol.steps > li")];
    expect(steps.map((s) => s.dataset["step"])).toEqual(["1", "2", "3", "4", "5", "6", "7"]);
    for (const [i, s] of steps.entries()) {
      expect(s.querySelector(".step__text")?.textContent).toBe(t(`setup.step.${i + 1}`));
    }
    expect(steps[3]?.textContent).toContain("utilisateur test");
    // Étape 1 : la console par `open_external` (EXF-IPC-005).
    steps[0]?.querySelector("button")?.click();
    // Étape 6 : sélecteur natif, aucun champ de saisie du secret.
    expect(host.querySelector("input[type='text'], input[type='password'], textarea")).toBeNull();
    steps[5]?.querySelector("button")?.click();
    await settle();
    expect(f.calls.map((c) => c.cmd)).toContain("auth_import_client_file");
    expect(f.calls.find((c) => c.cmd === "open_external")?.input).toEqual({ link: "cloud_console_guide" });
    expect(host.querySelector(".login-state")?.textContent).toBe(t("setup.state.disconnected"));
    expect(host.querySelector("[data-action='setup.connect']")).not.toBeNull();
    view.dispose();
  });
});

describe("EXF-DIAG-001 (écran)", () => {
  test("partial_diag_001_diagnostic_screen_lists_every_line_with_status_text_and_copies_the_report", async () => {
    const f = fakeCtx(all);
    const { host, view } = mount(f, diagnosticScreen);
    await settle();
    const rows = [...host.querySelectorAll<HTMLElement>("tr[data-check]")];
    expect(rows.map((r) => r.dataset["check"])).toEqual(["version", "database", "subscription"]);
    expect(rows[1]?.textContent).toContain("Sans objet");
    expect(rows[2]?.textContent).toContain("Erreur");
    expect(host.textContent).toContain(t("diagnostic.exit.2"));
    host.querySelector<HTMLButtonElement>("[data-action='diagnostic.copy']")?.click();
    await settle();
    expect(f.copied[0]?.split("\n")).toHaveLength(3);
    view.dispose();
  });
});

describe("EXF-UI-008", () => {
  test("exf_ui_008_screens_release_their_subscriptions_and_listeners", async () => {
    const f = fakeCtx(all);
    const media = { matches: false, addEventListener: () => {}, removeEventListener: () => {} } as unknown as MediaQueryList;
    const root = document.createElement("div");
    const shell = mountShell(root, f.ctx, media);
    const stop = f.ctx.events.on("auth://state", () => {});
    await settle();
    const before = [f.ctx.store.subscriberCount(), f.ctx.events.count()];
    for (let i = 0; i < 100; i += 1) {
      for (const screen of [homeScreen, gpuScreen, runtimesScreen, settingsScreen, diagnosticScreen, setupScreen]) {
        const v = screen(f.ctx)(shell.outlet, { segments: [] });
        v.dispose();
      }
    }
    await settle();
    expect([f.ctx.store.subscriberCount(), f.ctx.events.count()]).toEqual(before);
    expect(shell.outlet.childElementCount).toBe(0);
    stop();
    // Jalon 3 : la barre supérieure écoute `guard://alert`, et la coque
    // `runtime://state` (annonces, ENF-ACC-003), retirés avec elles.
    expect(f.ctx.events.count()).toBe(2);
    shell.dispose();
    expect(f.ctx.events.count()).toBe(0);
  });
});

// --- Passe 2 du lot 2b-2b ---

/** Promesse résolue à la main (réponses dans le désordre). */
function deferred<T>(): { promise: Promise<T>; resolve: (v: T) => void } {
  let resolve: (v: T) => void = () => {
    throw new Error("deferred non initialisé");
  };
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

describe("EXF-UI-007 (Diagnostic)", () => {
  test("exf_ui_007_diagnostic_detail_is_masked_on_screen_and_in_the_copy", async () => {
    const leaky: DoctorReport = {
      checks: [
        { id: "runtimes", status: "error", detail: "échec sur https://x.colab.dev/api/status gaiaID=1234567" },
      ],
      exit_code: 2,
    };
    const f = fakeCtx({ ...all, doctor_run: () => leaky });
    const { host, view } = mount(f, diagnosticScreen);
    await settle();
    const detail = host.querySelector("tr[data-check='runtimes'] .detail")?.textContent ?? "";
    expect(detail).not.toContain("colab.dev");
    expect(detail).not.toContain("1234567");
    expect(detail).toContain(t("error.masked"));
    host.querySelector<HTMLButtonElement>("[data-action='diagnostic.copy']")?.click();
    await settle();
    expect(f.copied[0]).not.toContain("colab.dev");
    expect(f.copied[0]).not.toContain("1234567");
    expect(f.copied[0]).toContain(t("error.masked"));
    view.dispose();
  });
});

describe("EXF-UI-002 (ordre des réponses)", () => {
  test("exf_ui_002_an_older_response_never_overwrites_a_newer_one", async () => {
    const first = deferred<RuntimeListView>();
    const second = deferred<RuntimeListView>();
    const queue = [first, second];
    const f = fakeCtx({
      ...all,
      runtime_list: () => {
        const next = queue.shift();
        if (next === undefined) throw new Error("appel de trop");
        return next.promise as unknown as RuntimeListView;
      },
    });
    const { load } = await import("../data");
    const a = load(f.ctx, "runtimes", () => f.ctx.api("runtime_list", { cursor: null, limit: 100 }));
    const b = load(f.ctx, "runtimes", () => f.ctx.api("runtime_list", { cursor: null, limit: 100 }));
    // La plus récente arrive d'abord, l'ancienne ensuite.
    second.resolve(runtimes({ fetched_at: NOW }));
    await b;
    first.resolve(runtimes({ fetched_at: NOW - HOUR }));
    await a;
    const r = f.ctx.store.get().runtimes;
    expect(r.data?.fetched_at).toBe(NOW);
    expect(r.loading).toBe(false);
  });

  test("exf_ui_002_an_older_error_never_overwrites_a_newer_response", async () => {
    const first = deferred<RuntimeListView>();
    const f = fakeCtx(all);
    const { load } = await import("../data");
    const a = load(f.ctx, "runtimes", () => first.promise);
    await load(f.ctx, "runtimes", () => Promise.resolve(runtimes({ fetched_at: NOW })));
    const { IpcError } = await import("../ipc/ipc");
    first.resolve(Promise.reject(new IpcError(appError("COLAB_UNAVAILABLE"))) as unknown as RuntimeListView);
    await a;
    const r = f.ctx.store.get().runtimes;
    expect(r.error).toBeNull();
    expect(r.data?.fetched_at).toBe(NOW);
  });
});

describe("EXF-RTM-001 (choix gardé)", () => {
  test("exf_rtm_001_selected_type_survives_a_redraw_of_the_zone", async () => {
    const f = fakeCtx(all);
    const { host, view } = mount(f, gpuScreen);
    await settle();
    host.querySelectorAll<HTMLInputElement>("li.spec input")[1]?.click();
    // Nouvelle lecture du catalogue : la zone est redessinée.
    f.ctx.store.set((s) => ({ ...s, catalog: { loading: false, data: catalog({ fetched_at: NOW }), error: null } }));
    const checked = [...host.querySelectorAll<HTMLInputElement>("li.spec input")].map((i) => i.checked);
    expect(checked).toEqual([false, true, false]);
    // Le type choisi a disparu du catalogue : plus rien de coché.
    f.ctx.store.set((s) => ({
      ...s,
      catalog: { loading: false, data: catalog({ specs: catalog().specs.filter((x) => x.accelerator !== "A100") }), error: null },
    }));
    expect([...host.querySelectorAll<HTMLInputElement>("li.spec input")].map((i) => i.checked)).toEqual([false, false]);
    view.dispose();
  });
});

describe("EXF-CST-005 (saisie gardée)", () => {
  test("partial_cst_005_typed_balance_survives_a_language_change", async () => {
    const f = fakeCtx(all);
    const { host, view } = mount(f, homeScreen);
    await settle();
    const input = host.querySelector<HTMLInputElement>("#balance-cu");
    if (input === null) throw new Error("champ absent");
    input.value = "42.5";
    f.ctx.store.set((s) => ({ ...s, lang: "en" }));
    expect(host.querySelector<HTMLInputElement>("#balance-cu")?.value).toBe("42.5");
    expect(host.querySelector("label[for='balance-cu']")?.textContent).toBe(translate("en", "home.balance.label"));
    view.dispose();
  });
});

describe("EXF-UI-008 (écouteur de l'écran Runtimes)", () => {
  test("exf_ui_008_runtimes_screen_listens_to_auth_state_and_releases_it", async () => {
    const f = fakeCtx(all);
    const before = f.ctx.events.count();
    const { view } = mount(f, runtimesScreen);
    await settle();
    // `auth://state` et, depuis le jalon 3, `runtime://state`.
    expect(f.ctx.events.count()).toBe(before + 2);
    const reads = (): number => f.calls.filter((c) => c.cmd === "runtime_list").length;
    const n = reads();
    // Reconnexion après `reauth_required` : la liste est relue.
    f.emit("auth://state", auth({ state: "reauth_required" }));
    await settle();
    expect(reads()).toBe(n);
    f.emit("auth://state", auth({ state: "connected" }));
    await settle();
    expect(reads()).toBe(n + 1);
    // Toujours connecté : pas de relecture inutile.
    f.emit("auth://state", auth({ state: "connected" }));
    await settle();
    expect(reads()).toBe(n + 1);
    view.dispose();
    expect(f.ctx.events.count()).toBe(before);
  });
});

describe("Annonces au démarrage", () => {
  test("partial_err_003_notice_list_failure_shows_the_error_then_applies_pending_notices", async () => {
    const { syncNotices } = await import("../startup");
    const outlet = document.createElement("div");
    const pending: AppNotice = { code: "COLAB_UNAVAILABLE", level: "warn", messageKey: "notice.COLAB_UNAVAILABLE", params: {}, active: true };
    const f: FakeCtx = fakeCtx({
      ...all,
      notice_list: () => {
        // Annonce reçue entre l'écoute et la réponse de `notice_list`.
        f.emit("app://notice", pending);
        return appError("APP_STATE_POISONED", {}, "fatal");
      },
    });
    await syncNotices(f.ctx, outlet);
    expect(outlet.textContent).toContain("APP_STATE_POISONED");
    expect(outlet.textContent).toContain("corr-1234");
    expect(f.ctx.store.get().notices.map((n) => n.code)).toEqual(["COLAB_UNAVAILABLE"]);
    // Après la synchronisation, les annonces s'appliquent directement.
    f.emit("app://notice", { ...pending, active: false });
    expect(f.ctx.store.get().notices).toEqual([]);
  });
});
