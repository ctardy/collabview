// Store unique (08 §1 bis) : état immuable remplacé à chaque mise à jour,
// alimenté seulement par les réponses de commandes et les événements
// Tauri ; les vues s'abonnent à des sélecteurs. Le nombre d'abonnés est
// lisible (absence de fuite à la navigation, EXF-UI-008).

export type Listener<S> = (state: S) => void;

export interface Store<S> {
  get(): S;
  set(update: (state: S) => S): void;
  subscribe(listener: Listener<S>): () => void;
  subscriberCount(): number;
}

export function createStore<S extends object>(initial: S): Store<S> {
  let state: S = Object.freeze({ ...initial });
  const listeners = new Set<Listener<S>>();
  return {
    get: () => state,
    set(update) {
      const next = update(state);
      if (next === state) return;
      state = Object.freeze({ ...next });
      for (const l of [...listeners]) l(state);
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    subscriberCount: () => listeners.size,
  };
}

/** Abonnement à une partie de l'état : `listener` n'est appelé que si la
 * valeur sélectionnée change (`Object.is`), et une première fois tout de suite. */
export function select<S extends object, T>(
  store: Store<S>,
  selector: (state: S) => T,
  listener: (value: T) => void,
): () => void {
  let current = selector(store.get());
  listener(current);
  return store.subscribe((state) => {
    const next = selector(state);
    if (!Object.is(next, current)) {
      current = next;
      listener(next);
    }
  });
}

/** Comme `select`, pour plusieurs parties : `listener` est rappelé si
 * l'une d'elles change (`Object.is` élément par élément). */
export function selectMany<S extends object>(
  store: Store<S>,
  selector: (state: S) => readonly unknown[],
  listener: () => void,
): () => void {
  let current = selector(store.get());
  listener();
  return store.subscribe((state) => {
    const next = selector(state);
    if (next.length !== current.length || next.some((v, i) => !Object.is(v, current[i]))) {
      current = next;
      listener();
    }
  });
}
