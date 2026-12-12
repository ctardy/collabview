// Jalons de démarrage (ENF-PERF-001, 11 §2) : marques `performance.mark`
// posées après la peinture de l'image qui affiche les données. Elles sont
// lues par le banc de démarrage (`crates/app/tests/startup_perf.rs`), qui
// les rapporte à l'heure de création du processus.
//
// Jalon 2 : « données locales » = annonces de modes dégradés
// (`notice_list`) et état de connexion (`auth_status`, configuration et
// coffre, sans réseau) ; « données distantes » = abonnement (`catalog_get`),
// runtimes (`runtime_list`) et consommation du jour (`usage_summary`, qui
// dépend des runtimes), toutes reçues avec une donnée. Une erreur n'est
// pas une donnée affichée : la marque distante n'est alors jamais posée,
// et le banc échoue sur son délai (aucune valeur feinte).
import type { AppState, Ctx } from "./state";

/** Premier écran interactif, données locales affichées. */
export const MARK_LOCAL = "collabview:local-ready";
/** Données distantes affichées. */
export const MARK_REMOTE = "collabview:remote-ready";

/** Ce qu'il faut de la fenêtre pour attendre une peinture. */
export interface Frames {
  requestAnimationFrame(cb: () => void): unknown;
  setTimeout(cb: () => void, ms: number): unknown;
}

/** Ce qu'il faut de `performance` pour poser une marque. */
export interface Marks {
  mark(name: string): unknown;
}

/**
 * Se résout après la peinture de la prochaine image : le rappel de
 * `requestAnimationFrame` s'exécute avant la peinture, la tâche qu'il
 * programme s'exécute après.
 */
export function afterPaint(frames: Frames): Promise<void> {
  return new Promise((resolve) => {
    frames.requestAnimationFrame(() => {
      frames.setTimeout(resolve, 0);
    });
  });
}

/** Pose `name` après la prochaine peinture. */
export async function markAfterPaint(marks: Marks, frames: Frames, name: string): Promise<void> {
  await afterPaint(frames);
  marks.mark(name);
}

/** Vrai quand les trois données distantes du jalon 2 sont reçues. */
export function remoteShown(s: AppState): boolean {
  return s.catalog.data !== null && s.runtimes.data !== null && s.usage.data !== null;
}

/**
 * Pose [`MARK_REMOTE`] une seule fois, après la peinture qui suit la
 * réception des trois données distantes, puis se désabonne. Rend la
 * promesse de la marque (rejetée si la pose échoue).
 */
export function markRemoteWhenShown(ctx: Ctx, marks: Marks, frames: Frames): Promise<void> {
  return new Promise((resolve, reject) => {
    let unsubscribe: (() => void) | null = null;
    let done = false;
    const check = (s: AppState): void => {
      if (done || !remoteShown(s)) return;
      done = true;
      if (unsubscribe !== null) unsubscribe();
      markAfterPaint(marks, frames, MARK_REMOTE).then(resolve, reject);
    };
    unsubscribe = ctx.store.subscribe(check);
    check(ctx.store.get());
  });
}
