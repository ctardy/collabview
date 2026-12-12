// Briques communes des écrans : titre retraduit, zone de données liée à
// une partie du store (EXF-UI-002), bouton.
import { Disposer, type Mounted } from "../component";
import type { RouteProps } from "../router";
import type { AppState, Ctx, DataKey } from "../state";
import { select, selectMany } from "../store";
import { IpcError } from "../ipc/ipc";
import { dataZone } from "../ui/dataZone";
import { el } from "../ui/dom";
import { errorView } from "../ui/errorView";

type DataOf<K extends DataKey> = NonNullable<AppState[K]["data"]>;

export interface ScreenParts {
  root: HTMLElement;
  d: Disposer;
  /** Libère l'écran (contrat de composant, 08 §1 bis). */
  mounted(): Mounted<RouteProps>;
}

/** Section d'écran avec un titre `h1` traduit. */
export function screenParts(parent: HTMLElement, ctx: Ctx, titleKey: string, name: string): ScreenParts {
  const d = new Disposer();
  const title = el("h1");
  const root = el("section", { className: "screen", attrs: { "data-screen": name } }, [title]);
  parent.append(root);
  d.add(select(ctx.store, (s) => s.lang, () => (title.textContent = ctx.t(titleKey))));
  return {
    root,
    d,
    mounted: () => ({
      update: () => {},
      dispose: () => {
        d.dispose();
        root.remove();
      },
    }),
  };
}

export interface ZoneOptions<K extends DataKey> {
  labelKey: string;
  emptyKey: string;
  isEmpty: (data: DataOf<K>) => boolean;
  render: (data: DataOf<K>, d: Disposer) => Node[];
  emptyAction?: (d: Disposer) => Node;
  onRetry?: () => void;
}

/** Zone de données sur `key`, rendue à chaque changement de la donnée ou
 * de la langue ; libérée avec `d`. */
export function bindZone<K extends DataKey>(ctx: Ctx, host: HTMLElement, d: Disposer, key: K, o: ZoneOptions<K>): void {
  const props = (): Parameters<typeof dataZone<DataOf<K>>>[1] => ({
    label: ctx.t(o.labelKey),
    state: ctx.store.get()[key] as AppState[K] & { data: DataOf<K> | null },
    isEmpty: o.isEmpty,
    emptyText: ctx.t(o.emptyKey),
    render: o.render,
    t: ctx.t,
    has: ctx.has,
    clipboard: ctx.clipboard,
    ...(o.emptyAction === undefined ? {} : { emptyAction: o.emptyAction }),
    ...(o.onRetry === undefined ? {} : { onRetry: o.onRetry }),
  });
  const zone = dataZone(host, props());
  d.add(() => zone.dispose());
  d.add(selectMany(ctx.store, (s) => [s.lang, s[key]], () => zone.update(props())));
}

/** Bouton (`type="button"`) au libellé traduit ; clic écouté par `d`. */
export function button(ctx: Ctx, d: Disposer, key: string, onClick: () => void, className?: string): HTMLButtonElement {
  const b = el("button", {
    text: ctx.t(key),
    attrs: { type: "button", "data-action": key },
    ...(className === undefined ? {} : { className }),
  });
  d.listen(b, "click", onClick);
  return b;
}

/** Ligne « libellé : valeur » d'une liste de définitions. */
export function pair(label: string, value: string | Node): Node[] {
  const dd = typeof value === "string" ? el("dd", { text: value }) : el("dd", {}, [value]);
  return [el("dt", { text: label }), dd];
}

/** Lance une promesse sans l'attendre : son rejet n'est jamais avalé
 * (visible dans la console de la webview et propagé). */
export function run(p: Promise<unknown>): void {
  p.catch((e: unknown) => {
    console.error(e);
    throw e;
  });
}

export interface ActionStatus {
  el: HTMLElement;
  /** Message de réussite traduit. */
  ok(key: string, params?: Readonly<Record<string, string>>): void;
  /** Échec d'une commande : `errorView` ; toute autre exception propagée. */
  fail(e: unknown): void;
  clear(): void;
}

/** Zone d'état d'une action (région `aria-live`). */
export function actionStatus(ctx: Ctx, d: Disposer): ActionStatus {
  const box = el("div", { className: "form-status", attrs: { "aria-live": "polite" } });
  let release = (): void => {};
  d.add(() => release());
  const clear = (): void => {
    release();
    release = () => {};
    box.replaceChildren();
  };
  return {
    el: box,
    clear,
    ok(key, params) {
      clear();
      box.append(el("p", { text: ctx.t(key, params) }));
    },
    fail(e) {
      if (!(e instanceof IpcError)) throw e;
      clear();
      const v = errorView(box, { error: e.appError, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
      release = () => v.dispose();
    },
  };
}

/** Échec d'une action à confirmation native (ouverte par Rust) : le refus
 * (`NOT_CONFIRMED`) est une annulation voulue, affichée comme un message
 * neutre ; toute autre erreur passe par `status.fail`. */
export function failUnlessDeclined(status: ActionStatus, e: unknown): void {
  if (e instanceof IpcError && e.appError.code === "NOT_CONFIRMED") status.ok("error.NOT_CONFIRMED");
  else status.fail(e);
}
