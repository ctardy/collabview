// Chargement des données par les commandes (08 §1 bis : le store n'est
// alimenté que par les réponses de commandes et les événements Tauri).
import { IpcError } from "./ipc/ipc";
import type { AppError } from "./ipc/generated/AppError";
import type { AuthStatus } from "./ipc/generated/AuthStatus";
import type { PromptPage } from "./ipc/generated/PromptPage";
import type { PromptView } from "./ipc/generated/PromptView";
import type { RunStateView } from "./ipc/generated/RunStateView";
import type { RuntimeListView } from "./ipc/generated/RuntimeListView";
import type { AppState, Ctx, DataKey, Loadable } from "./state";

type DataOf<K extends DataKey> = AppState[K] extends Loadable<infer T> ? T : never;

/** Génération de la dernière demande par contexte et par clé : seule la
 * réponse de la demande la plus récente est rangée. */
const generations = new WeakMap<Ctx, Map<DataKey, number>>();

function nextGeneration(ctx: Ctx, key: DataKey): () => boolean {
  let byKey = generations.get(ctx);
  if (byKey === undefined) {
    byKey = new Map();
    generations.set(ctx, byKey);
  }
  const mine = (byKey.get(key) ?? 0) + 1;
  byKey.set(key, mine);
  const map = byKey;
  return () => map.get(key) === mine;
}

/**
 * Appelle `fetch` et range sa réponse, ou son `AppError`, sous `key`. La
 * dernière donnée reçue est gardée pendant le chargement et après un échec
 * (elle porte sa propre date). Une réponse (ou une erreur) d'une demande
 * dépassée par une demande plus récente n'est jamais rangée : elle ne peut
 * pas écraser une réponse plus récente. Toute autre exception est propagée.
 * Rend l'erreur, ou `null` en cas de succès (ou de réponse dépassée).
 */
export async function load<K extends DataKey>(
  ctx: Ctx,
  key: K,
  fetch: () => Promise<DataOf<K>>,
): Promise<AppError | null> {
  const latest = nextGeneration(ctx, key);
  ctx.store.set((s) => ({ ...s, [key]: { ...s[key], loading: true } }));
  try {
    const data = await fetch();
    if (latest()) ctx.store.set((s) => ({ ...s, [key]: { loading: false, data, error: null } }));
    return null;
  } catch (e: unknown) {
    if (!(e instanceof IpcError)) throw e;
    if (latest()) ctx.store.set((s) => ({ ...s, [key]: { ...s[key], loading: false, error: e.appError } }));
    return e.appError;
  }
}

/** Range un état de connexion reçu (réponse de commande ou `auth://state`). */
export function setAuth(ctx: Ctx, status: AuthStatus): void {
  ctx.store.set((s) => ({ ...s, auth: { loading: false, data: status, error: null } }));
}

/** Jour local `AAAA-MM-JJ` (entrée de `usage_summary`, 06 §3). */
export function localDay(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number): string => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

export const loadAuth = (ctx: Ctx): Promise<AppError | null> => load(ctx, "auth", () => ctx.api("auth_status", {}));

export const loadCatalog = (ctx: Ctx, refresh: boolean): Promise<AppError | null> =>
  load(ctx, "catalog", () => ctx.api("catalog_get", { refresh }));

export const loadUsage = (ctx: Ctx): Promise<AppError | null> =>
  load(ctx, "usage", () => ctx.api("usage_summary", { day: localDay(ctx.now()) }));

/** Taille d'une page de `runtime_list` (maximum d'EXF-IPC-004). */
const RUNTIME_PAGE = 100;

/**
 * Runtimes, **toutes** pages chargées (EXF-IPC-004 : la commande est
 * paginée ; la barre supérieure et l'écran des runtimes montrent toute la
 * liste), puis la consommation du jour qui en dépend. Un curseur qui ne
 * change pas est une erreur (jamais de boucle sans fin).
 */
export async function loadRuntimes(ctx: Ctx): Promise<AppError | null> {
  const e = await load(ctx, "runtimes", async () => {
    let cursor: string | null = null;
    let first: RuntimeListView | null = null;
    for (;;) {
      const page: RuntimeListView = await ctx.api("runtime_list", { cursor, limit: RUNTIME_PAGE });
      const merged: RuntimeListView = first === null ? page : { ...first, items: [...first.items, ...page.items] };
      first = merged;
      if (page.next_cursor === null) return { ...merged, next_cursor: null };
      if (page.next_cursor === cursor) throw new Error(`runtime_list : curseur inchangé (${cursor})`);
      cursor = page.next_cursor;
    }
  });
  await loadUsage(ctx);
  return e;
}

export const loadSettings = (ctx: Ctx): Promise<AppError | null> =>
  load(ctx, "settings", () => ctx.api("settings_get", {}));

/** Taille d'une page de liste (EXF-IPC-004 : au plus 100). */
export const PAGE_SIZE = 50;

/** `project_list` : première page, ou page suivante ajoutée (`more`). */
export function loadProjects(ctx: Ctx, more = false): Promise<AppError | null> {
  const prev = more ? ctx.store.get().projects.data : null;
  return load(ctx, "projects", async () => {
    const page = await ctx.api("project_list", {
      cursor: prev?.next_cursor ?? null,
      limit: PAGE_SIZE,
      include_archived: false,
    });
    return { items: [...(prev?.items ?? []), ...page.items], next_cursor: page.next_cursor };
  });
}

export const loadProject = (ctx: Ctx, projectId: string): Promise<AppError | null> =>
  load(ctx, "project", () => ctx.api("project_get", { project_id: projectId }));

/** `prompt_list` d'un projet : première page, ou page suivante (`more`). */
export function loadPrompts(ctx: Ctx, projectId: string, more = false): Promise<AppError | null> {
  const prev = more ? ctx.store.get().prompts.data : null;
  return load(ctx, "prompts", async () => {
    const page = await ctx.api("prompt_list", { project_id: projectId, cursor: prev?.next_cursor ?? null, limit: PAGE_SIZE });
    return { items: [...(prev?.items ?? []), ...page.items], next_cursor: page.next_cursor };
  });
}

/** Taille d'une page de la liste des exécuteurs (maximum d'EXF-IPC-004). */
const EXECUTOR_PAGE = 100;

/**
 * Prompts d'un projet, **toutes** pages chargées (choix de l'exécuteur,
 * EXF-PRM-004) : la liste affichée reste paginée, pas celle-ci. Un curseur
 * qui ne change pas est une erreur (jamais de boucle sans fin).
 */
export function loadExecutors(ctx: Ctx, projectId: string): Promise<AppError | null> {
  return load(ctx, "executors", async () => {
    const all: PromptView[] = [];
    let cursor: string | null = null;
    for (;;) {
      const page: PromptPage = await ctx.api("prompt_list", { project_id: projectId, cursor, limit: EXECUTOR_PAGE });
      all.push(...page.items);
      if (page.next_cursor === null) return all;
      if (page.next_cursor === cursor) throw new Error(`prompt_list : curseur inchangé (${cursor})`);
      cursor = page.next_cursor;
    }
  });
}

/**
 * Compteur de génération d'une action propre à un écran (même règle que
 * `load`) : `next()` rend un témoin qui reste vrai tant qu'aucune demande
 * plus récente n'a été faite ; une réponse dépassée est ignorée.
 */
export function latestOnly(): () => () => boolean {
  let current = 0;
  return () => {
    current += 1;
    const mine = current;
    return () => current === mine;
  };
}

export const loadPrompt = (ctx: Ctx, promptId: string, version: number | null = null): Promise<AppError | null> =>
  load(ctx, "prompt", () => ctx.api("prompt_get", { prompt_id: promptId, version }));

export const loadDoctor = (ctx: Ctx): Promise<AppError | null> => load(ctx, "doctor", () => ctx.api("doctor_run", {}));

/** `run_list` (jalon 5) : première page, ou page suivante (`more`). */
export function loadRuns(ctx: Ctx, state: RunStateView | null, more = false): Promise<AppError | null> {
  const prev = more ? ctx.store.get().runs.data : null;
  return load(ctx, "runs", async () => {
    const page = await ctx.api("run_list", {
      filter: { project_id: null, state },
      cursor: prev?.next_cursor ?? null,
      limit: PAGE_SIZE,
    });
    return { items: [...(prev?.items ?? []), ...page.items], next_cursor: page.next_cursor };
  });
}

export const loadRun = (ctx: Ctx, runId: string): Promise<AppError | null> =>
  load(ctx, "run", () => ctx.api("run_get", { run_id: runId }));

/** État des données locales (tailles, sauvegardes, intégrité). */
export const loadDataStatus = (ctx: Ctx): Promise<AppError | null> =>
  load(ctx, "dataStatus", () => ctx.api("data_status", {}));

/** Les quatre états d'une zone de données (EXF-UI-002). */
export type ZoneState<T> =
  | { kind: "loading" }
  | { kind: "error"; error: AppError }
  | { kind: "empty" }
  | { kind: "data"; data: T };

/**
 * État affiché : une donnée reçue reste affichée (avec son âge) même si
 * un rechargement est en cours ou a échoué ; sans donnée, le chargement
 * ou l'erreur. Jamais chargée ni demandée : chargement (la zone la demande
 * à son montage).
 */
export function zoneState<T>(l: Loadable<T>, isEmpty: (d: T) => boolean): ZoneState<T> {
  if (l.data !== null) return isEmpty(l.data) ? { kind: "empty" } : { kind: "data", data: l.data };
  if (l.error !== null && !l.loading) return { kind: "error", error: l.error };
  return { kind: "loading" };
}
