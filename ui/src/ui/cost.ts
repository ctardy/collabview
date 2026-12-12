// Textes de coût et d'âge des données, partagés par les écrans.
// EXF-CST-001 : toute valeur de consommation porte « estimé » et la source
// du taux (« défaut non vérifié » ou « saisi (date inconnue) » : aucune
// date de saisie n'est enregistrée, jamais une date supposée).
// ENF-RES-001 : une donnée affiche son âge ; hors ligne, avec la raison.
import { Disposer } from "../component";
import { formatDateTime, formatDuration, formatNumber } from "../i18n/format";
import type { AppError } from "../ipc/generated/AppError";
import type { EstimateView } from "../ipc/generated/EstimateView";
import type { RateSourceView } from "../ipc/generated/RateSourceView";
import type { RateView } from "../ipc/generated/RateView";
import type { Ctx } from "../state";
import { el } from "./dom";
import { errorView } from "./errorView";

export function sourceText(ctx: Ctx, source: RateSourceView): string {
  return ctx.t(`cost.source.${source}`);
}

/** Taux : « 1,24 CU/h (estimé ; défaut non vérifié) » ou « coût inconnu ». */
export function rateText(ctx: Ctx, rate: RateView | null): string {
  if (rate === null) return ctx.t("cost.rate.unknown");
  return ctx.t("cost.rate", {
    value: formatNumber(rate.cu_per_hour, ctx.store.get().lang),
    source: sourceText(ctx, rate.source),
  });
}

/** Sources des taux d'une somme, ou « aucun runtime observé ». */
export function sourcesText(ctx: Ctx, sources: readonly RateSourceView[]): string {
  if (sources.length === 0) return ctx.t("cost.source.none");
  return sources.map((s) => sourceText(ctx, s)).join(ctx.t("list.separator"));
}

/** CU estimés : « ≥ 0,08 CU » si minimum ; somme partielle signalée. */
export function cuText(ctx: Ctx, cu: number, minimum: boolean): string {
  const value = formatNumber(cu, ctx.store.get().lang);
  return ctx.t(minimum ? "cost.cu.minimum" : "cost.cu", { value });
}

/** Somme estimée et ses sources : « ≥ 0,08 CU estimés (défaut non vérifié) ». */
export function estimateText(ctx: Ctx, e: EstimateView, sources: readonly RateSourceView[]): string {
  const base = ctx.t("cost.estimate", {
    value: cuText(ctx, e.known_cu, e.minimum),
    sources: sourcesText(ctx, sources),
  });
  if (e.unknown_rate_runtimes === 0) return base;
  return `${base} ${ctx.t("cost.partial", { count: String(e.unknown_rate_runtimes) })}`;
}

/**
 * Âge d'une lecture (ENF-RES-001) : « Lu le … (il y a …) » ; hors ligne,
 * la raison (erreur avec code et corrélation) avant la date.
 */
export function ageBlock(ctx: Ctx, fetchedAt: number, stale: AppError | null, d: Disposer): HTMLElement {
  const lang = ctx.store.get().lang;
  const age = formatDuration(Math.max(0, (ctx.now() - fetchedAt) / 1000), lang);
  const when = formatDateTime(new Date(fetchedAt), lang);
  const box = el("div", { className: stale === null ? "age" : "age age--stale" });
  if (stale !== null) {
    box.append(el("p", { className: "age__offline", text: ctx.t("data.stale") }));
    const view = errorView(box, { error: stale, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
    d.add(() => view.dispose());
  }
  box.append(el("p", { className: "age__when", text: ctx.t("data.fetchedAt", { when, age }) }));
  return box;
}
