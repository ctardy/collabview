// Point d'entrée de l'interface : store, coque, routeur, modes dégradés,
// état de connexion et indicateurs permanents.
import { listen } from "@tauri-apps/api/event";
import { Channel, invoke } from "@tauri-apps/api/core";
import "./styles/app.css";
import { loadAuth, loadDataStatus, loadRuntimes, setAuth } from "./data";
import { createEvents, type Listen } from "./events";
import { detectLang } from "./i18n/i18n";
import { createApi, type Invoker } from "./ipc/ipc";
import type { AuthStatus } from "./ipc/generated/AuthStatus";
import type { OutputBatch } from "./ipc/generated/OutputBatch";
import { createRouter } from "./router";
import { diagnosticScreen } from "./screens/diagnostic";
import { gpuScreen } from "./screens/gpu";
import { homeScreen } from "./screens/home";
import { MARK_LOCAL, markAfterPaint, markRemoteWhenShown } from "./perf";
import { notFoundScreen } from "./screens/notFound";
import { projectsScreen } from "./screens/projects";
import { promptScreen } from "./screens/prompt";
import { launchScreen, runsScreen } from "./screens/runs";
import { guardRecovery, RECOVERY_PATH, recoveryScreen } from "./screens/recovery";
import { runtimesScreen } from "./screens/runtimes";
import { settingsScreen } from "./screens/settings";
import { setupScreen } from "./screens/setup";
import { AUTH_EVENT, syncLang, syncNotices } from "./startup";
import { mountShell } from "./shell";
import { createCtx, initialState, type AppState } from "./state";
import { createStore } from "./store";
import { DARK_QUERY } from "./theme";


/** Compteurs exposés au build de test (EXF-UI-008) : abonnés du store,
 * écouteurs Tauri et canaux de sortie des runs ouverts (jalon 5). */
export interface LeakCounters {
  storeSubscribers: number;
  tauriListeners: number;
  outputChannels: number;
}

declare global {
  interface Window {
    __collabviewCounters?: () => LeakCounters;
  }
}

async function start(): Promise<void> {
  const root = document.getElementById("app");
  if (root === null) throw new Error("élément #app absent");
  const store = createStore<AppState>(initialState(detectLang(navigator.languages)));
  const invoker: Invoker = (cmd, args) => invoke(cmd, args);
  const tauriListen: Listen = (event, handler) => listen(event, handler);
  const events = createEvents(tauriListen);
  const ctx = createCtx(store, {
    api: createApi(invoker),
    events,
    clipboard: navigator.clipboard,
    now: () => Date.now(),
    channel: (onBatch) => {
      const c = new Channel<OutputBatch>();
      c.onmessage = onBatch;
      return c;
    },
    frame: (cb) => {
      window.requestAnimationFrame(() => cb());
    },
  });
  // Jalon « données distantes affichées » (ENF-PERF-001), suivi avant le
  // montage : l'accueil demande ses données dès son premier rendu. Jamais
  // attendu ici (il n'arrive pas si une donnée distante échoue).
  markRemoteWhenShown(ctx, performance, window).catch((e: unknown) => {
    console.error(e);
    throw e;
  });
  const shell = mountShell(root, ctx, window.matchMedia(DARK_QUERY));
  // Langue des boîtes natives : celle de l'interface (ENF-I18N-001).
  syncLang(ctx);
  // Écran de récupération (ENF-RES-006) imposé tant que la base est à
  // récupérer ; garde posée avant le routeur (premier écran compris).
  guardRecovery(ctx, window);
  createRouter(
    window,
    shell.outlet,
    [
      { path: "", screen: homeScreen(ctx) },
      { path: "gpu", screen: gpuScreen(ctx) },
      { path: "runtimes", screen: runtimesScreen(ctx) },
      { path: "projects", screen: projectsScreen(ctx) },
      { path: "prompt", screen: promptScreen(ctx) },
      { path: "runs", screen: runsScreen(ctx) },
      { path: "launch", screen: launchScreen(ctx) },
      { path: "settings", screen: settingsScreen(ctx) },
      { path: "diagnostic", screen: diagnosticScreen(ctx) },
      { path: "setup", screen: setupScreen(ctx) },
      { path: RECOVERY_PATH, screen: recoveryScreen(ctx) },
    ],
    notFoundScreen(ctx),
  ).start();

  // Modes dégradés (annonces en attente appliquées après `notice_list`)
  // et état de connexion, écoutés avant toute lecture.
  events.on<AuthStatus>(AUTH_EVENT, (status) => setAuth(ctx, status));
  await syncNotices(ctx, shell.outlet);
  // Build de test seulement (bandeau TEST_BUILD posé par Rust) : compteurs
  // d'abonnements et d'écouteurs, lus par les e2e (EXF-UI-008).
  if (store.get().notices.some((n) => n.code === "TEST_BUILD")) {
    window.__collabviewCounters = () => ({
      storeSubscribers: store.subscriberCount(),
      tauriListeners: events.count(),
      outputChannels: ctx.output.count(),
    });
  }

  // Sans client OAuth : l'assistant de démarrage (EXF-AUTH-008).
  await loadAuth(ctx);
  // `recovery_needed` lu dès le démarrage (l'échec reste rangé dans le
  // store et affiché par les écrans qui en dépendent).
  await loadDataStatus(ctx);
  if (store.get().auth.data?.state === "not_configured" && (window.location.hash === "" || window.location.hash === "#/")) {
    window.location.hash = "#/setup";
  }
  // Premier écran interactif, données locales affichées (ENF-PERF-001) :
  // marque posée après la peinture, sans retarder les données distantes.
  const local = markAfterPaint(performance, window, MARK_LOCAL);
  // Indicateurs permanents (EXF-UI-001) : runtimes et coût du jour.
  await loadRuntimes(ctx);
  await local;
}

start().catch((e: unknown) => {
  // Échec du démarrage : visible dans la console de la webview et propagé.
  console.error(e);
  throw e;
});
