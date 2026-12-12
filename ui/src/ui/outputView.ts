// Liste virtualisée de la sortie d'un run (EXF-UI-006, ENF-PERF-006) :
// au plus `MAX_DOM_ROWS` lignes dans le DOM, hauteur fixe par ligne,
// espaceurs au-dessus et au-dessous (hauteur posée par le CSSOM, admis
// par la CSP). Défilement automatique tant que l'utilisateur ne remonte
// pas (molette, clavier, barre de défilement) ; bouton « suivre » et
// touche `Fin` pour le reprendre. Le texte est posé par `textContent`
// seulement (EXF-RUN-004, ENF-UIS-003).
import { Disposer } from "../component";
import { formatNumber } from "../i18n/format";
import type { Ctx } from "../state";
import { select } from "../store";
import { el } from "./dom";
import type { OutputModel, Row } from "./outputModel";

/** Lignes au plus dans le DOM (EXF-UI-006). */
export const MAX_DOM_ROWS = 2000;
/** Hauteur d'une ligne, en pixels (`.out-row` dans `app.css`). */
export const ROW_PX = 18;
/** Lignes rendues au-delà de la zone visible, de chaque côté. */
const OVERSCAN = 30;
/** Zone visible supposée tant que la mise en page n'est pas connue. */
const FALLBACK_ROWS = 60;

export interface OutputView {
  /** Modèle affiché (direct, ou page ouverte par la recherche). */
  show(model: OutputModel): void;
  /** Redessine la fenêtre visible (après un lot). */
  refresh(): void;
  /** Suit (ou non) la fin de la sortie. */
  setFollowing(on: boolean): void;
  following(): boolean;
  /** Met en évidence la ligne de `offset` et la fait défiler en vue. */
  reveal(offset: number): void;
  /** « Sortie accélérée » (lots fusionnés, ENF-PERF-005). */
  setAccelerated(on: boolean): void;
  dispose(): void;
}

export function mountOutputView(parent: HTMLElement, ctx: Ctx): OutputView {
  const d = new Disposer();
  const follow = el("button", { attrs: { type: "button", "data-action": "run.output.follow", "aria-pressed": "true" } });
  const accelerated = el("span", { className: "output__accelerated", attrs: { "data-indicator": "accelerated", role: "status" } });
  const dropped = el("p", { className: "output__dropped", attrs: { hidden: "" } });
  const top = el("div", { className: "output__spacer" });
  const bottom = el("div", { className: "output__spacer" });
  const list = el("div", { className: "output__rows" });
  const viewport = el("div", { className: "output", attrs: { tabindex: "0", role: "log", "aria-live": "off" } }, [top, list, bottom]);
  const root = el("div", { className: "output-view" }, [el("div", { className: "output__bar" }, [follow, accelerated]), dropped, viewport]);
  parent.append(root);
  d.add(() => root.remove());

  let model: OutputModel | null = null;
  let follows = true;
  let hit = -1;
  let lastTop = 0;
  let programmatic = false;

  /** Défilement posé par la vue : l'événement `scroll` qu'il produit
   * (ou non) jusqu'à l'image suivante n'est pas un geste de l'utilisateur. */
  const scrollTo = (px: number): void => {
    programmatic = true;
    viewport.scrollTop = px;
    lastTop = viewport.scrollTop;
    ctx.frame(() => {
      programmatic = false;
    });
  };

  const rowNode = (r: Row, i: number): HTMLElement => {
    if (r.gap !== null) {
      return el("div", {
        className: "out-row out-gap",
        text: ctx.t("run.output.gap", { bytes: formatNumber(r.gap.to - r.gap.from, ctx.store.get().lang) }),
        attrs: { "data-offset": String(r.offset) },
      });
    }
    const node = el("div", { className: i === hit ? "out-row out-row--hit" : "out-row", text: r.text, attrs: { "data-offset": String(r.offset) } });
    if (i === hit) node.setAttribute("aria-current", "true");
    return node;
  };

  const render = (): void => {
    const rows = model?.rows ?? [];
    const visible = viewport.clientHeight > 0 ? Math.ceil(viewport.clientHeight / ROW_PX) : FALLBACK_ROWS;
    const count = Math.min(visible + 2 * OVERSCAN, MAX_DOM_ROWS, rows.length);
    let first: number;
    if (follows) first = rows.length - count;
    else if (hit >= 0 && viewport.clientHeight === 0) first = Math.max(0, Math.min(hit - OVERSCAN, rows.length - count));
    else first = Math.max(0, Math.min(Math.floor(viewport.scrollTop / ROW_PX) - OVERSCAN, rows.length - count));
    first = Math.max(0, first);
    const nodes: HTMLElement[] = [];
    for (let i = first; i < first + count; i += 1) {
      const r = rows[i];
      if (r !== undefined) nodes.push(rowNode(r, i));
    }
    top.style.height = `${first * ROW_PX}px`;
    bottom.style.height = `${Math.max(0, rows.length - first - count) * ROW_PX}px`;
    list.replaceChildren(...nodes);
    const n = model?.dropped ?? 0;
    dropped.hidden = n === 0;
    dropped.textContent = n === 0 ? "" : ctx.t("run.output.dropped", { lines: formatNumber(n, ctx.store.get().lang) });
    if (follows) scrollTo(viewport.scrollHeight);
  };

  const setFollowing = (on: boolean): void => {
    if (on) hit = -1;
    follows = on;
    follow.setAttribute("aria-pressed", String(on));
    render();
  };

  const label = (): void => {
    follow.textContent = ctx.t("run.output.follow");
    viewport.setAttribute("aria-label", ctx.t("run.output.label"));
    render();
  };
  d.add(select(ctx.store, (s) => s.lang, label));

  d.listen(follow, "click", () => setFollowing(!follows));
  d.listen(viewport, "wheel", (e) => {
    if (e.deltaY < 0 && follows) setFollowing(false);
  });
  d.listen(viewport, "keydown", (e) => {
    if ((e.key === "ArrowUp" || e.key === "PageUp" || e.key === "Home") && follows) setFollowing(false);
    else if (e.key === "End") {
      e.preventDefault();
      setFollowing(true);
    }
  });
  d.listen(viewport, "scroll", () => {
    if (programmatic) return;
    const now = viewport.scrollTop;
    if (now < lastTop && follows) {
      lastTop = now;
      setFollowing(false);
      return;
    }
    lastTop = now;
    const atEnd = viewport.scrollHeight > 0 && now + viewport.clientHeight >= viewport.scrollHeight - ROW_PX;
    if (atEnd && !follows) setFollowing(true);
    else render();
  });

  return {
    show(m) {
      model = m;
      render();
    },
    refresh: render,
    setFollowing,
    following: () => follows,
    reveal(offset) {
      if (model === null) return;
      hit = model.indexOf(offset);
      follows = false;
      follow.setAttribute("aria-pressed", "false");
      if (hit >= 0) scrollTo(hit * ROW_PX);
      render();
    },
    setAccelerated(on) {
      accelerated.textContent = on ? ctx.t("run.output.accelerated") : "";
    },
    dispose: () => d.dispose(),
  };
}
