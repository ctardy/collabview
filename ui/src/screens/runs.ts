// Runs (jalon 5, lot D ; 08 §2, 07 §4) :
// - `#/runs` : historique paginé (EXF-IPC-004), filtre par état ;
// - `#/runs/<id>` : fiche du run, sortie en direct virtualisée (EXF-UI-006,
//   ENF-PERF-006 ; lots fusionnés par image, « sortie accélérée »,
//   ENF-PERF-005 ; marqueur du trou, EXF-RUN-014) et recherche sur toute
//   la sortie conservée, avec navigation au clavier (EXF-UI-009) ;
// - `#/launch/<projet>/<prompt>` : formulaire généré depuis le schéma
//   (EXF-RUN-013), runtimes admis (07 §4.2 n° 8), confirmation qui résume
//   prompt, version, paramètres, fichiers, runtime et coût horaire
//   (EXF-RUN-001) ; annuler n'envoie rien. Le moteur d'exécution arrive au
//   lot B : `run_start` rend `RUNS_NOT_AVAILABLE` d'ici là, affiché tel
//   quel (jamais de faux succès).
// Le texte de la sortie est non fiable : il ne passe que par
// `textContent` (EXF-RUN-004, ENF-UIS-003).
import { Disposer, type Component } from "../component";
import { latestOnly, loadProject, loadPrompt, loadRun, loadRuns, loadRuntimes } from "../data";
import { formatDateTime, formatNumber } from "../i18n/format";
import type { OutputBatch } from "../ipc/generated/OutputBatch";
import type { RunStateView } from "../ipc/generated/RunStateView";
import type { RuntimeView } from "../ipc/generated/RuntimeView";
import type { SearchHitView } from "../ipc/generated/SearchHitView";
import type { OutputSubscription } from "../output";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { selectMany } from "../store";
import { rateText } from "../ui/cost";
import { el } from "../ui/dom";
import { OutputModel } from "../ui/outputModel";
import { mountOutputView } from "../ui/outputView";
import { mountParamForm, parseSchema, type ParamForm } from "../ui/paramForm";
import { statusBadge } from "../ui/statusBadge";
import type { Tone } from "../ui/icons";
import { actionStatus, bindZone, button, failUnlessDeclined, pair, run, screenParts } from "./common";

/** Adresse de la fiche d'un run. */
export const runHref = (id: string): string => `#/runs/${encodeURIComponent(id)}`;

/** Adresse du formulaire de lancement d'un prompt. */
export const launchHref = (projectId: string, promptId: string): string =>
  `#/launch/${encodeURIComponent(projectId)}/${encodeURIComponent(promptId)}`;

/** Taille d'une page de sortie ouverte par la recherche (08 §4 : 64 Kio). */
const JUMP_BYTES = 65536;

const STATES: readonly RunStateView[] = [
  "pending",
  "uploading",
  "running",
  "collecting",
  "succeeded",
  "failed",
  "cancelling",
  "cancelled",
  "interrupted",
];

/** États finals (03 §3.3) : la sortie n'avance plus. */
const FINAL_STATES: ReadonlySet<RunStateView> = new Set<RunStateView>(["succeeded", "failed", "cancelled", "interrupted"]);

const STATE_TONE: Readonly<Record<RunStateView, Tone>> = {
  pending: "info",
  uploading: "info",
  running: "info",
  collecting: "info",
  succeeded: "ok",
  failed: "error",
  cancelling: "warn",
  cancelled: "warn",
  interrupted: "error",
};

// ------------------------------------------------------------ Historique

function runList(ctx: Ctx, d: Disposer, root: HTMLElement): void {
  const filter = el(
    "select",
    { attrs: { id: "runs-state" } },
    [el("option", { text: ctx.t("runs.filter.all"), attrs: { value: "" } }), ...STATES.map((s) => el("option", { text: ctx.t(`run.state.${s}`), attrs: { value: s } }))],
  );
  const state = (): RunStateView | null => (filter.value === "" ? null : (filter.value as RunStateView));
  const host = el("div");
  root.append(el("div", { className: "field" }, [el("label", { text: ctx.t("runs.filter"), attrs: { for: "runs-state" } }), filter]), host);
  d.listen(filter, "change", () => run(loadRuns(ctx, state())));
  bindZone(ctx, host, d, "runs", {
    labelKey: "runs.list",
    emptyKey: "runs.list.empty",
    isEmpty: (p) => p.items.length === 0,
    onRetry: () => run(loadRuns(ctx, state())),
    render: (page, zd) => {
      const lang = ctx.store.get().lang;
      const items = page.items.map((r) => {
        const li = el("li", { attrs: { "data-run": r.id } }, [
          el("a", { text: ctx.t("runs.item", { created: formatDateTime(new Date(r.created_at), lang), id: r.id }), attrs: { href: runHref(r.id) } }),
        ]);
        const b = statusBadge(li, { tone: STATE_TONE[r.state], label: ctx.t(`run.state.${r.state}`) });
        zd.add(() => b.dispose());
        return li;
      });
      const nodes: Node[] = [el("ul", { className: "run-list" }, items)];
      if (page.next_cursor !== null) nodes.push(button(ctx, zd, "list.more", () => run(loadRuns(ctx, state(), true))));
      return nodes;
    },
  });
  run(loadRuns(ctx, null));
}

// ------------------------------------------------------------ Fiche d'un run

interface Search {
  query: string;
  caseSensitive: boolean;
  hits: SearchHitView[];
  next: string | null;
  at: number;
}

function runDetail(ctx: Ctx, d: Disposer, root: HTMLElement, runId: string): void {
  const head = el("div");
  bindZone(ctx, head, d, "run", {
    labelKey: "run.detail",
    emptyKey: "run.detail.empty",
    isEmpty: () => false,
    onRetry: () => run(loadRun(ctx, runId)),
    render: (v, zd) => {
      if (v.run.id !== runId) return [];
      const lang = ctx.store.get().lang;
      const r = v.run;
      const stateHost = el("span");
      const b = statusBadge(stateHost, { tone: STATE_TONE[r.state], label: ctx.t(`run.state.${r.state}`) });
      zd.add(() => b.dispose());
      const facts = [
        ...pair(ctx.t("run.prompt"), ctx.t("run.prompt.value", { title: v.prompt_title, version: String(r.prompt_version) })),
        ...pair(ctx.t("run.project"), v.project_name),
        ...pair(ctx.t("run.state"), stateHost),
        ...pair(ctx.t("run.runtime"), r.runtime_id),
        ...pair(ctx.t("run.created"), formatDateTime(new Date(r.created_at), lang)),
        ...pair(ctx.t("run.output.seen"), formatNumber(r.output_bytes_seen, lang)),
        ...pair(
          ctx.t("run.cost"),
          r.estimated_cu === null ? ctx.t("value.unknown") : ctx.t("run.cost.value", { value: formatNumber(r.estimated_cu, lang) }),
        ),
      ];
      const nodes: Node[] = [el("dl", { className: "facts" }, facts)];
      if (r.output_truncated) nodes.push(el("p", { text: ctx.t("run.output.truncated") }));
      if (r.output_purged) nodes.push(el("p", { text: ctx.t("run.output.purged") }));
      if (r.output_lost) nodes.push(el("p", { text: ctx.t("run.output.lost") }));
      return nodes;
    },
  });
  ctx.store.set((s) => ({ ...s, run: { ...s.run, data: null } }));
  run(loadRun(ctx, runId));

  // Recherche (EXF-UI-009).
  const searchStatus = el("p", { className: "search__status", attrs: { role: "status", "aria-live": "polite", "data-region": "search-status" } });
  const input = el("input", {
    attrs: { id: "run-search", type: "search", maxlength: "200", "aria-keyshortcuts": "Control+F", "aria-describedby": "run-search-help" },
  });
  const caseBox = el("input", { attrs: { id: "run-search-case", type: "checkbox" } });
  const searchHelp = el("p", { className: "field__help", attrs: { id: "run-search-help" } });
  const hitList = el("ol", { className: "search__hits" });
  const live = el("button", { attrs: { type: "button", "data-action": "run.output.live", hidden: "" } });
  const searchLabel = el("label", { attrs: { for: "run-search" } });
  const caseLabel = el("label", { attrs: { for: "run-search-case" } });
  const prev = el("button", { attrs: { type: "button", "data-action": "run.search.prev" } });
  const next = el("button", { attrs: { type: "button", "data-action": "run.search.next" } });
  const form = el("form", { className: "search", attrs: { role: "search" } }, [
    el("div", { className: "field" }, [searchLabel, input, searchHelp]),
    el("div", { className: "checkbox" }, [caseBox, caseLabel]),
    el("div", { className: "row" }, [prev, next, live]),
    searchStatus,
    hitList,
  ]);
  const outputHost = el("div");
  const status = actionStatus(ctx, d);
  root.append(head, form, status.el, outputHost);

  const liveModel = new OutputModel();
  const view = mountOutputView(outputHost, ctx);
  d.add(() => view.dispose());
  view.show(liveModel);
  let jumped = false;

  // Lots reçus : rangés, puis appliqués à l'image suivante (fusion).
  const queue: OutputBatch[] = [];
  let scheduled = false;
  const flush = (): void => {
    scheduled = false;
    if (disposed) return;
    const fused = queue.length > 1 || queue.some((b) => b.accelerated);
    for (const b of queue.splice(0)) liveModel.apply(b);
    view.setAccelerated(fused);
    if (!jumped) view.refresh();
  };
  const onBatch = (b: OutputBatch): void => {
    queue.push(b);
    if (!scheduled) {
      scheduled = true;
      ctx.frame(flush);
    }
  };

  let disposed = false;
  let sub: OutputSubscription | null = null;
  d.add(() => {
    disposed = true;
    if (sub !== null) run(sub.close());
  });
  run(
    ctx.output.subscribe(runId, 0, onBatch).then(
      (s) => {
        if (disposed) run(s.close());
        else sub = s;
      },
      (e: unknown) => status.fail(e),
    ),
  );

  const backToLive = (): void => {
    jumped = false;
    live.hidden = true;
    view.show(liveModel);
    view.setFollowing(true);
  };
  d.listen(live, "click", backToLive);

  let search: Search | null = null;
  // Seule la réponse de la dernière demande (page d'occurrences ou saut)
  // est affichée : une réponse plus ancienne arrivée après est ignorée,
  // erreur comprise (même règle que `load`).
  const nextSearch = latestOnly();
  const announce = (): void => {
    if (search === null) return;
    const total = search.hits.length;
    if (total === 0) searchStatus.textContent = ctx.t("run.search.none");
    else
      searchStatus.textContent = ctx.t(search.next === null ? "run.search.at" : "run.search.at.more", {
        n: String(search.at + 1),
        total: String(total),
      });
  };
  const renderHits = (): void => {
    const s = search;
    if (s === null) return;
    hitList.replaceChildren(
      ...s.hits.map((h, i) => {
        const b = el("button", {
          className: "search__hit",
          text: h.line,
          attrs: { type: "button", "data-offset": String(h.offset), "data-index": String(i) },
        });
        if (i === s.at) b.setAttribute("aria-current", "true");
        return el("li", {}, [b]);
      }),
    );
  };
  // Un seul écouteur délégué pour toutes les occurrences : rien ne
  // s'accumule quand la liste est redessinée à chaque saut.
  d.listen(hitList, "click", (e: Event) => {
    const target = e.target;
    if (!(target instanceof Element)) return;
    const b = target.closest<HTMLElement>(".search__hit");
    const i = Number(b?.dataset["index"]);
    if (b !== null && Number.isInteger(i)) run(goTo(i));
  });
  const goTo = async (i: number): Promise<void> => {
    const s = search;
    if (s === null) return;
    const hit = s.hits[i];
    if (hit === undefined) return;
    const latest = nextSearch();
    try {
      const page = await ctx.api("run_output_page", { run_id: runId, from_offset: hit.offset, max_bytes: JUMP_BYTES });
      if (!latest() || disposed) return;
      s.at = i;
      const m = new OutputModel();
      m.apply(page);
      jumped = true;
      live.hidden = false;
      view.show(m);
      view.reveal(hit.offset);
      renderHits();
      announce();
    } catch (e: unknown) {
      if (latest() && !disposed) status.fail(e);
    }
  };
  const fetchHits = async (cursor: string | null): Promise<boolean> => {
    const s = search;
    if (s === null) return false;
    const latest = nextSearch();
    try {
      const page = await ctx.api("run_output_search", { run_id: runId, query: s.query, case_sensitive: s.caseSensitive, cursor });
      if (!latest() || disposed) return false;
      s.hits.push(...page.hits);
      s.next = page.next_cursor;
      return true;
    } catch (e: unknown) {
      if (latest() && !disposed) status.fail(e);
      return false;
    }
  };
  const start = async (): Promise<void> => {
    status.clear();
    search = { query: input.value, caseSensitive: caseBox.checked, hits: [], next: null, at: 0 };
    if (!(await fetchHits(null))) return;
    renderHits();
    announce();
    if (search.hits.length > 0) await goTo(0);
  };
  const step = async (delta: 1 | -1): Promise<void> => {
    const s = search;
    // Requête changée, ou précédente recherche en échec ou sans résultat :
    // nouvelle recherche (la sortie a pu avancer depuis).
    if (s === null || s.query !== input.value || s.caseSensitive !== caseBox.checked || s.hits.length === 0) {
      await start();
      return;
    }
    let i = s.at + delta;
    if (i >= s.hits.length) {
      // Page suivante ; en fin de liste sur un run actif, nouvelle
      // recherche après la dernière occurrence (la sortie a pu avancer).
      // Rien de nouveau : retour à la première occurrence.
      const state = ctx.store.get().run.data?.run.state;
      const lastHit = s.hits[s.hits.length - 1];
      const cursor = s.next ?? (state !== undefined && !FINAL_STATES.has(state) && lastHit !== undefined ? String(lastHit.offset + 1) : null);
      if (cursor !== null && !(await fetchHits(cursor))) return;
    }
    if (i >= s.hits.length) i = 0;
    if (i < 0) i = s.hits.length - 1;
    await goTo(i);
  };
  d.listen(form, "submit", (e: Event) => {
    e.preventDefault();
    run(step(1));
  });
  d.listen(input, "keydown", (e) => {
    if (e.key === "Enter" || e.key === "F3") {
      e.preventDefault();
      run(step(e.shiftKey ? -1 : 1));
    }
  });
  d.listen(prev, "click", () => run(step(-1)));
  d.listen(next, "click", () => run(step(1)));
  // `Ctrl+F` : recherche dans la sortie (ENF-ACC-002).
  d.listen(root.ownerDocument.documentElement, "keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && !e.altKey && (e.key === "f" || e.key === "F")) {
      e.preventDefault();
      input.focus();
    }
  });

  const labels = (): void => {
    searchLabel.textContent = ctx.t("run.search");
    searchHelp.textContent = ctx.t("run.search.help");
    caseLabel.textContent = ctx.t("run.search.case");
    prev.textContent = ctx.t("run.search.prev");
    next.textContent = ctx.t("run.search.next");
    live.textContent = ctx.t("run.output.live");
    announce();
  };
  d.add(selectMany(ctx.store, (s) => [s.lang], labels));
}

export function runsScreen(ctx: Ctx): Component<RouteProps> {
  return (parent, props) => {
    const runId = props.segments[1];
    const s = screenParts(parent, ctx, runId === undefined ? "screen.runs.title" : "screen.run.title", "runs");
    if (runId === undefined) runList(ctx, s.d, s.root);
    else {
      s.root.append(el("a", { text: ctx.t("run.back"), attrs: { href: "#/runs" } }));
      runDetail(ctx, s.d, s.root, runId);
    }
    return s.mounted();
  };
}

// ------------------------------------------------------------ Lancement

/** Runtimes admis pour un run (07 §4.2 n° 8) : créés par cette
 * installation (`origin = app`), `ready` ou `busy`. */
function admitted(items: readonly RuntimeView[]): RuntimeView[] {
  return items.filter(
    (r) => r.pilot !== null && r.pilot.origin === "app" && !r.pilot.other_installation && (r.pilot.state === "ready" || r.pilot.state === "busy"),
  );
}

interface Confirm {
  root: HTMLElement;
  open(rows: readonly (readonly [string, string])[], onConfirm: () => void, returnTo: HTMLElement): void;
}

/** Fenêtre de confirmation du lancement (EXF-RUN-001) : modale, `Échap`
 * ou « Annuler » la ferment sans rien envoyer. */
function confirmDialog(ctx: Ctx, d: Disposer, doc: Document): Confirm {
  const title = el("h2", { text: ctx.t("launch.confirm.title"), attrs: { id: "launch-confirm-title" } });
  const facts = el("dl", { className: "facts" });
  const ok = el("button", { text: ctx.t("launch.confirm.ok"), attrs: { type: "button", "data-action": "launch.confirm" } });
  const cancel = el("button", { text: ctx.t("launch.confirm.cancel"), attrs: { type: "button", "data-action": "launch.cancel" } });
  const root = el(
    "div",
    {
      className: "help",
      attrs: { role: "dialog", "aria-modal": "true", "aria-labelledby": "launch-confirm-title", hidden: "", "data-dialog": "launch-confirm" },
    },
    [title, facts, el("div", { className: "row" }, [ok, cancel])],
  );
  doc.body.append(root);
  d.add(() => root.remove());
  let confirm: (() => void) | null = null;
  let back: HTMLElement | null = null;
  const close = (): void => {
    if (root.hidden) return;
    root.hidden = true;
    confirm = null;
    back?.focus();
  };
  d.listen(cancel, "click", close);
  d.listen(ok, "click", () => {
    const c = confirm;
    close();
    c?.();
  });
  d.listen(root, "keydown", (e) => {
    if (e.key === "Escape") {
      e.preventDefault();
      close();
    }
    // Modale : `Tab` reste entre les deux boutons.
    if (e.key === "Tab") {
      e.preventDefault();
      (doc.activeElement === ok ? cancel : ok).focus();
    }
  });
  return {
    root,
    open(rows, onConfirm, returnTo) {
      facts.replaceChildren(...rows.flatMap(([k, v]) => pair(k, v)));
      confirm = onConfirm;
      back = returnTo;
      root.hidden = false;
      cancel.focus();
    },
  };
}

function launchForm(ctx: Ctx, d: Disposer, root: HTMLElement, projectId: string, promptId: string): void {
  const status = actionStatus(ctx, d);
  const formHost = el("div");
  root.append(el("a", { text: ctx.t("launch.back"), attrs: { href: `#/prompt/${encodeURIComponent(projectId)}/${encodeURIComponent(promptId)}` } }), formHost, status.el);
  const dialog = confirmDialog(ctx, d, root.ownerDocument);
  let formD: Disposer | null = null;
  d.add(() => formD?.dispose());

  const render = (): void => {
    const st = ctx.store.get();
    const project = st.project.data;
    const prompt = st.prompt.data;
    const runtimes = st.runtimes.data;
    formD?.dispose();
    formD = new Disposer();
    const fd = formD;
    formHost.replaceChildren();
    if (project === null || prompt === null || runtimes === null || project.project.id !== projectId || prompt.prompt.id !== promptId) {
      const error = st.project.error ?? st.prompt.error ?? st.runtimes.error;
      formHost.append(el("p", { text: error === null ? ctx.t("state.loading") : ctx.t(`error.${error.code}`, error.params) }));
      return;
    }
    let params;
    try {
      params = parseSchema(prompt.version.params_schema);
    } catch (e: unknown) {
      console.error(e);
      formHost.append(el("p", { text: ctx.t("launch.schema.invalid") }));
      return;
    }
    const lang = st.lang;
    const fields = el("div", { className: "launch-form__params" });
    const choices = admitted(runtimes.items);
    const runtime = el(
      "select",
      { attrs: { id: "launch-runtime" } },
      choices.map((r) => el("option", { text: ctx.t("launch.runtime.option", { accelerator: r.accelerator, id: r.id, rate: rateText(ctx, r.rate) }), attrs: { value: r.id } })),
    );
    const problemsId = "launch-problems";
    const problems = el("ul", { className: "launch-reasons", attrs: { id: problemsId } });
    const open = el("button", {
      text: ctx.t("launch.open"),
      attrs: { type: "button", "data-action": "launch.open", "aria-describedby": problemsId },
    });
    let pf: ParamForm | null = null;
    const check = (): void => {
      const list = [...(pf?.problems() ?? [])];
      if (choices.length === 0) list.push({ key: "launch.problem.no_runtime", params: {} });
      problems.replaceChildren(...list.map((p) => el("li", { text: ctx.t(p.key, p.params) })));
      open.disabled = list.length > 0;
    };
    formHost.append(
      el("h2", { text: ctx.t("launch.title", { title: prompt.prompt.title, version: String(prompt.version.version) }) }),
      fields,
      el("div", { className: "field" }, [el("label", { text: ctx.t("launch.runtime"), attrs: { for: "launch-runtime" } }), runtime]),
      open,
      problems,
    );
    pf = mountParamForm(fields, ctx, fd, params, project.files, check);
    fd.listen(runtime, "change", check);
    check();
    const chosen = pf;
    fd.listen(open, "click", () => {
      const rt = choices.find((r) => r.id === runtime.value);
      if (rt === undefined || open.disabled) return;
      const names = project.files.filter((f) => chosen.fileIds().includes(f.id)).map((f) => f.name);
      const summary = chosen.summary();
      dialog.open(
        [
          [ctx.t("launch.confirm.prompt"), prompt.prompt.title],
          [ctx.t("launch.confirm.version"), String(prompt.version.version)],
          [ctx.t("launch.confirm.params"), summary.length === 0 ? ctx.t("launch.confirm.none") : summary.join(" ; ")],
          [ctx.t("launch.confirm.files"), names.length === 0 ? ctx.t("launch.confirm.none") : names.join(", ")],
          [ctx.t("launch.confirm.runtime"), ctx.t("launch.runtime.value", { accelerator: rt.accelerator, id: rt.id })],
          [
            ctx.t("launch.confirm.cost"),
            rt.rate === null ? ctx.t("cost.rate.unknown") : ctx.t("launch.cost", { value: formatNumber(rt.rate.cu_per_hour, lang) }),
          ],
        ],
        () => {
          status.clear();
          run(
            ctx
              .api("run_start", {
                project_id: projectId,
                prompt_id: promptId,
                version: prompt.version.version,
                params: chosen.values(),
                file_ids: chosen.fileIds(),
                runtime_id: rt.id,
              })
              .then(
                (r) => {
                  window.location.hash = runHref(r.id);
                },
                (e: unknown) => failUnlessDeclined(status, e),
              ),
          );
        },
        open,
      );
    });
  };
  d.add(selectMany(ctx.store, (s) => [s.lang, s.project, s.prompt, s.runtimes], render));
  ctx.store.set((s) => ({ ...s, project: { ...s.project, data: null }, prompt: { ...s.prompt, data: null } }));
  run(loadProject(ctx, projectId));
  run(loadPrompt(ctx, promptId));
  run(loadRuntimes(ctx));
}

export function launchScreen(ctx: Ctx): Component<RouteProps> {
  return (parent, props) => {
    const s = screenParts(parent, ctx, "screen.launch.title", "launch");
    launchForm(ctx, s.d, s.root, props.segments[1] ?? "", props.segments[2] ?? "");
    return s.mounted();
  };
}
