// Tests du réfuteur (jalon 5, lot D) : défauts trouvés dans l'écran des
// runs et le modèle de la sortie. Chacun échoue sur le code livré.
import { afterEach, describe, expect, test } from "vitest";
import { appError, fakeCtx, settle } from "../fakeCtx";
import type { OutputBatch } from "../ipc/generated/OutputBatch";
import type { RunDetailView } from "../ipc/generated/RunDetailView";
import { OutputModel, ROW_CHARS_MAX } from "../ui/outputModel";
import { runsScreen } from "./runs";

const NOW = Date.UTC(2026, 11, 12, 9, 0, 0);
const RID = "01kc0000000000000000000003";

const detail = (): RunDetailView => ({
  run: {
    id: RID,
    project_id: "01kc0000000000000000000001",
    prompt_id: "01kc0000000000000000000002",
    prompt_version: 1,
    runtime_id: "cv-runtest1-01kc0000000000000000000001",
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
  },
  prompt_title: "p",
  project_name: "q",
});

const released: (() => void)[] = [];
afterEach(() => {
  for (const r of released.splice(0)) r();
});

describe("Réfuteur : modèle de la sortie", () => {
  // 08 §4 : « lignes affichées coupées à 4 096 caractères ». Rust envoie
  // des morceaux de ligne jusqu'à 16 Kio (LINE_MAX_BYTES) : un morceau
  // unique de 10 000 caractères doit être coupé, pas affiché d'un bloc.
  test("partial_ui_006_refuter_a_single_16_kib_piece_is_cut_at_4096_chars", () => {
    const m = new OutputModel();
    const text = "x".repeat(10_000);
    const b: OutputBatch = {
      run_id: RID,
      offset: 0,
      next_offset: 10_001,
      lines: [{ offset: 0, text, complete: true }],
      gap: null,
      accelerated: false,
      end: 10_001,
    };
    m.apply(b);
    for (const r of m.rows) expect(r.text.length).toBeLessThanOrEqual(ROW_CHARS_MAX);
    expect(m.rows.map((r) => r.text).join("")).toBe(text);
  });
});

describe("Réfuteur : recherche dans la sortie", () => {
  // Une recherche en échec (erreur passagère) ne peut plus être relancée
  // avec la même requête : `step` voit `search.query === input.value` et
  // `hits` vide, et ne fait rien. Idem si la sortie en direct ajoute plus
  // tard des lignes qui correspondent.
  test("partial_ui_009_refuter_a_failed_search_can_be_retried_with_the_same_query", async () => {
    let n = 0;
    const f = fakeCtx(
      {
        run_get: () => detail(),
        run_output_subscribe: () => ({ subscription_id: "7" }),
        run_output_unsubscribe: () => null,
        run_output_search: () => {
          n += 1;
          return n === 1 ? appError("UNREGISTERED_ERROR") : { hits: [{ offset: 0, line: "a x" }], next_cursor: null };
        },
        run_output_page: () => ({
          run_id: RID,
          offset: 0,
          next_offset: 4,
          lines: [{ offset: 0, text: "a x", complete: true }],
          gap: null,
          accelerated: false,
          end: 4,
        }),
      },
      "fr",
      NOW,
    );
    const host = document.createElement("div");
    document.body.append(host);
    const view = runsScreen(f.ctx)(host, { segments: ["runs", RID] });
    released.push(() => {
      view.dispose();
      host.remove();
    });
    await settle();
    const input = host.querySelector<HTMLInputElement>("#run-search")!;
    input.value = "x";
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();
    expect(f.calls.filter((c) => c.cmd === "run_output_search").length).toBe(2);
    expect(host.querySelector(".out-row--hit")?.textContent).toBe("a x");
  });

  // `renderHits` ajoute un écouteur `click` par occurrence au Disposer de
  // l'écran à chaque passage (chaque saut) ; les anciens boutons sont
  // retirés du DOM mais leurs écouteurs restent retenus jusqu'à la sortie
  // de l'écran : croissance non bornée pendant la navigation au clavier.
  test("partial_ui_008_refuter_moving_between_hits_does_not_accumulate_listeners", async () => {
    const hits = Array.from({ length: 100 }, (_, i) => ({ offset: i * 4, line: `l${i} x` }));
    const f = fakeCtx(
      {
        run_get: () => detail(),
        run_output_subscribe: () => ({ subscription_id: "7" }),
        run_output_unsubscribe: () => null,
        run_output_search: () => ({ hits, next_cursor: null }),
        run_output_page: (i) => ({
          run_id: RID,
          offset: i.from_offset,
          next_offset: i.from_offset + 4,
          lines: [{ offset: i.from_offset, text: "x", complete: true }],
          gap: null,
          accelerated: false,
          end: i.from_offset + 4,
        }),
      },
      "fr",
      NOW,
    );
    const live = new Map<EventTarget, number>();
    // Prototype qui porte réellement `addEventListener` (happy-dom).
    let proto: object | null = document.createElement("button");
    while (proto !== null && !Object.prototype.hasOwnProperty.call(proto, "addEventListener")) proto = Object.getPrototypeOf(proto);
    const P = proto as EventTarget;
    const add = P.addEventListener;
    const remove = P.removeEventListener;
    P.addEventListener = function (this: EventTarget, ...a: Parameters<typeof add>) {
      live.set(this, (live.get(this) ?? 0) + 1);
      return add.apply(this, a);
    };
    P.removeEventListener = function (this: EventTarget, ...a: Parameters<typeof remove>) {
      live.set(this, (live.get(this) ?? 1) - 1);
      return remove.apply(this, a);
    };
    try {
      const host = document.createElement("div");
      document.body.append(host);
      const view = runsScreen(f.ctx)(host, { segments: ["runs", RID] });
      released.push(() => {
        view.dispose();
        host.remove();
      });
      await settle();
      const input = host.querySelector<HTMLInputElement>("#run-search")!;
      input.value = "x";
      for (let k = 0; k < 10; k += 1) {
        input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
        await settle();
      }
      // Écouteurs encore attachés à des boutons d'occurrence détachés.
      let detached = 0;
      for (const [target, count] of live) {
        if (target instanceof HTMLElement && target.classList.contains("search__hit") && !target.isConnected && count > 0) detached += count;
      }
      expect(detached).toBe(0);
    } finally {
      P.addEventListener = add;
      P.removeEventListener = remove;
    }
  });
});
