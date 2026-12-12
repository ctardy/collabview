// Éditeur de prompt (08 §2, jalon 4, 07 §2) : corps et schéma des
// paramètres (EXF-PRM-002, validés par Rust), enregistrement en version
// `n+1` (EXF-PRM-001), versions, comparaison de deux versions (texte
// préfixé `+`/`-`, jamais la couleur seule, ENF-ACC-004), duplication,
// archivage, « Lancer » désactivé avec ses raisons (EXF-PRM-004).
// Les champs de saisie neutralisent le raccourci d'arrêt d'urgence
// (EXF-UI-010).
import type { Component, Disposer } from "../component";
import { latestOnly, loadPrompt } from "../data";
import { formatDateTime } from "../i18n/format";
import type { PromptDetailView } from "../ipc/generated/PromptDetailView";
import type { PromptDiffView } from "../ipc/generated/PromptDiffView";
import type { PromptKindView } from "../ipc/generated/PromptKindView";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { el } from "../ui/dom";
import { actionStatus, bindZone, button, run, screenParts, type ActionStatus } from "./common";
import { launchControl, projectHref, promptHref } from "./projects";

const KINDS: readonly PromptKindView[] = ["code", "text", "setup"];

/** Exemple de la règle de placement d'un paramètre (07 §2, 2026-12-12). */
const PARAM_EXAMPLE = "p = {{f}}";

function field(ctx: Ctx, id: string, key: string, input: HTMLElement): HTMLElement {
  return el("div", { className: "field" }, [el("label", { text: ctx.t(key), attrs: { for: id } }), input]);
}

/** Lignes du diff : préfixe `+`, `-` ou espace, et libellé pour les
 * lecteurs d'écran. */
export function diffList(ctx: Ctx, diff: PromptDiffView): HTMLElement {
  const prefix = { same: " ", added: "+", removed: "-" } as const;
  return el(
    "ol",
    { className: "diff", attrs: { "aria-label": ctx.t("prompt.diff.label", { from: String(diff.from), to: String(diff.to) }) } },
    diff.lines.map((l) =>
      el("li", { className: `diff__${l.op}`, attrs: { "data-op": l.op } }, [
        el("span", { className: "diff__sign", text: prefix[l.op], attrs: { "aria-hidden": "true" } }),
        el("span", { className: "visually-hidden", text: ctx.t(`prompt.diff.${l.op}`) }),
        el("code", { text: l.text }),
      ]),
    ),
  );
}

function editor(ctx: Ctx, d: Disposer, projectId: string, v: PromptDetailView | null, status: ActionStatus): Node[] {
  const title = el("input", { attrs: { id: "prompt-title", type: "text", maxlength: "120" } });
  const kind = el("select", { attrs: { id: "prompt-kind" } });
  for (const k of KINDS) kind.append(el("option", { text: ctx.t(`prompt.kind.${k}`), attrs: { value: k } }));
  const body = el("textarea", { attrs: { id: "prompt-body", rows: "16", spellcheck: "false" } });
  const schema = el("textarea", { attrs: { id: "prompt-schema", rows: "8", spellcheck: "false" } });
  body.value = v?.version.body ?? "";
  schema.value = v?.version.params_schema ?? "{}";
  const save = (): void => {
    status.clear();
    const input =
      v === null
        ? {
            prompt_id: null,
            project_id: projectId,
            title: title.value,
            kind: kind.value as PromptKindView,
            body: body.value,
            params_schema: schema.value,
          }
        : { prompt_id: v.prompt.id, project_id: null, title: null, kind: null, body: body.value, params_schema: schema.value };
    run(
      ctx.api("prompt_save", input).then(
        (saved) => {
          ctx.store.set((s) => ({ ...s, prompt: { loading: false, data: saved, error: null } }));
          status.ok("prompt.saved", { n: String(saved.prompt.current_version) });
          if (v === null) window.location.hash = promptHref(projectId, saved.prompt.id);
        },
        (e: unknown) => {
          status.fail(e);
          body.focus();
        },
      ),
    );
  };
  const form = el("form", { className: "prompt-editor" }, [
    ...(v === null ? [field(ctx, "prompt-title", "prompt.title", title), field(ctx, "prompt-kind", "prompt.kind", kind)] : []),
    field(ctx, "prompt-body", "prompt.body", body),
    el("p", { className: "hint", text: ctx.t("prompt.body.hint", { example: PARAM_EXAMPLE }) }),
    field(ctx, "prompt-schema", "prompt.schema", schema),
    el("p", { className: "hint", text: ctx.t("prompt.schema.hint") }),
    el("button", { text: ctx.t("prompt.save"), attrs: { type: "submit", "data-action": "prompt.save" } }),
  ]);
  d.listen(form, "submit", (ev: Event) => {
    ev.preventDefault();
    save();
  });
  if (v === null) return [form];

  const p = v.prompt;
  const lang = ctx.store.get().lang;
  const versionSelect = (id: string, selected: number): HTMLSelectElement => {
    const s = el("select", { attrs: { id } });
    for (const ver of v.versions) {
      const o = el("option", {
        text: ctx.t("prompt.version.at", { n: String(ver.version), when: formatDateTime(new Date(ver.created_at), lang) }),
        attrs: { value: String(ver.version) },
      });
      o.selected = ver.version === selected;
      s.append(o);
    }
    return s;
  };
  const shown = versionSelect("prompt-version", v.version.version);
  d.listen(shown, "change", () => run(loadPrompt(ctx, p.id, Number(shown.value))));
  const from = versionSelect("prompt-diff-from", Math.max(1, p.current_version - 1));
  const to = versionSelect("prompt-diff-to", p.current_version);
  const diffHost = el("div", { attrs: { "aria-live": "polite" } });
  // Seule la réponse de la dernière comparaison demandée est affichée.
  const nextDiff = latestOnly();
  const compare = (): void => {
    status.clear();
    const latest = nextDiff();
    run(
      ctx.api("prompt_diff", { prompt_id: p.id, from: Number(from.value), to: Number(to.value) }).then(
        (diff) => {
          if (latest()) diffHost.replaceChildren(diffList(ctx, diff));
        },
        (e: unknown) => {
          if (latest()) status.fail(e);
        },
      ),
    );
  };
  const dupTitle = el("input", { attrs: { id: "prompt-dup-title", type: "text", maxlength: "120" } });
  const duplicate = (): void => {
    status.clear();
    run(
      ctx.api("prompt_duplicate", { prompt_id: p.id, title: dupTitle.value }).then(
        (copy) => {
          window.location.hash = promptHref(projectId, copy.prompt.id);
        },
        (e: unknown) => status.fail(e),
      ),
    );
  };
  const archive = (): void => {
    status.clear();
    run(
      ctx.api("prompt_archive", { prompt_id: p.id }).then(
        () => {
          status.ok("prompt.archived");
          return loadPrompt(ctx, p.id);
        },
        (e: unknown) => status.fail(e),
      ),
    );
  };
  return [
    el("h2", { text: p.title }),
    el("p", { text: ctx.t("prompt.kind.label", { kind: ctx.t(`prompt.kind.${p.kind}`) }) }),
    launchControl(ctx, p.id, p.launch_blockers),
    field(ctx, "prompt-version", "prompt.version.shown", shown),
    form,
    el("h3", { text: ctx.t("prompt.diff") }),
    el("div", { className: "row" }, [
      field(ctx, "prompt-diff-from", "prompt.diff.from", from),
      field(ctx, "prompt-diff-to", "prompt.diff.to", to),
      button(ctx, d, "prompt.diff.compare", compare),
    ]),
    diffHost,
    el("h3", { text: ctx.t("prompt.duplicate") }),
    field(ctx, "prompt-dup-title", "prompt.duplicate.title", dupTitle),
    button(ctx, d, "prompt.duplicate", duplicate),
    el("div", { className: "danger" }, [button(ctx, d, "prompt.archive", archive)]),
  ];
}

export function promptScreen(ctx: Ctx): Component<RouteProps> {
  return (parent, props) => {
    const s = screenParts(parent, ctx, "screen.prompt.title", "prompt");
    const projectId = props.segments[1] ?? "";
    const promptId = props.segments[2] ?? "new";
    const status = actionStatus(ctx, s.d);
    const host = el("div");
    s.root.append(el("a", { text: ctx.t("prompt.back"), attrs: { href: projectHref(projectId) } }), status.el, host);
    if (promptId === "new") {
      host.append(...editor(ctx, s.d, projectId, null, status));
    } else {
      ctx.store.set((st) => ({ ...st, prompt: { ...st.prompt, data: null } }));
      bindZone(ctx, host, s.d, "prompt", {
        labelKey: "prompt.detail",
        emptyKey: "prompt.detail.empty",
        isEmpty: () => false,
        onRetry: () => run(loadPrompt(ctx, promptId)),
        render: (v, zd) => (v.prompt.id === promptId ? editor(ctx, zd, projectId, v, status) : []),
      });
      run(loadPrompt(ctx, promptId));
    }
    return s.mounted();
  };
}
