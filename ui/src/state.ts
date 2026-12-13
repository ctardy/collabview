// État de l'interface (store unique, 08 §1 bis) et contexte des vues.
// Le store n'est alimenté que par les réponses de commandes et les
// événements Tauri.
import type { Events } from "./events";
import { hasKey, translate, type Lang, type Params } from "./i18n/i18n";
import { IpcError, type Api } from "./ipc/ipc";
import { createOutputPort, type MakeChannel, type OutputPort } from "./output";
import type { AppError } from "./ipc/generated/AppError";
import type { AppNotice } from "./ipc/generated/AppNotice";
import type { AuthStatus } from "./ipc/generated/AuthStatus";
import type { CatalogView } from "./ipc/generated/CatalogView";
import type { DataStatusView } from "./ipc/generated/DataStatusView";
import type { DoctorReport } from "./ipc/generated/DoctorReport";
import type { ProjectDetailView } from "./ipc/generated/ProjectDetailView";
import type { ProjectPage } from "./ipc/generated/ProjectPage";
import type { PromptDetailView } from "./ipc/generated/PromptDetailView";
import type { PromptPage } from "./ipc/generated/PromptPage";
import type { PromptView } from "./ipc/generated/PromptView";
import type { RunDetailView } from "./ipc/generated/RunDetailView";
import type { RunPage } from "./ipc/generated/RunPage";
import type { RuntimeListView } from "./ipc/generated/RuntimeListView";
import type { Settings } from "./ipc/generated/Settings";
import type { UsageSummary } from "./ipc/generated/UsageSummary";
import type { Store } from "./store";
import type { ThemeChoice } from "./theme";
import type { Clipboard } from "./ui/errorView";

/**
 * Donnée chargée par une commande (08 §1 point 3) : `data` est la dernière
 * réponse reçue, `error` l'échec du dernier appel, `loading` un appel en
 * cours. Les quatre états d'une zone en découlent (`zoneState`).
 */
export interface Loadable<T> {
  loading: boolean;
  data: T | null;
  error: AppError | null;
}

export const IDLE: Loadable<never> = Object.freeze({ loading: false, data: null, error: null });

export interface AppState {
  /** Langue choisie (système par défaut). */
  lang: Lang;
  /** Thème choisi (système par défaut). */
  theme: ThemeChoice;
  /** Modes dégradés actifs, dans l'ordre d'apparition. */
  notices: readonly AppNotice[];
  /** `auth_status` et `auth://state`. */
  auth: Loadable<AuthStatus>;
  /** `catalog_get`. */
  catalog: Loadable<CatalogView>;
  /** `runtime_list`. */
  runtimes: Loadable<RuntimeListView>;
  /** `usage_summary` du jour local. */
  usage: Loadable<UsageSummary>;
  /** `settings_get` et `settings_save`. */
  settings: Loadable<Settings>;
  /** `doctor_run`. */
  doctor: Loadable<DoctorReport>;
  /** `project_list`, pages déjà chargées mises bout à bout. */
  projects: Loadable<ProjectPage>;
  /** `project_get` du projet affiché. */
  project: Loadable<ProjectDetailView>;
  /** `prompt_list` du projet affiché, pages mises bout à bout. */
  prompts: Loadable<PromptPage>;
  /** `prompt_get` du prompt ouvert dans l'éditeur. */
  prompt: Loadable<PromptDetailView>;
  /** Tous les prompts du projet affiché (choix de l'exécuteur). */
  executors: Loadable<readonly PromptView[]>;
  /** `data_status` (Paramètres, écran de récupération). */
  dataStatus: Loadable<DataStatusView>;
  /** `run_list`, pages déjà chargées mises bout à bout (jalon 5). */
  runs: Loadable<RunPage>;
  /** `run_get` du run affiché. */
  run: Loadable<RunDetailView>;
  /** Une commande a répondu `DB_CORRUPT` (ENF-RES-006) ; remis à `false`
   * seulement par une récupération réussie (`data_recover`). */
  dbCorrupt: boolean;
}

/** Clés de l'état qui portent une donnée chargée. */
export type DataKey =
  | "auth"
  | "catalog"
  | "runtimes"
  | "usage"
  | "settings"
  | "doctor"
  | "projects"
  | "project"
  | "prompts"
  | "prompt"
  | "executors"
  | "dataStatus"
  | "runs"
  | "run";

export function initialState(lang: Lang, theme: ThemeChoice = "system"): AppState {
  return {
    lang,
    theme,
    notices: [],
    auth: IDLE,
    catalog: IDLE,
    runtimes: IDLE,
    usage: IDLE,
    settings: IDLE,
    doctor: IDLE,
    projects: IDLE,
    project: IDLE,
    prompts: IDLE,
    prompt: IDLE,
    executors: IDLE,
    dataStatus: IDLE,
    runs: IDLE,
    run: IDLE,
    dbCorrupt: false,
  };
}

export interface Ctx {
  store: Store<AppState>;
  /** Traduction dans la langue courante. */
  t(key: string, params?: Params): string;
  /** Vrai si la clé existe dans la langue courante. */
  has(key: string): boolean;
  /** Commandes IPC typées. */
  api: Api;
  /** Événements Tauri, écouteurs comptés (EXF-UI-008). */
  events: Events;
  /** Presse-papiers (copie des erreurs et du rapport). */
  clipboard: Clipboard;
  /** Heure courante (ms UTC) : âge des données (ENF-RES-001). */
  now(): number;
  /** Sortie en direct des runs (canaux comptés, EXF-UI-008). */
  output: OutputPort;
  /** Prochaine image : les lots de sortie reçus entre deux images sont
   * fusionnés (ENF-PERF-005, ENF-PERF-006). */
  frame(cb: () => void): void;
}

export interface CtxDeps {
  api: Api;
  events: Events;
  clipboard: Clipboard;
  now: () => number;
  /** Canal de sortie (`Channel` de Tauri, ou faux en test). */
  channel: MakeChannel;
  frame: (cb: () => void) => void;
}

export function createCtx(store: Store<AppState>, deps: CtxDeps): Ctx {
  // Toute réponse `DB_CORRUPT`, quelle que soit la commande, lève le
  // drapeau de l'écran de récupération (ENF-RES-006) ; l'erreur est
  // propagée telle quelle à l'appelant.
  const api: Api = (cmd, input) =>
    deps.api(cmd, input).catch((e: unknown) => {
      if (e instanceof IpcError && e.appError.code === "DB_CORRUPT") {
        store.set((s) => (s.dbCorrupt ? s : { ...s, dbCorrupt: true }));
      }
      throw e;
    });
  return {
    store,
    t: (key, params) => translate(store.get().lang, key, params),
    has: (key) => hasKey(store.get().lang, key),
    events: deps.events,
    clipboard: deps.clipboard,
    now: deps.now,
    frame: deps.frame,
    api,
    output: createOutputPort(api, deps.channel),
  };
}
