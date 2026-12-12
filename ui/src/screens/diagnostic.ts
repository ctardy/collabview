// Diagnostic (08 §2, EXF-DIAG-001) : résultat de `doctor` ligne par ligne
// (état avec icône et texte, détail sans secret, chemins sous `~`), copie
// du rapport. Détail masqué (hôtes `*.colab.dev`, `gaiaID`, EXF-UI-007)
// à l'écran comme dans la copie. Une ligne pas encore exigible est « sans objet », jamais OK.
import type { Component } from "../component";
import { loadDoctor } from "../data";
import type { CheckStatusView } from "../ipc/generated/CheckStatusView";
import type { DoctorReport } from "../ipc/generated/DoctorReport";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { el } from "../ui/dom";
import { maskDetail } from "../ui/mask";
import type { Tone } from "../ui/icons";
import { statusBadge } from "../ui/statusBadge";
import { actionStatus, bindZone, button, run, screenParts } from "./common";

const TONE: Readonly<Record<CheckStatusView, Tone>> = {
  ok: "ok",
  info: "info",
  warn: "warn",
  error: "error",
  not_applicable: "info",
};

/** Libellé d'une ligne : traduit si l'identifiant est connu, brut sinon. */
function lineLabel(ctx: Ctx, id: string): string {
  const key = `doctor.line.${id}`;
  return ctx.has(key) ? ctx.t(key) : id;
}

/** Rapport en texte : une ligne `id<TAB>état<TAB>détail` par vérification,
 * détail masqué comme à l'écran (`masked` : remplaçant traduit). */
export function reportText(r: DoctorReport, masked: string): string {
  return r.checks.map((c) => `${c.id}\t${c.status}\t${maskDetail(c.detail, masked)}`).join("\n");
}

export function diagnosticScreen(ctx: Ctx): Component<RouteProps> {
  return (parent) => {
    const s = screenParts(parent, ctx, "screen.diagnostic.title", "diagnostic");
    const { d, root } = s;
    const host = el("div");
    const status = actionStatus(ctx, d);
    root.append(host, status.el);
    const rerun = (): void => run(loadDoctor(ctx));
    bindZone(ctx, host, d, "doctor", {
      labelKey: "diagnostic.zone",
      emptyKey: "diagnostic.empty",
      isEmpty: (r) => r.checks.length === 0,
      onRetry: rerun,
      emptyAction: (zd) => button(ctx, zd, "diagnostic.run", rerun),
      render: (r, zd) => {
        const rows = r.checks.map((c) => {
          const state = el("td");
          const badge = statusBadge(state, { tone: TONE[c.status], label: ctx.t(`doctor.status.${c.status}`) });
          zd.add(() => badge.dispose());
          return el("tr", { attrs: { "data-check": c.id, "data-status": c.status } }, [
            el("th", { text: lineLabel(ctx, c.id), attrs: { scope: "row" } }),
            state,
            el("td", { className: "detail", text: maskDetail(c.detail, ctx.t("error.masked")) }),
          ]);
        });
        const copy = (): void =>
          run(ctx.clipboard.writeText(reportText(r, ctx.t("error.masked"))).then(() => status.ok("diagnostic.copied"), () => status.ok("error.action.copyFailed")));
        return [
          el("p", { className: "summary", text: ctx.t(`diagnostic.exit.${r.exit_code}`) }),
          el("table", { className: "checks" }, [
            el("thead", {}, [
              el("tr", {}, [
                el("th", { text: ctx.t("diagnostic.col.check"), attrs: { scope: "col" } }),
                el("th", { text: ctx.t("diagnostic.col.status"), attrs: { scope: "col" } }),
                el("th", { text: ctx.t("diagnostic.col.detail"), attrs: { scope: "col" } }),
              ]),
            ]),
            el("tbody", {}, rows),
          ]),
          el("div", { className: "actions" }, [
            button(ctx, zd, "diagnostic.run", rerun),
            button(ctx, zd, "diagnostic.copy", copy),
          ]),
        ];
      },
    });
    rerun();
    return s.mounted();
  };
}
