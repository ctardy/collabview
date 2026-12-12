// Indicateurs permanents de la barre supérieure (EXF-UI-001) : état de
// connexion, nombre de runtimes actifs, coût estimé du jour / plafond
// (« estimé » et source du taux, EXF-CST-001) et, depuis le jalon 3, le
// bouton d'arrêt d'urgence avec son raccourci (EXF-CST-014, EXF-UI-010).
// Les alertes des garde-fous (`guard://alert`) sont annoncées ici, sur
// chaque écran (région `aria-live`, ENF-ACC-003).
import { Disposer, type Mounted } from "./component";
import { GUARD_EVENT, mountEmergency } from "./emergency";
import { formatNumber } from "./i18n/format";
import type { AuthStateView } from "./ipc/generated/AuthStateView";
import type { GuardAlert } from "./ipc/generated/GuardAlert";
import type { AppState, Ctx, Loadable } from "./state";
import { selectMany } from "./store";
import { estimateText } from "./ui/cost";
import { el } from "./ui/dom";
import type { Tone } from "./ui/icons";
import { statusBadge } from "./ui/statusBadge";

const STATE_TONE: Readonly<Record<AuthStateView, Tone>> = {
  connected: "ok",
  disconnected: "warn",
  not_configured: "warn",
  reauth_required: "error",
  vault_unavailable: "error",
};

function indicator(name: string): { root: HTMLElement; label: HTMLElement; value: HTMLElement } {
  const label = el("span", { className: "indicator__label" });
  const value = el("span", { className: "indicator__value" });
  const root = el("div", { className: "indicator", attrs: { "data-indicator": name } }, [label, value]);
  return { root, label, value };
}

/** Texte d'une valeur chargée : chargement, inconnue (erreur), ou `text`. */
function valueText<T>(ctx: Ctx, l: Loadable<T>, text: (d: T) => string): string {
  if (l.data !== null) return text(l.data);
  if (l.loading || l.error === null) return ctx.t("state.loading");
  return ctx.t("value.unknown");
}

export function mountTopbar(parent: HTMLElement, ctx: Ctx): Mounted<null> {
  const d = new Disposer();
  const auth = indicator("auth");
  const runtimes = indicator("runtimes");
  const cost = indicator("cost");
  const root = el("div", { className: "topbar__status", attrs: { role: "status" } }, [
    auth.root,
    runtimes.root,
    cost.root,
  ]);
  parent.append(root);
  const emergency = mountEmergency(parent, ctx);
  d.add(() => emergency.dispose());
  const alerts = el("p", { className: "topbar__alert", attrs: { role: "alert", "aria-live": "assertive" } });
  parent.append(alerts);
  d.add(() => alerts.remove());
  d.add(
    ctx.events.on<GuardAlert>(GUARD_EVENT, (a) => {
      const key = ctx.has(`guard.alert.${a.kind}`) ? `guard.alert.${a.kind}` : "guard.alert.other";
      alerts.textContent = ctx.t(key, {
        kind: a.kind,
        runtime_id: a.runtime_id ?? ctx.t("value.unknown"),
        countdown_s: a.countdown_s === null ? ctx.t("value.unknown") : String(a.countdown_s),
      });
    }),
  );
  const badge = statusBadge(auth.value, { tone: "info", label: "" });
  d.add(() => badge.dispose());

  const render = (s: AppState): void => {
    auth.label.textContent = ctx.t("topbar.auth");
    const status = s.auth.data;
    badge.update(
      status === null
        ? { tone: "info", label: valueText(ctx, s.auth, () => "") }
        : { tone: STATE_TONE[status.state], label: ctx.t(`auth.state.${status.state}`) },
    );
    runtimes.label.textContent = ctx.t("topbar.runtimes");
    runtimes.value.textContent = valueText(ctx, s.runtimes, (r) =>
      r.stale === null
        ? String(r.items.length)
        : ctx.t("topbar.runtimes.stale", { count: String(r.items.length) }),
    );
    cost.label.textContent = ctx.t("topbar.cost");
    cost.value.textContent = valueText(ctx, s.usage, (u) =>
      ctx.t("topbar.cost.cap", {
        estimate: estimateText(ctx, u.consumed, u.rate_sources),
        cap: formatNumber(u.daily_cap_cu, s.lang),
      }),
    );
  };
  d.add(selectMany(ctx.store, (s) => [s.lang, s.auth, s.runtimes, s.usage], () => render(ctx.store.get())));
  return {
    update: () => {},
    dispose: () => {
      d.dispose();
      root.remove();
    },
  };
}
