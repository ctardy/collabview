// Arrêt d'urgence (EXF-CST-014) et son raccourci (EXF-UI-010), dans la
// barre supérieure, donc sur chaque écran (EXF-UI-001). Le bouton est
// toujours visible et toujours actif : il arrête tous les runtimes
// d'origine `app` sans confirmation (`runtime_stop_all`), affiche le
// résultat par runtime (région `aria-live`), propose une nouvelle tentative
// en cas d'échec, puis l'arrêt des `discovered` (chacun confirmé par une
// boîte native ouverte par Rust, ENF-SEC-008). L'échec d'écriture en base
// (`store_error`, 06 §2) est affiché avec son code et sa corrélation.
import { Disposer, type Mounted } from "./component";
import { loadRuntimes } from "./data";
import { IpcError } from "./ipc/ipc";
import type { StopAllView } from "./ipc/generated/StopAllView";
import { button, run } from "./screens/common";
import type { Ctx } from "./state";
import { select } from "./store";
import { el } from "./ui/dom";
import { errorView } from "./ui/errorView";

/** `runtime://state` (08 §4). */
export const RUNTIME_EVENT = "runtime://state";
/** `guard://alert` (08 §4). */
export const GUARD_EVENT = "guard://alert";

/** `Ctrl+Alt+Maj+S` (macOS : `Cmd+Option+Maj+S`), EXF-UI-010. */
export function isEmergencyShortcut(e: KeyboardEvent): boolean {
  return e.code === "KeyS" && e.shiftKey && e.altKey && (e.ctrlKey || e.metaKey);
}

/** Focus dans un champ de saisie : le raccourci y est inactif (EXF-UI-010). */
export function inEditable(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  return target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement;
}

export function mountEmergency(parent: HTMLElement, ctx: Ctx): Mounted<null> {
  const d = new Disposer();
  const trigger = el("button", {
    className: "emergency",
    attrs: { type: "button", "data-action": "emergency-stop", "aria-keyshortcuts": "Control+Alt+Shift+S" },
  });
  const report = el("div", { className: "emergency__report", attrs: { role: "status", "aria-live": "polite" } });
  const root = el("div", { className: "emergency-zone" }, [trigger, report]);
  parent.append(root);
  let reportDisposer = new Disposer();
  d.add(() => reportDisposer.dispose());

  const label = (): void => {
    trigger.textContent = ctx.t("emergency.button");
    trigger.title = ctx.t("emergency.shortcut");
  };

  const show = (view: StopAllView, includeDiscovered: boolean): void => {
    reportDisposer.dispose();
    reportDisposer = new Disposer();
    const rd = reportDisposer;
    const parts: Node[] = [];
    const failed = view.results.filter((r) => r.outcome === "failed" || r.outcome === "timed_out");
    parts.push(
      el("p", {
        text:
          view.results.length === 0
            ? ctx.t("emergency.none")
            : ctx.t("emergency.summary", { count: String(view.results.length), failed: String(failed.length) }),
      }),
    );
    if (view.results.length > 0) {
      parts.push(
        el(
          "ul",
          { className: "emergency__results" },
          view.results.map((r) => {
            const li = el("li", { attrs: { "data-runtime": r.runtime_id, "data-outcome": r.outcome } }, [
              el("span", { text: ctx.t("emergency.result", { id: r.runtime_id, outcome: ctx.t(`emergency.outcome.${r.outcome}`) }) }),
            ]);
            if (r.error !== null) {
              const v = errorView(li, { error: r.error, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
              rd.add(() => v.dispose());
            }
            return li;
          }),
        ),
      );
    }
    if (view.store_error !== null) {
      const box = el("div", { className: "emergency__store" });
      const v = errorView(box, { error: view.store_error, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
      rd.add(() => v.dispose());
      parts.push(box);
    }
    if (failed.length > 0) parts.push(button(ctx, rd, "emergency.retry", () => stop(includeDiscovered)));
    if (!includeDiscovered && view.discovered.length > 0) {
      parts.push(el("p", { text: ctx.t("emergency.discovered", { ids: view.discovered.join(ctx.t("list.separator")) }) }));
      parts.push(button(ctx, rd, "emergency.stopDiscovered", () => stop(true)));
    }
    report.replaceChildren(...parts);
  };

  const fail = (e: unknown): void => {
    if (!(e instanceof IpcError)) throw e;
    reportDisposer.dispose();
    reportDisposer = new Disposer();
    report.replaceChildren();
    const v = errorView(report, { error: e.appError, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
    reportDisposer.add(() => v.dispose());
  };

  // Chaque appui envoie la commande (jamais ignoré, EXF-CST-014) : `delete`
  // est idempotent côté Colab.
  const stop = (includeDiscovered: boolean): void => {
    report.replaceChildren(el("p", { text: ctx.t("emergency.running") }));
    run(
      ctx.api("runtime_stop_all", { include_discovered: includeDiscovered }).then(
        (view) => {
          show(view, includeDiscovered);
          return loadRuntimes(ctx);
        },
        (e: unknown) => fail(e),
      ),
    );
  };

  d.listen(trigger, "click", () => stop(false));
  const doc = parent.ownerDocument.documentElement;
  d.listen(doc, "keydown", (e) => {
    // Touche maintenue : une seule demande (répétition automatique ignorée).
    if (!isEmergencyShortcut(e) || e.repeat || inEditable(e.target)) return;
    e.preventDefault();
    stop(false);
  });
  d.add(select(ctx.store, (s) => s.lang, label));
  return {
    update: () => {},
    dispose: () => {
      d.dispose();
      root.remove();
    },
  };
}
