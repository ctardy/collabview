// Routeur par hash (08 §1 bis) : une route = un écran ; état de navigation
// dans l'URL ; `dispose()` de l'écran quitté avant le montage du suivant.
import type { Component, Mounted } from "./component";

export interface RouteProps {
  /** Segments du chemin après `#/`. */
  segments: readonly string[];
}

export interface Route {
  /** Premier segment (`""` pour l'accueil). */
  path: string;
  screen: Component<RouteProps>;
}

export interface Router {
  start(): void;
  stop(): void;
  /** Chemin affiché. */
  current(): string;
}

/** Segments d'un hash (`#/a/b` → `["a", "b"]`, `""` ou `#/` → `[]`). */
export function parseHash(hash: string): string[] {
  const path = hash.replace(/^#\/?/, "");
  return path === "" ? [] : path.split("/").map(decodeURIComponent);
}

export function createRouter(
  win: Window,
  outlet: HTMLElement,
  routes: readonly Route[],
  notFound: Component<RouteProps>,
): Router {
  let mounted: Mounted<RouteProps> | undefined;
  let path = "";
  const show = (): void => {
    mounted?.dispose();
    mounted = undefined;
    const segments = parseHash(win.location.hash);
    path = segments.join("/");
    const route = routes.find((r) => r.path === (segments[0] ?? ""));
    const screen = route?.screen ?? notFound;
    outlet.replaceChildren();
    mounted = screen(outlet, { segments });
  };
  return {
    start() {
      win.addEventListener("hashchange", show);
      show();
    },
    stop() {
      win.removeEventListener("hashchange", show);
      mounted?.dispose();
      mounted = undefined;
    },
    current: () => path,
  };
}
