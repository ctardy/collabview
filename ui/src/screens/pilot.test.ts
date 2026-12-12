// Écrans du jalon 3 (pilotage) : arrêt d'urgence et son raccourci,
// alertes des garde-fous, runtimes pilotés, création depuis l'écran GPU.
// Commandes simulées (`fakeCtx`) : la part Rust de chaque critère est
// prouvée dans `crates/app/tests/pilot_app.rs` ; un test qui ne prouve que
// l'écran est nommé `partial_*` (12 §2).
import { afterEach, describe, expect, test, vi } from "vitest";
import { appError, fakeCtx, settle, type FakeCtx, type Handlers } from "../fakeCtx";
import { translate } from "../i18n/i18n";
import type { PilotRuntimeView } from "../ipc/generated/PilotRuntimeView";
import type { RuntimeListView } from "../ipc/generated/RuntimeListView";
import type { RuntimeView } from "../ipc/generated/RuntimeView";
import type { StopAllView } from "../ipc/generated/StopAllView";
import type { UsageSummary } from "../ipc/generated/UsageSummary";
import { mountShell } from "../shell";
import { syncLang } from "../startup";
import { gpuScreen } from "./gpu";
import { runtimesScreen } from "./runtimes";

const NOW = Date.UTC(2026, 11, 11, 12, 0, 0);
const t = (key: string, params?: Readonly<Record<string, string>>): string => translate("fr", key, params);

const pilot = (over: Partial<PilotRuntimeView> = {}): PilotRuntimeView => ({
  state: "ready",
  origin: "app",
  other_installation: false,
  creating: false,
  countdown: null,
  session_cu: 0.5,
  session_cap_cu: 10,
  cap_alert: false,
  unknown_rate: false,
  unknown_run: "not_checked",
  stop_reason: null,
  stop_failed: null,
  creation_error: null,
  closure: null,
  ...over,
});

const rt = (over: Partial<RuntimeView> = {}): RuntimeView => ({
  id: "cv-abcd1234-01hzzzzzzzzzzzzzzzzzzzzzz0",
  variant: "VARIANT_GPU",
  accelerator: "T4",
  shape: "SHAPE_STANDARD",
  first_seen_at: NOW - 3_600_000,
  rate: { cu_per_hour: 1.24, source: "unverified_default" },
  estimated_cu: 1.24,
  minimum: false,
  pilot: pilot(),
  ...over,
});

const list = (items: RuntimeView[], verifying = false): RuntimeListView => ({
  items,
  next_cursor: null,
  total: items.length,
  fetched_at: NOW,
  stale: null,
  pilot: {
    verifying,
    daily: { known_cu: 1.24, unknown_rate_runtimes: 0, minimum: false },
    daily_cap_reached: false,
    guards_blind: null,
    store_error: null,
  },
  pilot_error: null,
});

const usage: UsageSummary = {
  day: "2026-12-11",
  consumed: { known_cu: 1.24, unknown_rate_runtimes: 0, minimum: false },
  rate_sources: ["unverified_default"],
  daily_cap_cu: 20,
  balance: null,
};

const base: Handlers = {
  auth_status: () => ({
    state: "connected",
    vault_cause: null,
    account_email: null,
    scopes: null,
    testing_expiry: null,
    expiry_banner: false,
    login_pending: false,
    login_error: null,
    warnings: [],
  }),
  runtime_list: () => list([rt()]),
  usage_summary: () => usage,
};

// Tout ce qu'un test monte est libéré après lui, même si une assertion
// échoue : un écran ou un abonnement laissé en place fausserait les tests
// suivants.
const mounted = new Set<() => void>();

/** Enregistre `release` ; la fonction rendue le libère une seule fois. */
function track(release: () => void): () => void {
  const once = (): void => {
    if (mounted.delete(once)) release();
  };
  mounted.add(once);
  return once;
}

afterEach(() => {
  for (const release of [...mounted]) release();
});

function shell(f: FakeCtx): { root: HTMLElement; dispose: () => void } {
  const root = document.createElement("div");
  document.body.append(root);
  const media = { matches: false, addEventListener: () => {}, removeEventListener: () => {} } as unknown as MediaQueryList;
  const s = mountShell(root, f.ctx, media);
  return {
    root,
    dispose: track(() => {
      s.dispose();
      root.remove();
    }),
  };
}

function screen(f: FakeCtx, which: typeof runtimesScreen): { host: HTMLElement; dispose: () => void } {
  const host = document.createElement("div");
  document.body.append(host);
  const view = which(f.ctx)(host, { segments: [] });
  return {
    host,
    dispose: track(() => {
      view.dispose();
      host.remove();
    }),
  };
}

const emergencyButton = (root: HTMLElement): HTMLButtonElement => {
  const b = root.querySelector<HTMLButtonElement>('[data-action="emergency-stop"]');
  if (b === null) throw new Error("bouton d'arrêt d'urgence absent");
  return b;
};

const report = (results: StopAllView["results"], discovered: string[] = [], store_error: StopAllView["store_error"] = null): StopAllView => ({
  results,
  discovered,
  store_error,
});

const stopAllCalls = (f: FakeCtx): unknown[] => f.calls.filter((c) => c.cmd === "runtime_stop_all").map((c) => c.input);

describe("EXF-CST-014", () => {
  test("partial_cst_014_emergency_button_stops_without_confirmation_and_shows_each_result", async () => {
    const answers = [
      report(
        [
          { runtime_id: "cv-a", outcome: "stopped", error: null },
          { runtime_id: "cv-b", outcome: "failed", error: appError("STOP_FAILED") },
        ],
        ["autre-notebook"],
        appError("DB_LOCKED"),
      ),
      report([{ runtime_id: "cv-b", outcome: "stopped", error: null }], ["autre-notebook"]),
      report([{ runtime_id: "autre-notebook", outcome: "stopping", error: null }]),
    ];
    const f = fakeCtx({ ...base, runtime_stop_all: () => answers.shift() ?? report([]) });
    const s = shell(f);
    emergencyButton(s.root).click();
    await settle();
    expect(stopAllCalls(f)).toEqual([{ include_discovered: false }]);
    const zone = s.root.querySelector<HTMLElement>(".emergency__report");
    expect(zone?.getAttribute("aria-live")).toBe("polite");
    const text = zone?.textContent ?? "";
    expect(text).toContain(t("emergency.summary", { count: "2", failed: "1" }));
    expect(text).toContain(t("emergency.result", { id: "cv-a", outcome: t("emergency.outcome.stopped") }));
    expect(text).toContain("STOP_FAILED");
    // Échec d'écriture en base : affiché avec son code (06 §2).
    expect(text).toContain("DB_LOCKED");
    // Échec → nouvelle tentative proposée.
    zone?.querySelector<HTMLButtonElement>('[data-action="emergency.retry"]')?.click();
    await settle();
    expect(stopAllCalls(f)).toHaveLength(2);
    // Puis l'arrêt des `discovered` est proposé (confirmations natives côté Rust).
    expect(zone?.textContent).toContain("autre-notebook");
    zone?.querySelector<HTMLButtonElement>('[data-action="emergency.stopDiscovered"]')?.click();
    await settle();
    expect(stopAllCalls(f)[2]).toEqual({ include_discovered: true });
    s.dispose();
  });

  test("partial_cst_014_command_error_is_shown_with_code_and_correlation", async () => {
    const f = fakeCtx({ ...base, runtime_stop_all: () => appError("PILOT_UNAVAILABLE", { detail: "x" }, "fatal") });
    const s = shell(f);
    emergencyButton(s.root).click();
    await settle();
    const text = s.root.querySelector(".emergency__report")?.textContent ?? "";
    expect(text).toContain("PILOT_UNAVAILABLE");
    expect(text).toContain("corr-1234");
    s.dispose();
  });
});

describe("EXF-UI-010", () => {
  const combo = (target: HTMLElement): void => {
    target.dispatchEvent(new KeyboardEvent("keydown", { code: "KeyS", key: "S", ctrlKey: true, altKey: true, shiftKey: true, bubbles: true }));
  };

  test("partial_ui_010_shortcut_stops_outside_fields_and_is_inactive_in_inputs", async () => {
    const f = fakeCtx({ ...base, runtime_stop_all: () => report([]) });
    const s = shell(f);
    const input = document.createElement("input");
    const area = document.createElement("textarea");
    const editable = document.createElement("div");
    editable.contentEditable = "true";
    s.root.append(input, area, editable);
    for (const field of [input, area]) combo(field);
    await settle();
    expect(stopAllCalls(f)).toHaveLength(0);
    // Combinaison incomplète : rien.
    s.root.dispatchEvent(new KeyboardEvent("keydown", { code: "KeyS", ctrlKey: true, shiftKey: true, bubbles: true }));
    await settle();
    expect(stopAllCalls(f)).toHaveLength(0);
    combo(s.root);
    await settle();
    expect(stopAllCalls(f)).toEqual([{ include_discovered: false }]);
    s.dispose();
  });
});

describe("Aide `?`", () => {
  test("partial_ui_010_help_lists_the_emergency_shortcut_and_is_keyboard_accessible", () => {
    const f = fakeCtx(base);
    const s = shell(f);
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]');
    expect(dialog?.hidden).toBe(true);
    const open = s.root.querySelector<HTMLButtonElement>('[data-action="help"]');
    expect(open?.getAttribute("aria-label")).toBe(t("help.open"));
    open?.focus();
    open?.click();
    expect(dialog?.hidden).toBe(false);
    expect(dialog?.getAttribute("aria-modal")).toBe("true");
    expect(dialog?.textContent).toContain(t("help.shortcut.emergency"));
    expect(dialog?.textContent).toContain(t("help.shortcut.emergency.keys"));
    expect(document.activeElement?.getAttribute("data-action")).toBe("help.close");
    // Échap ferme et rend le focus.
    document.documentElement.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(dialog?.hidden).toBe(true);
    expect(document.activeElement).toBe(open);
    // Touche `?` hors champ : ouvre ; dans un champ : rien.
    const input = document.createElement("input");
    s.root.append(input);
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "?", bubbles: true }));
    expect(dialog?.hidden).toBe(true);
    s.root.dispatchEvent(new KeyboardEvent("keydown", { key: "?", bubbles: true }));
    expect(dialog?.hidden).toBe(false);
    s.dispose();
    expect(document.querySelector('[role="dialog"]')).toBeNull();
  });
});

describe("guard://alert", () => {
  test("partial_acc_003_guard_alert_is_announced_in_the_top_bar", () => {
    const f = fakeCtx(base);
    const s = shell(f);
    f.emit("guard://alert", { kind: "countdown_started", runtime_id: "cv-a", countdown_s: 60, measured: "31", threshold: "30" });
    const alert = s.root.querySelector<HTMLElement>(".topbar__alert");
    expect(alert?.getAttribute("role")).toBe("alert");
    expect(alert?.textContent).toBe(t("guard.alert.countdown_started", { runtime_id: "cv-a", countdown_s: "60", kind: "countdown_started" }));
    f.emit("guard://alert", { kind: "inconnu_futur", runtime_id: null, countdown_s: null, measured: null, threshold: null });
    expect(alert?.textContent).toBe(t("guard.alert.other", { kind: "inconnu_futur" }));
    s.dispose();
  });
});

describe("Annonces (ENF-ACC-003)", () => {
  test("enf_acc_003_runtime_turning_ready_is_announced_in_the_aria_live_region", () => {
    const f = fakeCtx(base);
    const s = shell(f);
    const live = s.root.querySelector<HTMLElement>(':scope > [aria-live="polite"]');
    expect(live).not.toBeNull();
    const starting = rt({ pilot: pilot({ state: "starting" }) });
    f.emit("runtime://state", starting);
    expect(live?.textContent).toBe("");
    f.emit("runtime://state", rt());
    expect(live?.textContent).toBe(t("live.runtimeReady", { id: starting.id }));
    // Même état publié de nouveau : aucune nouvelle annonce.
    if (live !== null) live.textContent = "";
    f.emit("runtime://state", rt());
    expect(live?.textContent).toBe("");
    // Runtime déjà prêt à sa première publication (relu au démarrage) :
    // rien n'a changé pour l'utilisateur, aucune annonce.
    f.emit("runtime://state", rt({ id: "cv-abcd1234-01hzzzzzzzzzzzzzzzzzzzzzz9" }));
    expect(live?.textContent).toBe("");
    s.dispose();
  });
});

describe("Runtimes pilotés", () => {
  test("partial_cst_010_countdown_is_visible_and_cancellable", async () => {
    const id = rt().id;
    const f = fakeCtx({
      ...base,
      runtime_list: () => list([rt({ pilot: pilot({ countdown: { reason: "idle", remaining_s: 42 } }) })]),
      guard_cancel_countdown: () => rt(),
    });
    const v = screen(f, runtimesScreen);
    await settle();
    const timer = v.host.querySelector('[role="timer"]');
    expect(timer?.textContent).toBe(t("runtimes.countdown.idle", { seconds: "42" }));
    v.host.querySelector<HTMLButtonElement>('[data-action="runtimes.cancelCountdown"]')?.click();
    await settle();
    expect(f.calls.find((c) => c.cmd === "guard_cancel_countdown")?.input).toEqual({ runtime_id: id });
    expect(v.host.querySelector('[aria-live="polite"]')?.textContent).toContain(t("runtimes.countdownCancelled", { id }));
    v.dispose();
  });

  test("partial_rtm_021_verifying_hides_stored_states_until_first_reconciliation", async () => {
    const f = fakeCtx({ ...base, runtime_list: () => list([rt()], true) });
    const v = screen(f, runtimesScreen);
    await settle();
    expect(v.host.textContent).toContain(t("runtimes.verifying"));
    expect(v.host.textContent).not.toContain(t("runtime.state.ready"));
    expect(v.host.querySelector('[data-action="runtimes.stop"]')).toBeNull();
    v.dispose();
  });

  test("partial_rtm_031_closure_period_and_its_estimated_cost_are_shown", async () => {
    const f = fakeCtx({
      ...base,
      runtime_list: () => list([rt({ pilot: pilot({ closure: { duration_s: 3 * 3600, cu: 3 * 1.24 } }) })]),
    });
    const v = screen(f, runtimesScreen);
    await settle();
    expect(v.host.textContent).toContain(t("runtimes.closure"));
    expect(v.host.textContent).toContain("3,72 CU");
    v.dispose();
  });

  test("partial_cst_012_cap_alert_offers_a_raise_and_sends_the_new_cap", async () => {
    const id = rt().id;
    const f = fakeCtx({
      ...base,
      runtime_list: () => list([rt({ pilot: pilot({ cap_alert: true, session_cu: 8.2 }) })]),
      guard_raise_cap: () => rt(),
    });
    const v = screen(f, runtimesScreen);
    await settle();
    const input = v.host.querySelector<HTMLInputElement>('input[type="number"]');
    expect(input).not.toBeNull();
    if (input !== null) input.value = "15";
    v.host.querySelector<HTMLButtonElement>('[data-action="runtimes.raiseCap"]')?.click();
    await settle();
    expect(f.calls.find((c) => c.cmd === "guard_raise_cap")?.input).toEqual({ runtime_id: id, new_cap_cu: 15 });
    v.dispose();
  });

  test("partial_rtm_008_stop_sends_runtime_stop_and_announces_errors", async () => {
    const f = fakeCtx({ ...base, runtime_stop: () => appError("NOT_CONFIRMED", {}, "user_action") });
    const v = screen(f, runtimesScreen);
    await settle();
    v.host.querySelector<HTMLButtonElement>('[data-action="runtimes.stop"]')?.click();
    await settle();
    expect(f.calls.find((c) => c.cmd === "runtime_stop")?.input).toEqual({ runtime_id: rt().id });
    expect(v.host.querySelector('[aria-live="polite"]')?.textContent).toContain("NOT_CONFIRMED");
    v.dispose();
  });

  test("runtime_state_event_reloads_the_list", async () => {
    const f = fakeCtx(base);
    const v = screen(f, runtimesScreen);
    await settle();
    const before = f.calls.filter((c) => c.cmd === "runtime_list").length;
    f.emit("runtime://state", rt());
    await settle();
    expect(f.calls.filter((c) => c.cmd === "runtime_list").length).toBe(before + 1);
    v.dispose();
  });
});

describe("Création", () => {
  test("partial_rtm_005_create_sends_the_chosen_spec_key_and_shows_the_refusal", async () => {
    const f = fakeCtx({
      ...base,
      catalog_get: () => ({
        subscription: "SUBSCRIPTION_TIER_PRO",
        specs: [{ variant: "VARIANT_GPU", accelerator: "A100", shape: "SHAPE_HIGHMEM", eligible: true, rate: { cu_per_hour: 8.16, source: "unverified_default" } }],
        fetched_at: NOW,
        stale: null,
      }),
      runtime_create: () => appError("NOT_CONFIRMED", {}, "user_action"),
    });
    const v = screen(f, gpuScreen);
    await settle();
    v.host.querySelector<HTMLButtonElement>('[data-action="gpu.create"]')?.click();
    await settle();
    expect(f.calls.some((c) => c.cmd === "runtime_create")).toBe(false);
    expect(v.host.textContent).toContain(t("gpu.chooseFirst"));
    const radio = v.host.querySelector<HTMLInputElement>('input[name="runtime-spec"]');
    radio?.click();
    radio?.dispatchEvent(new Event("change", { bubbles: true }));
    v.host.querySelector<HTMLButtonElement>('[data-action="gpu.create"]')?.click();
    await settle();
    expect(f.calls.find((c) => c.cmd === "runtime_create")?.input).toEqual({
      spec_key: { variant: "VARIANT_GPU", accelerator: "A100", shape: "SHAPE_HIGHMEM" },
    });
    expect(v.host.textContent).toContain("NOT_CONFIRMED");
    v.dispose();
  });
});

describe("Réfuteur : aide `?`", () => {
  // `aria-modal="true"` promet une fenêtre modale : le focus ne doit pas
  // en sortir par `Tab` (ENF-ACC-001, ordre de focus logique). Seul
  // élément focalisable de la boîte : `Tab` doit rester sur « Fermer ».
  test("refuteur_help_dialog_traps_the_focus", () => {
    const f = fakeCtx(base);
    const s = shell(f);
    s.root.querySelector<HTMLButtonElement>('[data-action="help"]')?.click();
    const close = document.querySelector<HTMLButtonElement>('[data-action="help.close"]');
    expect(document.activeElement).toBe(close);
    const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    close?.dispatchEvent(tab);
    expect(tab.defaultPrevented).toBe(true);
    s.dispose();
  });
});

describe("Passe 3", () => {
  test("partial_ui_010_held_shortcut_repeats_are_ignored", async () => {
    const f = fakeCtx({ ...base, runtime_stop_all: () => report([]) });
    const s = shell(f);
    const press = (repeat: boolean): void => {
      s.root.dispatchEvent(new KeyboardEvent("keydown", { code: "KeyS", ctrlKey: true, altKey: true, shiftKey: true, repeat, bubbles: true }));
    };
    press(false);
    press(true);
    press(true);
    await settle();
    expect(stopAllCalls(f)).toHaveLength(1);
    s.dispose();
  });

  test("runtime_state_bursts_are_coalesced_one_read_in_flight_plus_one_follow_up", async () => {
    let release: (() => void) | null = null;
    let reads = 0;
    const f = fakeCtx({
      ...base,
      runtime_list: () => {
        reads += 1;
        // Deuxième lecture (la première événementielle) retenue.
        if (reads === 2) {
          return new Promise<RuntimeListView>((resolve) => {
            release = () => resolve(list([rt()]));
          }) as unknown as RuntimeListView;
        }
        return list([rt()]);
      },
    });
    const v = screen(f, runtimesScreen);
    await settle();
    expect(reads).toBe(1);
    for (let i = 0; i < 10; i += 1) f.emit("runtime://state", rt());
    await settle();
    expect(reads).toBe(2);
    (release as (() => void) | null)?.();
    await settle();
    // Une seule lecture de suivi pour les neuf événements arrivés en vol.
    expect(reads).toBe(3);
    v.dispose();
  });

  test("partial_cst_010_countdown_ticks_locally_every_second_without_calls", async () => {
    vi.useFakeTimers();
    try {
      let now = NOW;
      const f = fakeCtx({
        ...base,
        runtime_list: () => list([rt({ pilot: pilot({ countdown: { reason: "idle", remaining_s: 42 } }) })]),
      });
      f.ctx.now = () => now;
      const v = screen(f, runtimesScreen);
      await vi.advanceTimersByTimeAsync(0);
      const timer = (): string => v.host.querySelector('[role="timer"]')?.textContent ?? "";
      expect(timer()).toBe(t("runtimes.countdown.idle", { seconds: "42" }));
      const calls = f.calls.length;
      now += 3000;
      await vi.advanceTimersByTimeAsync(3000);
      expect(timer()).toBe(t("runtimes.countdown.idle", { seconds: "39" }));
      expect(f.calls.length).toBe(calls);
      now += 60_000;
      await vi.advanceTimersByTimeAsync(1000);
      expect(timer()).toBe(t("runtimes.countdown.idle", { seconds: "0" }));
      v.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  test("enf_i18n_001_chosen_language_is_sent_at_start_and_on_each_change", async () => {
    const f = fakeCtx({ ...base, ui_set_lang: () => null });
    const stop = track(syncLang(f.ctx));
    f.ctx.store.set((s) => ({ ...s, lang: "en" }));
    f.ctx.store.set((s) => ({ ...s, lang: "fr" }));
    await settle();
    expect(f.calls.filter((c) => c.cmd === "ui_set_lang").map((c) => c.input)).toEqual([{ lang: "fr" }, { lang: "en" }, { lang: "fr" }]);
    stop();
  });
});
