// Aide `?` (EXF-UI-010, ENF-ACC-002) : liste des raccourcis clavier, dont
// l'arrêt d'urgence. Ouverte par le bouton `?` de la barre supérieure ou
// la touche `?` hors champ de saisie ; fenêtre modale accessible
// (`role="dialog"`, focus déplacé puis rendu, `Échap` ferme).
import { Disposer, type Mounted } from "./component";
import { inEditable } from "./emergency";
import type { Ctx } from "./state";
import { select } from "./store";
import { el } from "./ui/dom";

/** Raccourcis documentés : clé du libellé, clé des touches. */
const SHORTCUTS: readonly (readonly [string, string])[] = [
  ["help.shortcut.emergency", "help.shortcut.emergency.keys"],
  ["help.shortcut.help", "help.shortcut.help.keys"],
  ["help.shortcut.new_run", "help.shortcut.new_run.keys"],
  ["help.shortcut.search", "help.shortcut.search.keys"],
];

/** `N` hors champ de saisie : nouveau run (ENF-ACC-002). Suit le premier
 * lien « Lancer » actif de l'écran, sinon ouvre la liste des projets. */
function newRun(doc: Document): void {
  const link = doc.querySelector<HTMLAnchorElement>('a[data-action="prompt.launch"]');
  if (link !== null) link.click();
  else doc.defaultView?.location.assign("#/projects");
}

export function mountHelp(parent: HTMLElement, ctx: Ctx): Mounted<null> {
  const d = new Disposer();
  const open = el("button", {
    className: "help-button",
    attrs: { type: "button", "data-action": "help", "aria-haspopup": "dialog" },
  });
  const title = el("h2", { attrs: { id: "help-title" } });
  const list = el("dl", { className: "help__shortcuts" });
  const close = el("button", { attrs: { type: "button", "data-action": "help.close" } });
  const dialog = el(
    "div",
    { className: "help", attrs: { role: "dialog", "aria-modal": "true", "aria-labelledby": "help-title", hidden: "" } },
    [title, list, close],
  );
  parent.append(open);
  parent.ownerDocument.body.append(dialog);
  d.add(() => {
    open.remove();
    dialog.remove();
  });

  let returnTo: HTMLElement | null = null;
  const show = (): void => {
    const active = parent.ownerDocument.activeElement;
    returnTo = active instanceof HTMLElement ? active : null;
    dialog.hidden = false;
    close.focus();
  };
  const hide = (): void => {
    if (dialog.hidden) return;
    dialog.hidden = true;
    (returnTo ?? open).focus();
  };
  const render = (): void => {
    open.textContent = ctx.t("help.button");
    open.setAttribute("aria-label", ctx.t("help.open"));
    title.textContent = ctx.t("help.title");
    close.textContent = ctx.t("help.close");
    list.replaceChildren(
      ...SHORTCUTS.flatMap(([label, keys]) => [el("dt", { text: ctx.t(label) }), el("dd", {}, [el("kbd", { text: ctx.t(keys) })])]),
    );
  };
  d.add(select(ctx.store, (s) => s.lang, render));
  d.listen(open, "click", show);
  d.listen(close, "click", hide);
  d.listen(parent.ownerDocument.documentElement, "keydown", (e) => {
    // Fenêtre modale : `Tab` et `Maj+Tab` restent dans la boîte
    // (ENF-ACC-001).
    if (e.key === "Tab" && !dialog.hidden) {
      const items = [...dialog.querySelectorAll<HTMLElement>("button, [href], input, select, textarea, [tabindex]")].filter(
        (x) => x.getAttribute("tabindex") !== "-1",
      );
      const first = items[0];
      const last = items[items.length - 1];
      if (first === undefined || last === undefined) return;
      const active = parent.ownerDocument.activeElement;
      e.preventDefault();
      if (e.shiftKey) (active === first || !dialog.contains(active) ? last : items[items.indexOf(active as HTMLElement) - 1] ?? last).focus();
      else (active === last || !dialog.contains(active) ? first : items[items.indexOf(active as HTMLElement) + 1] ?? first).focus();
      return;
    }
    if (e.key === "Escape" && !dialog.hidden) {
      e.preventDefault();
      hide();
      return;
    }
    if ((e.key === "n" || e.key === "N") && dialog.hidden && !e.ctrlKey && !e.altKey && !e.metaKey && !inEditable(e.target)) {
      e.preventDefault();
      newRun(parent.ownerDocument);
      return;
    }
    if (e.key === "?" && !e.ctrlKey && !e.altKey && !e.metaKey && !inEditable(e.target)) {
      e.preventDefault();
      if (dialog.hidden) show();
      else hide();
    }
  });
  return {
    update: () => {},
    dispose: () => d.dispose(),
  };
}
