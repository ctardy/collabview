// Zone de données (EXF-UI-002, 08 §1 point 3) : quatre états dessinés,
// vide (avec l'action pour en sortir), chargement (squelette), erreur
// (`errorView` : message, code, corrélation copiable, « réessayer »),
// données. Une donnée déjà reçue reste affichée si un rechargement échoue :
// l'erreur est montrée au-dessus, la donnée garde son âge (ENF-RES-001).
import { Disposer, type Component } from "../component";
import { zoneState } from "../data";
import type { Loadable } from "../state";
import { el } from "./dom";
import { errorView, type Clipboard } from "./errorView";
import type { Params } from "../i18n/i18n";

export interface DataZoneProps<T> {
  /** Titre traduit de la zone (`aria-label`). */
  label: string;
  state: Loadable<T>;
  isEmpty: (data: T) => boolean;
  /** Texte traduit de l'état vide. */
  emptyText: string;
  /** Action pour sortir de l'état vide (bouton, lien), facultative. */
  emptyAction?: (d: Disposer) => Node;
  /** Rendu des données ; les écouteurs passent par `d`. */
  render: (data: T, d: Disposer) => Node[];
  onRetry?: () => void;
  t: (key: string, params?: Params) => string;
  has: (key: string) => boolean;
  clipboard: Clipboard;
}

export function dataZone<T>(parent: HTMLElement, initial: DataZoneProps<T>): ReturnType<Component<DataZoneProps<T>>> {
  const root = el("section", { className: "zone" });
  parent.append(root);
  let d = new Disposer();

  const render = (p: DataZoneProps<T>): void => {
    d.dispose();
    d = new Disposer();
    root.setAttribute("aria-label", p.label);
    const z = zoneState(p.state, p.isEmpty);
    root.dataset["state"] = z.kind;
    root.setAttribute("aria-busy", p.state.loading ? "true" : "false");
    const error = (host: HTMLElement): void => {
      if (p.state.error === null) return;
      const view = errorView(host, {
        error: p.state.error,
        t: p.t,
        has: p.has,
        clipboard: p.clipboard,
        ...(p.onRetry === undefined ? {} : { onRetry: p.onRetry }),
      });
      d.add(() => view.dispose());
    };
    switch (z.kind) {
      case "loading":
        root.replaceChildren(
          el("div", { className: "skeleton", attrs: { "aria-hidden": "true" } }),
          el("p", { className: "zone__loading", text: p.t("state.loading") }),
        );
        break;
      case "error":
        root.replaceChildren();
        error(root);
        break;
      case "empty": {
        const children: Node[] = [el("p", { className: "empty-state", text: p.emptyText })];
        if (p.emptyAction !== undefined) children.push(p.emptyAction(d));
        root.replaceChildren(...children);
        error(root);
        break;
      }
      case "data":
        root.replaceChildren();
        error(root);
        root.append(...p.render(z.data, d));
        break;
    }
  };

  render(initial);
  return {
    update: render,
    dispose: () => {
      d.dispose();
      root.remove();
    },
  };
}
