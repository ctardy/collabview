// Écrans des runs (jalon 5, lot D) : sortie en direct virtualisée,
// recherche, formulaire de lancement et confirmation. Commandes simulées
// (`fakeCtx`) ; la part Rust est prouvée dans `crates/app/tests/runs.rs`.
// Un test qui ne prouve que l'écran d'un critère e2e est nommé
// `partial_*` (12 §2).
import { afterEach, describe, expect, test } from "vitest";
import type { Component } from "../component";
import { appError, fakeCtx, settle, type FakeCtx, type Handlers } from "../fakeCtx";
import { mountHelp } from "../help";
import { formatNumber } from "../i18n/format";
import { translate } from "../i18n/i18n";
import type { OutputBatch } from "../ipc/generated/OutputBatch";
import type { OutputLineView } from "../ipc/generated/OutputLineView";
import type { ProjectDetailView } from "../ipc/generated/ProjectDetailView";
import type { PromptDetailView } from "../ipc/generated/PromptDetailView";
import type { RunDetailView } from "../ipc/generated/RunDetailView";
import type { RunView } from "../ipc/generated/RunView";
import type { RuntimeListView } from "../ipc/generated/RuntimeListView";
import type { RuntimeView } from "../ipc/generated/RuntimeView";
import { IpcError } from "../ipc/ipc";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { MAX_DOM_ROWS } from "../ui/outputView";
import { launchScreen, runsScreen } from "./runs";

const NOW = Date.UTC(2026, 11, 12, 9, 0, 0);
const t = (key: string, params?: Readonly<Record<string, string>>): string => translate("fr", key, params);
const PID = "01kc0000000000000000000001";
const QID = "01kc0000000000000000000002";
const RID = "01kc0000000000000000000003";
const RT = "cv-runtest1-01kc0000000000000000000001";

const run = (over: Partial<RunView> = {}): RunView => ({
  id: RID,
  project_id: PID,
  prompt_id: QID,
  prompt_version: 2,
  runtime_id: RT,
  kind: "main",
  executor_prompt_id: null,
  executor_version: null,
  params_json: "{}",
  state: "running",
  failure_reason: null,
  exit_code: null,
  created_at: NOW,
  started_at: NOW,
  ended_at: null,
  output_bytes_seen: 0,
  output_truncated: false,
  output_purged: false,
  output_lost: false,
  estimated_cu: null,
  ...over,
});

const runDetail = (): RunDetailView => ({ run: run(), prompt_title: "maillage", project_name: "Image vers 3D" });

/** Lignes `text(i)` de `from` à `to` (exclu), une ligne = `width` octets. */
function lines(from: number, to: number, text: (i: number) => string = (i) => `ligne ${i}`, width = 32): OutputLineView[] {
  const out: OutputLineView[] = [];
  for (let i = from; i < to; i += 1) out.push({ offset: i * width, text: text(i), complete: true });
  return out;
}

function batch(ls: OutputLineView[], over: Partial<OutputBatch> = {}): OutputBatch {
  const first = ls[0]?.offset ?? 0;
  const last = ls[ls.length - 1];
  const next = last === undefined ? first : last.offset + 32;
  return { run_id: RID, offset: first, next_offset: next, lines: ls, gap: null, accelerated: false, end: next, ...over };
}

const runHandlers: Handlers = {
  run_get: () => runDetail(),
  run_output_subscribe: () => ({ subscription_id: "7" }),
  run_output_unsubscribe: () => null,
};

const mounted = new Set<() => void>();
afterEach(() => {
  for (const release of [...mounted]) release();
  window.location.hash = "";
});

function screen(f: FakeCtx, which: (ctx: Ctx) => Component<RouteProps>, segments: string[]): { host: HTMLElement; release: () => void } {
  const host = document.createElement("div");
  document.body.append(host);
  const view = which(f.ctx)(host, { segments });
  const release = (): void => {
    if (mounted.delete(release)) {
      view.dispose();
      host.remove();
    }
  };
  mounted.add(release);
  return { host, release };
}

const rows = (host: HTMLElement): HTMLElement[] => [...host.querySelectorAll<HTMLElement>(".out-row")];

describe("Sortie d'un run", () => {
  test("partial_ui_006_fifty_thousand_lines_keep_at_most_2000_rows_in_the_dom_and_scrolling_up_stops_following", async () => {
    const f = fakeCtx(runHandlers, "fr", NOW);
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    for (let k = 0; k < 50; k += 1) f.output(batch(lines(k * 1000, (k + 1) * 1000)));
    await settle();
    expect(rows(host).length).toBeGreaterThan(0);
    expect(host.querySelectorAll(".out-row").length).toBeLessThanOrEqual(MAX_DOM_ROWS);
    // Défilement automatique : la dernière ligne reçue est affichée.
    expect(rows(host).at(-1)?.textContent).toBe("ligne 49999");
    const follow = host.querySelector<HTMLButtonElement>('[data-action="run.output.follow"]');
    expect(follow?.getAttribute("aria-pressed")).toBe("true");
    // L'utilisateur remonte (molette) : le défilement automatique s'arrête.
    const viewport = host.querySelector<HTMLElement>(".output")!;
    viewport.dispatchEvent(new WheelEvent("wheel", { deltaY: -120, bubbles: true }));
    f.output(batch(lines(50_000, 50_010)));
    await settle();
    expect(follow?.getAttribute("aria-pressed")).toBe("false");
    expect(rows(host).some((r) => r.textContent === "ligne 50009")).toBe(false);
    expect(host.querySelectorAll(".out-row").length).toBeLessThanOrEqual(MAX_DOM_ROWS);
    // Au clavier : `Fin` reprend le suivi.
    viewport.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
    await settle();
    expect(follow?.getAttribute("aria-pressed")).toBe("true");
    expect(rows(host).at(-1)?.textContent).toBe("ligne 50009");
  });

  test("partial_perf_006_interaction_answers_within_100_ms_while_output_streams", async () => {
    const f = fakeCtx(runHandlers, "fr", NOW);
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    for (let k = 0; k < 20; k += 1) f.output(batch(lines(k * 1000, (k + 1) * 1000)));
    const follow = host.querySelector<HTMLButtonElement>('[data-action="run.output.follow"]')!;
    const t0 = performance.now();
    follow.click();
    const spent = performance.now() - t0;
    expect(follow.getAttribute("aria-pressed")).toBe("false");
    expect(spent).toBeLessThanOrEqual(100);
    await settle();
    expect(host.querySelectorAll(".out-row").length).toBeLessThanOrEqual(MAX_DOM_ROWS);
  });

  test("partial_run_004_output_is_shown_as_text_never_as_markup", async () => {
    const f = fakeCtx(runHandlers, "fr", NOW);
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    f.output(batch([{ offset: 0, text: "<script>window.pwned = 1</script><b>gras</b>", complete: true }]));
    await settle();
    expect(rows(host)[0]?.textContent).toBe("<script>window.pwned = 1</script><b>gras</b>");
    expect(host.querySelector(".output script, .output b")).toBeNull();
  });

  test("partial_run_004_line_pieces_cut_across_batches_are_joined_in_one_row", async () => {
    const f = fakeCtx(runHandlers, "fr", NOW);
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    // Progression sans fin de ligne, puis sa suite dans le lot suivant.
    f.output(batch([{ offset: 0, text: "téléchargement 10 %", complete: false }], { next_offset: 21 }));
    f.output(batch([{ offset: 21, text: " puis 100 %", complete: true }, { offset: 33, text: "fini", complete: true }], { offset: 21, next_offset: 38 }));
    await settle();
    expect(rows(host).map((r) => r.textContent)).toEqual(["téléchargement 10 % puis 100 %", "fini"]);
  });

  test("partial_run_014_gap_marker_says_how_many_bytes_were_not_kept", async () => {
    const f = fakeCtx(runHandlers, "fr", NOW);
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    f.output(batch(lines(0, 100)));
    f.output(batch(lines(200, 210), { gap: { from: 50 * 32, to: 200 * 32 } }));
    await settle();
    const marker = host.querySelector(".out-gap");
    expect(marker?.textContent).toBe(t("run.output.gap", { bytes: formatNumber(4800, "fr") }));
    // Les lignes du trou ne sont plus affichées.
    expect(rows(host).some((r) => r.textContent === "ligne 60")).toBe(false);
    expect(rows(host).some((r) => r.textContent === "ligne 49")).toBe(true);
  });

  test("partial_perf_005_fused_batches_show_accelerated_output", async () => {
    const f = fakeCtx(runHandlers, "fr", NOW);
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    f.output(batch(lines(0, 10), { accelerated: true }));
    await settle();
    expect(host.querySelector('[data-indicator="accelerated"]')?.textContent).toBe(t("run.output.accelerated"));
    f.output(batch(lines(10, 20)));
    await settle();
    expect(host.querySelector('[data-indicator="accelerated"]')?.textContent).toBe("");
  });

  test("partial_ipc_006_leaving_the_screen_unsubscribes_and_releases_the_channel", async () => {
    const f = fakeCtx(runHandlers, "fr", NOW);
    const { release } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    expect(f.ctx.output.count()).toBe(1);
    release();
    await settle();
    expect(f.ctx.output.count()).toBe(0);
    expect(f.calls.find((c) => c.cmd === "run_output_unsubscribe")?.input).toEqual({ subscription_id: "7" });
  });
});

describe("Recherche dans la sortie", () => {
  test("partial_ui_009_fifty_thousand_lines_word_on_line_ten_is_found_and_shown", async () => {
    const needle = (i: number): string => (i === 9 ? "ligne avec AIGUILLE" : `ligne ${i}`);
    const f = fakeCtx(
      {
        ...runHandlers,
        run_output_search: () => ({ hits: [{ offset: 9 * 32, line: "ligne avec AIGUILLE" }], next_cursor: null }),
        run_output_page: (i) => batch(lines(i.from_offset / 32, i.from_offset / 32 + 100, needle)),
      },
      "fr",
      NOW,
    );
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    // 50 000 lignes reçues : la ligne 10 n'est plus dans le DOM.
    for (let k = 0; k < 50; k += 1) f.output(batch(lines(k * 1000, (k + 1) * 1000, needle)));
    await settle();
    expect(rows(host).some((r) => r.textContent?.includes("AIGUILLE"))).toBe(false);
    const input = host.querySelector<HTMLInputElement>("#run-search")!;
    input.value = "aiguille";
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();
    // La recherche porte sur toute la sortie conservée (Rust), pas sur le DOM.
    expect(f.calls.find((c) => c.cmd === "run_output_search")?.input).toEqual({
      run_id: RID,
      query: "aiguille",
      case_sensitive: false,
      cursor: null,
    });
    const hit = host.querySelector<HTMLElement>(".out-row--hit");
    expect(hit?.textContent).toBe("ligne avec AIGUILLE");
    expect(f.calls.find((c) => c.cmd === "run_output_page")?.input).toEqual({ run_id: RID, from_offset: 9 * 32, max_bytes: 65536 });
    expect(host.querySelector('[data-region="search-status"]')?.textContent).toBe(t("run.search.at", { n: "1", total: "1" }));
    // Retour au direct.
    host.querySelector<HTMLButtonElement>('[data-action="run.output.live"]')?.click();
    await settle();
    expect(rows(host).at(-1)?.textContent).toBe("ligne 49999");
  });

  test("partial_ui_009_keyboard_moves_between_hits_and_loads_the_next_page", async () => {
    const pages = [
      { hits: [{ offset: 0, line: "a x" }, { offset: 32, line: "b x" }], next_cursor: "64" },
      { hits: [{ offset: 64, line: "c x" }], next_cursor: null },
    ];
    const f = fakeCtx(
      {
        ...runHandlers,
        run_output_search: () => pages.shift() ?? appError("UNREGISTERED_ERROR"),
        run_output_page: (i) => batch([{ offset: i.from_offset, text: `@${i.from_offset}`, complete: true }]),
      },
      "fr",
      NOW,
    );
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    const input = host.querySelector<HTMLInputElement>("#run-search")!;
    input.value = "x";
    const key = (k: string, shift = false): void => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: k, shiftKey: shift, bubbles: true }));
    };
    key("Enter");
    await settle();
    expect(host.querySelector(".out-row--hit")?.textContent).toBe("@0");
    key("Enter");
    await settle();
    expect(host.querySelector(".out-row--hit")?.textContent).toBe("@32");
    key("Enter");
    await settle();
    expect(host.querySelector(".out-row--hit")?.textContent).toBe("@64");
    expect(f.calls.filter((c) => c.cmd === "run_output_search").at(-1)?.input).toMatchObject({ cursor: "64" });
    key("Enter", true);
    await settle();
    expect(host.querySelector(".out-row--hit")?.textContent).toBe("@32");
  });

  test("partial_ui_009_end_of_hits_on_an_active_run_searches_again_after_the_last_hit", async () => {
    const cursors: (string | null)[] = [];
    const setup = (state: RunView["state"]): FakeCtx =>
      fakeCtx(
        {
          ...runHandlers,
          run_get: () => ({ ...runDetail(), run: run({ state }) }),
          run_output_search: (i) => {
            cursors.push(i.cursor);
            return i.cursor === null
              ? { hits: [{ offset: 0, line: "a x" }], next_cursor: null }
              : { hits: [{ offset: 64, line: "c x" }], next_cursor: null };
          },
          run_output_page: (i) => batch([{ offset: i.from_offset, text: `@${i.from_offset}`, complete: true }]),
        },
        "fr",
        NOW,
      );
    const enter = async (host: HTMLElement): Promise<void> => {
      const input = host.querySelector<HTMLInputElement>("#run-search")!;
      input.value = "x";
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      await settle();
    };
    // Run actif : la sortie a pu avancer, la recherche repart après la
    // dernière occurrence au lieu de revenir à la première.
    const active = screen(setup("running"), runsScreen, ["runs", RID]);
    await settle();
    await enter(active.host);
    expect(active.host.querySelector(".out-row--hit")?.textContent).toBe("@0");
    await enter(active.host);
    expect(cursors).toEqual([null, "1"]);
    expect(active.host.querySelector(".out-row--hit")?.textContent).toBe("@64");
    active.release();
    // Run terminé : rien de nouveau possible, retour à la première.
    cursors.length = 0;
    const done = screen(setup("succeeded"), runsScreen, ["runs", RID]);
    await settle();
    await enter(done.host);
    await enter(done.host);
    expect(cursors).toEqual([null]);
    expect(done.host.querySelector(".out-row--hit")?.textContent).toBe("@0");
  });

  test("partial_ui_009_a_stale_search_answer_never_replaces_a_newer_one", async () => {
    // Saut vers une occurrence : la page de la 2e occurrence répond après
    // celle de la 1re, demandée ensuite ; recherche abandonnée qui échoue
    // après la suivante : son erreur ne s'affiche pas.
    let releaseJump: (b: OutputBatch) => void = () => undefined;
    let failSearch: (e: unknown) => void = () => undefined;
    let jumps = 0;
    let searches = 0;
    const f = fakeCtx(
      {
        ...runHandlers,
        run_output_search: (i) => {
          searches += 1;
          if (i.query === "lent")
            return new Promise((_, reject) => {
              failSearch = reject;
            }) as never;
          return { hits: [{ offset: 0, line: "a x" }, { offset: 32, line: "b x" }], next_cursor: null };
        },
        run_output_page: (i) => {
          jumps += 1;
          const page = batch([{ offset: i.from_offset, text: `@${i.from_offset}`, complete: true }]);
          if (i.from_offset === 32)
            return new Promise<OutputBatch>((r) => {
              releaseJump = r;
            }) as never;
          return page;
        },
      },
      "fr",
      NOW,
    );
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    const input = host.querySelector<HTMLInputElement>("#run-search")!;
    input.value = "x";
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();
    expect(host.querySelector(".out-row--hit")?.textContent).toBe("@0");
    const hits = (): HTMLButtonElement[] => [...host.querySelectorAll<HTMLButtonElement>(".search__hit")];
    hits()[1]?.click();
    hits()[0]?.click();
    await settle();
    expect(jumps).toBe(3);
    releaseJump(batch([{ offset: 32, text: "@32", complete: true }]));
    await settle();
    expect(host.querySelector(".out-row--hit")?.textContent).toBe("@0");
    expect(hits()[0]?.getAttribute("aria-current")).toBe("true");
    expect(host.querySelector('[data-region="search-status"]')?.textContent).toBe(t("run.search.at", { n: "1", total: "2" }));

    input.value = "lent";
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    input.value = "x";
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();
    expect(searches).toBe(3);
    failSearch(new IpcError(appError("UNREGISTERED_ERROR")));
    await settle();
    expect(host.querySelector(".form-status")?.textContent).toBe("");
    expect(host.querySelector(".out-row--hit")?.textContent).toBe("@0");
  });
});

// ------------------------------------------------------------ Lancement

const SCHEMA = JSON.stringify({
  steps: { type: "integer", description: "Pas", min: 1, max: 50, default: 20 },
  scale: { type: "number", description: "Échelle", min: 0.5, max: 2 },
  label: { type: "string", description: "Nom", default: "x" },
  fast: { type: "boolean", description: "Rapide", default: false },
  mode: { type: "enum", description: "Mode", values: ["a", "b"], default: "a" },
  images: { type: "files", description: "Images", min: 0, max: 2 },
});

const promptDetail = (): PromptDetailView => ({
  prompt: {
    id: QID,
    project_id: PID,
    title: "maillage",
    kind: "code",
    current_version: 2,
    created_at: NOW,
    archived_at: null,
    launch_blockers: [],
  },
  version: { version: 2, body: "x = 1\n", params_schema: SCHEMA, created_at: NOW },
  versions: [{ version: 2, created_at: NOW }],
});

const projectDetail = (): ProjectDetailView => ({
  project: {
    id: PID,
    name: "Image vers 3D",
    description: "",
    sensitive: false,
    output_dir: "D:\\sorties",
    executor_prompt_id: null,
    created_at: NOW,
    updated_at: NOW,
    archived_at: null,
  },
  files: [{ id: "f1", name: "photo.png", local_path: "D:\\photo.png", size_bytes: 3, sha256: "ab", added_at: NOW }],
});

const runtime = (over: Partial<RuntimeView> = {}): RuntimeView => ({
  id: RT,
  variant: "VARIANT_GPU",
  accelerator: "T4",
  shape: "SHAPE_STANDARD",
  first_seen_at: NOW,
  rate: { cu_per_hour: 1.24, source: "unverified_default" },
  estimated_cu: 0,
  minimum: false,
  pilot: {
    state: "ready",
    origin: "app",
    other_installation: false,
    creating: false,
    countdown: null,
    session_cu: null,
    session_cap_cu: null,
    cap_alert: false,
    unknown_rate: false,
    unknown_run: "none",
    stop_reason: null,
    stop_failed: null,
    creation_error: null,
    closure: null,
  },
  ...over,
});

const runtimeList = (items: RuntimeView[]): RuntimeListView => ({
  items,
  next_cursor: null,
  total: items.length,
  fetched_at: NOW,
  stale: null,
  pilot: null,
  pilot_error: null,
});

const launchHandlers: Handlers = {
  project_get: () => projectDetail(),
  prompt_get: () => promptDetail(),
  runtime_list: () => {
    const stopped = runtime();
    return runtimeList([
      runtime(),
      runtime({ id: "autre", pilot: null }),
      { ...stopped, id: "arrete", pilot: stopped.pilot === null ? null : { ...stopped.pilot, state: "stopped" } },
    ]);
  },
  usage_summary: () => appError("COLAB_UNAVAILABLE"),
};

const launchButton = (host: HTMLElement): HTMLButtonElement => host.querySelector<HTMLButtonElement>('[data-action="launch.open"]')!;

describe("Lancement", () => {
  test("exf_run_013_six_types_give_six_fields_and_out_of_bounds_disables_launch_with_the_reason", async () => {
    const f = fakeCtx(launchHandlers, "fr", NOW);
    const { host } = screen(f, launchScreen, ["launch", PID, QID]);
    await settle();
    const fields = [...host.querySelectorAll<HTMLElement>("[data-param]")];
    expect(fields.map((x) => x.dataset["param"])).toEqual(["fast", "images", "label", "mode", "scale", "steps"]);
    expect(host.querySelector<HTMLInputElement>('[data-param="steps"] input')?.type).toBe("number");
    expect(host.querySelector<HTMLInputElement>('[data-param="steps"] input')?.value).toBe("20");
    expect(host.querySelector<HTMLInputElement>('[data-param="fast"] input')?.type).toBe("checkbox");
    expect(host.querySelector('[data-param="mode"] select')).not.toBeNull();
    expect(host.querySelectorAll('[data-param="images"] input[type="checkbox"]')).toHaveLength(1);
    // Aide tirée de `description`, reliée au champ.
    const steps = host.querySelector<HTMLInputElement>('[data-param="steps"] input')!;
    expect(host.querySelector(`#${steps.getAttribute("aria-describedby") ?? "absent"}`)?.textContent).toBe("Pas");
    // `scale` requis sans défaut : « Lancer » désactivé avec la raison.
    expect(launchButton(host).disabled).toBe(true);
    const scale = host.querySelector<HTMLInputElement>('[data-param="scale"] input')!;
    scale.value = "1.5";
    scale.dispatchEvent(new Event("input", { bubbles: true }));
    expect(launchButton(host).disabled).toBe(false);
    // Valeur hors bornes.
    steps.value = "99";
    steps.dispatchEvent(new Event("input", { bubbles: true }));
    expect(launchButton(host).disabled).toBe(true);
    const reasons = host.querySelector(`#${launchButton(host).getAttribute("aria-describedby") ?? "absent"}`);
    expect(reasons?.textContent).toContain(t("launch.problem.max", { name: "steps", max: "50" }));
  });

  test("partial_run_001_confirmation_shows_six_elements_and_cancel_sends_nothing", async () => {
    const f = fakeCtx(launchHandlers, "fr", NOW);
    const { host } = screen(f, launchScreen, ["launch", PID, QID]);
    await settle();
    // Seul le runtime prêt créé par cette installation est proposé.
    expect([...host.querySelectorAll<HTMLOptionElement>("#launch-runtime option")].map((o) => o.value)).toEqual([RT]);
    const scale = host.querySelector<HTMLInputElement>('[data-param="scale"] input')!;
    scale.value = "1.5";
    scale.dispatchEvent(new Event("input", { bubbles: true }));
    host.querySelector<HTMLInputElement>('[data-param="images"] input[type="checkbox"]')!.click();
    launchButton(host).click();
    const dialog = document.querySelector<HTMLElement>('[data-dialog="launch-confirm"]')!;
    expect(dialog.hidden).toBe(false);
    const items = [...dialog.querySelectorAll("dt")].map((d) => d.textContent);
    expect(items).toEqual([
      t("launch.confirm.prompt"),
      t("launch.confirm.version"),
      t("launch.confirm.params"),
      t("launch.confirm.files"),
      t("launch.confirm.runtime"),
      t("launch.confirm.cost"),
    ]);
    expect(dialog.textContent).toContain("maillage");
    expect(dialog.textContent).toContain("scale = 1.5");
    expect(dialog.textContent).toContain("photo.png");
    expect(dialog.textContent).toContain(RT);
    expect(dialog.textContent).toContain("1,24");
    dialog.querySelector<HTMLButtonElement>('[data-action="launch.cancel"]')!.click();
    await settle();
    expect(dialog.hidden).toBe(true);
    expect(f.calls.some((c) => c.cmd === "run_start")).toBe(false);
  });

  test("partial_run_001_confirmed_launch_reports_the_engine_is_not_shipped", async () => {
    const f = fakeCtx({ ...launchHandlers, run_start: () => appError("RUNS_NOT_AVAILABLE", {}, "fatal") }, "fr", NOW);
    const { host } = screen(f, launchScreen, ["launch", PID, QID]);
    await settle();
    const scale = host.querySelector<HTMLInputElement>('[data-param="scale"] input')!;
    scale.value = "1.5";
    scale.dispatchEvent(new Event("input", { bubbles: true }));
    launchButton(host).click();
    document.querySelector<HTMLButtonElement>('[data-action="launch.confirm"]')!.click();
    await settle();
    expect(f.calls.find((c) => c.cmd === "run_start")?.input).toEqual({
      project_id: PID,
      prompt_id: QID,
      version: 2,
      params: { fast: false, images: [], label: "x", mode: "a", scale: 1.5, steps: 20 },
      file_ids: [],
      runtime_id: RT,
    });
    expect(host.textContent).toContain(t("error.RUNS_NOT_AVAILABLE"));
    expect(window.location.hash).toBe("");
  });

  test("partial_run_001_without_a_ready_runtime_launch_is_disabled_with_the_reason", async () => {
    const f = fakeCtx({ ...launchHandlers, runtime_list: () => runtimeList([]) }, "fr", NOW);
    const { host } = screen(f, launchScreen, ["launch", PID, QID]);
    await settle();
    expect(launchButton(host).disabled).toBe(true);
    expect(host.textContent).toContain(t("launch.problem.no_runtime"));
  });
});

describe("Clavier (ENF-ACC-002)", () => {
  test("partial_acc_002_help_lists_new_run_and_search_and_n_opens_the_launch_form", async () => {
    const f = fakeCtx({}, "fr", NOW);
    const bar = document.createElement("div");
    document.body.append(bar);
    const help = mountHelp(bar, f.ctx);
    const link = document.createElement("a");
    link.dataset["action"] = "prompt.launch";
    link.href = `#/launch/${PID}/${QID}`;
    document.body.append(link);
    try {
      bar.querySelector<HTMLButtonElement>('[data-action="help"]')!.click();
      const dialog = document.querySelector('[role="dialog"]');
      expect(dialog?.textContent).toContain(t("help.shortcut.new_run"));
      expect(dialog?.textContent).toContain(t("help.shortcut.search"));
      document.querySelector<HTMLButtonElement>('[data-action="help.close"]')!.click();
      document.documentElement.dispatchEvent(new KeyboardEvent("keydown", { key: "n", bubbles: true }));
      expect(window.location.hash).toBe(`#/launch/${PID}/${QID}`);
    } finally {
      help.dispose();
      link.remove();
      bar.remove();
    }
  });

  test("partial_acc_002_ctrl_f_moves_focus_to_the_output_search", async () => {
    const f = fakeCtx(runHandlers, "fr", NOW);
    const { host } = screen(f, runsScreen, ["runs", RID]);
    await settle();
    document.documentElement.dispatchEvent(new KeyboardEvent("keydown", { key: "f", ctrlKey: true, bubbles: true }));
    expect(document.activeElement).toBe(host.querySelector("#run-search"));
  });
});
