// Contrat de composant (08 §1 bis) : `mount(parent, props)` rend
// `{ update(props), dispose() }`. `dispose()` retire les écouteurs DOM,
// les abonnements au store, les écouteurs d'événements Tauri et retire
// l'élément du DOM.

export interface Mounted<P> {
  update(props: P): void;
  dispose(): void;
}

export type Component<P> = (parent: HTMLElement, props: P) => Mounted<P>;

/** Regroupe des fonctions de nettoyage, appelées une seule fois. */
export class Disposer {
  private readonly cleanups: (() => void)[] = [];
  private done = false;

  add(cleanup: () => void): void {
    if (this.done) throw new Error("Disposer déjà libéré");
    this.cleanups.push(cleanup);
  }

  /** Ajoute un écouteur DOM et son retrait. */
  listen<K extends keyof HTMLElementEventMap>(
    target: HTMLElement,
    type: K,
    handler: (ev: HTMLElementEventMap[K]) => void,
  ): void {
    target.addEventListener(type, handler);
    this.add(() => target.removeEventListener(type, handler));
  }

  dispose(): void {
    if (this.done) return;
    this.done = true;
    for (const c of this.cleanups.reverse()) c();
  }
}
