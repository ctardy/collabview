// Écoute des événements Tauri (08 §4) avec compteur des écouteurs actifs
// (EXF-UI-008 : aucune fuite à la navigation). `on` rend une fonction de
// retrait synchrone : si le retrait arrive avant l'inscription (promesse
// de `listen` pas encore résolue), le désabonnement suit dès qu'elle l'est.

/** Inscription d'un écouteur, forme de `listen` de `@tauri-apps/api/event`. */
export type Listen = <T>(event: string, handler: (event: { payload: T }) => void) => Promise<() => void>;

export interface Events {
  /** Écoute `event` ; rend le retrait. */
  on<T>(event: string, handler: (payload: T) => void): () => void;
  /** Écouteurs inscrits et pas encore retirés. */
  count(): number;
  /** Résolue quand les inscriptions demandées jusqu'ici sont faites
   * (écouter avant de lire l'état initial, 08 §4). */
  registered(): Promise<void>;
}

export function createEvents(listen: Listen): Events {
  let active = 0;
  const pending = new Set<Promise<unknown>>();
  return {
    on<T>(event: string, handler: (payload: T) => void): () => void {
      let removed = false;
      let unlisten: (() => void) | undefined;
      active += 1;
      // Un échec d'inscription n'est pas avalé : la promesse rejetée reste
      // visible (console de la webview) et l'écouteur n'est pas compté.
      const registration = listen<T>(event, (e) => {
        if (!removed) handler(e.payload);
      });
      pending.add(registration);
      void registration.finally(() => pending.delete(registration)).then(
        (un) => {
          if (removed) un();
          else unlisten = un;
        },
        (e: unknown) => {
          if (!removed) {
            removed = true;
            active -= 1;
          }
          throw e;
        },
      );
      return () => {
        if (removed) return;
        removed = true;
        active -= 1;
        unlisten?.();
      };
    },
    count: () => active,
    registered: async () => {
      await Promise.all([...pending]);
    },
  };
}
