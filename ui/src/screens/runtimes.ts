// Runtimes (08 §2, lecture seule au jalon 2) : runtimes du compte, type,
// durée d'observation et coût estimé. Jalon 2 : aucun runtime n'est créé
// par l'application, chaque coût est un minimum (« ≥ », 06 §3) compté
// depuis la première observation par ce processus, avec la source du taux
// (EXF-CST-001). Hors ligne : la dernière lecture et son âge (ENF-RES-001).
// Retour à `connected` après un autre état (reconnexion après
// `reauth_required`, coffre revenu) : la liste est relue (`auth://state`).
// Bandeau et indicateur de connexion suivent déjà l'événement (main.ts).
// Jalon 3 (06) : état vu par le pilotage (`pilot`), « vérification en
// cours » tant que la première réconciliation n'est pas faite (EXF-RTM-021),
// compte à rebours annulable (EXF-CST-010), plafond de session et sa
// hausse (EXF-CST-012), arrêt (confirmation native pour un `discovered`,
// EXF-RTM-008), coût pendant la fermeture (EXF-RTM-031). La liste est
// relue à chaque `runtime://state`. Résultats des actions annoncés
// (`aria-live`, ENF-ACC-003).
import type { Component } from "../component";
import type { Disposer } from "../component";
import { RUNTIME_EVENT } from "../emergency";
import type { AuthStatus } from "../ipc/generated/AuthStatus";
import type { PilotRuntimeView } from "../ipc/generated/PilotRuntimeView";
import type { RuntimeView } from "../ipc/generated/RuntimeView";
import { AUTH_EVENT } from "../startup";
import { loadRuntimes } from "../data";
import { formatDateTime, formatDuration, formatNumber } from "../i18n/format";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { ageBlock, cuText, rateText } from "../ui/cost";
import { el } from "../ui/dom";
import { errorView } from "../ui/errorView";
import { actionStatus, bindZone, button, pair, run, screenParts } from "./common";

export function runtimesScreen(ctx: Ctx): Component<RouteProps> {
  return (parent) => {
    const s = screenParts(parent, ctx, "screen.runtimes.title", "runtimes");
    const { d, root } = s;
    const host = el("div");
    root.append(host);
    // Rafraîchissements regroupés : au plus une lecture en vol, et une
    // seule lecture de suivi pour toutes les demandes arrivées entre-temps
    // (une rafale de `runtime://state` ne fait pas une lecture par
    // événement).
    let inFlight = false;
    let pending = false;
    let disposed = false;
    d.add(() => {
      disposed = true;
    });
    const refresh = (): void => {
      if (disposed) return;
      if (inFlight) {
        pending = true;
        return;
      }
      inFlight = true;
      run(
        loadRuntimes(ctx).finally(() => {
          inFlight = false;
          if (pending) {
            pending = false;
            refresh();
          }
        }),
      );
    };
    // Compte à rebours : avancé chaque seconde en local, depuis l'échéance
    // reçue (`fetched_at` + secondes restantes), sans aucun appel.
    const countdownText = (timer: HTMLElement): void => {
      const deadline = Number(timer.dataset["deadline"]);
      const reason = timer.dataset["reason"] ?? "idle";
      const seconds = Math.max(0, Math.ceil((deadline - ctx.now()) / 1000));
      timer.textContent = ctx.t(`runtimes.countdown.${reason}`, { seconds: String(seconds) });
    };
    const ticker = setInterval(() => {
      for (const timer of host.querySelectorAll<HTMLElement>("[data-deadline]")) countdownText(timer);
    }, 1000);
    d.add(() => clearInterval(ticker));
    const status = actionStatus(ctx, d);
    root.append(status.el);
    d.add(ctx.events.on<RuntimeView>(RUNTIME_EVENT, () => refresh()));
    const act = (p: Promise<unknown>, okKey: string, id: string): void => {
      run(
        p.then(
          () => {
            status.ok(okKey, { id });
            return loadRuntimes(ctx);
          },
          (e: unknown) => status.fail(e),
        ),
      );
    };
    const pilotBlock = (rt: RuntimeView, p: PilotRuntimeView, zd: Disposer, fetchedAt: number): Node[] => {
      const lang = ctx.store.get().lang;
      const out: Node[] = [
        ...pair(ctx.t("runtimes.state"), ctx.t(`runtime.state.${p.state}`)),
        ...pair(ctx.t("runtimes.origin"), ctx.t(p.other_installation ? "runtime.origin.other_installation" : `runtime.origin.${p.origin}`)),
      ];
      if (p.session_cap_cu !== null) {
        out.push(
          ...pair(
            ctx.t("runtimes.sessionCap"),
            ctx.t("runtimes.sessionCap.value", {
              used: p.session_cu === null ? ctx.t("cost.rate.unknown") : formatNumber(p.session_cu, lang),
              cap: formatNumber(p.session_cap_cu, lang),
            }),
          ),
        );
      }
      if (p.closure !== null) {
        out.push(
          ...pair(
            ctx.t("runtimes.closure"),
            ctx.t("runtimes.closure.value", {
              duration: formatDuration(p.closure.duration_s, lang),
              cost: p.closure.cu === null ? ctx.t("cost.rate.unknown") : cuText(ctx, p.closure.cu, false),
            }),
          ),
        );
      }
      if (p.stop_reason !== null) out.push(...pair(ctx.t("runtimes.stopReason"), ctx.t(`runtime.stopReason.${p.stop_reason}`)));
      if (p.stop_failed !== null) out.push(...pair(ctx.t("runtimes.stopFailed"), p.stop_failed));
      if (p.creation_error !== null) out.push(...pair(ctx.t("runtimes.creationError"), p.creation_error));
      const actions: Node[] = [];
      if (p.countdown !== null) {
        const timer = el("p", {
          className: "countdown",
          attrs: {
            role: "timer",
            "data-deadline": String(fetchedAt + p.countdown.remaining_s * 1000),
            "data-reason": p.countdown.reason,
          },
        });
        countdownText(timer);
        actions.push(
          timer,
          button(ctx, zd, "runtimes.cancelCountdown", () =>
            act(ctx.api("guard_cancel_countdown", { runtime_id: rt.id }), "runtimes.countdownCancelled", rt.id),
          ),
        );
      }
      if (p.cap_alert && p.session_cap_cu !== null) {
        const inputId = `cap-${rt.id}`;
        const input = el("input", { attrs: { type: "number", id: inputId, min: "0", step: "0.5", value: String(p.session_cap_cu * 2) } });
        actions.push(
          el("label", { attrs: { for: inputId }, text: ctx.t("runtimes.raiseCap.label") }),
          input,
          button(ctx, zd, "runtimes.raiseCap", () =>
            act(ctx.api("guard_raise_cap", { runtime_id: rt.id, new_cap_cu: Number(input.value) }), "runtimes.capRaised", rt.id),
          ),
        );
      }
      if (["requested", "starting", "ready", "busy", "unreachable"].includes(p.state)) {
        actions.push(button(ctx, zd, "runtimes.stop", () => act(ctx.api("runtime_stop", { runtime_id: rt.id }), "runtimes.stopping", rt.id)));
      }
      return [el("dl", {}, out), el("div", { className: "runtime__actions" }, actions)];
    };
    let lastState = ctx.store.get().auth.data?.state ?? null;
    d.add(
      ctx.events.on<AuthStatus>(AUTH_EVENT, (status) => {
        const was = lastState;
        lastState = status.state;
        if (status.state === "connected" && was !== null && was !== "connected") refresh();
      }),
    );
    bindZone(ctx, host, d, "runtimes", {
      labelKey: "runtimes.zone",
      emptyKey: "runtimes.empty",
      isEmpty: (r) => r.items.length === 0 && r.stale === null,
      emptyAction: (zd) => button(ctx, zd, "action.refresh", refresh),
      onRetry: refresh,
      render: (r, zd) => {
        const lang = ctx.store.get().lang;
        const head: Node[] = [];
        if (r.pilot !== null && r.pilot.verifying) {
          head.push(el("p", { className: "verifying", attrs: { role: "status" }, text: ctx.t("runtimes.verifying") }));
        }
        if (r.pilot_error !== null) {
          const box = el("div", { className: "pilot-error" });
          const v = errorView(box, { error: r.pilot_error, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
          zd.add(() => v.dispose());
          head.push(box);
        }
        const horizon = r.stale === null ? ctx.now() : r.fetched_at;
        const items = r.items.map((rt) =>
          el("li", { className: "runtime", attrs: { "data-runtime": rt.id } }, [
            el("h2", { text: rt.id }),
            el("dl", {}, [
              ...pair(
                ctx.t("runtimes.type"),
                ctx.t("gpu.spec", { accelerator: rt.accelerator, variant: rt.variant, shape: rt.shape }),
              ),
              ...pair(
                ctx.t("runtimes.observed"),
                ctx.t("runtimes.observedSince", {
                  when: formatDateTime(new Date(rt.first_seen_at), lang),
                  duration: formatDuration(Math.max(0, (horizon - rt.first_seen_at) / 1000), lang),
                }),
              ),
              ...pair(ctx.t("runtimes.rate"), rateText(ctx, rt.rate)),
              ...pair(
                ctx.t("runtimes.cost"),
                rt.estimated_cu === null || rt.rate === null
                  ? ctx.t("cost.rate.unknown")
                  : ctx.t("cost.estimate", {
                      value: cuText(ctx, rt.estimated_cu, rt.minimum),
                      sources: ctx.t(`cost.source.${rt.rate.source}`),
                    }),
              ),
            ]),
            // Avant la première réconciliation, l'état relu en base n'est
            // pas affiché comme actuel (EXF-RTM-021).
            ...(rt.pilot === null || (r.pilot !== null && r.pilot.verifying) ? [] : pilotBlock(rt, rt.pilot, zd, r.fetched_at)),
          ]),
        );
        const list =
          items.length === 0
            ? el("p", { className: "empty-state", text: ctx.t("runtimes.empty") })
            : el("ul", { className: "runtime-list" }, items);
        return [...head, list, ageBlock(ctx, r.fetched_at, r.stale, zd), button(ctx, zd, "action.refresh", refresh)];
      },
    });
    run(loadRuntimes(ctx));
    return s.mounted();
  };
}
