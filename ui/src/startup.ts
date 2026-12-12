// Synchronisation des annonces de modes dégradés au démarrage (08 §4) :
// écoute d'abord, puis lecture de l'état courant (`notice_list`) ; les
// annonces reçues entre-temps sont appliquées après. Un échec de
// `notice_list` affiche la vue d'erreur dans `outlet` et n'empêche pas
// l'application des annonces reçues (ENF-ERR-003).
import { IpcError } from "./ipc/ipc";
import type { AppNotice } from "./ipc/generated/AppNotice";
import type { Ctx } from "./state";
import { select } from "./store";
import { applyNotice } from "./ui/banners";
import { errorView } from "./ui/errorView";

export const NOTICE_EVENT = "app://notice";
/** État de connexion poussé par Rust (`AuthStatus`). */
export const AUTH_EVENT = "auth://state";

/**
 * Langue choisie transmise à Rust au démarrage puis à chaque changement
 * (`ui_set_lang`, ENF-I18N-001) : les boîtes natives la suivent. Un échec
 * n'est pas avalé (console de la webview, rejet propagé).
 */
export function syncLang(ctx: Ctx): () => void {
  return select(ctx.store, (s) => s.lang, (lang) => {
    ctx.api("ui_set_lang", { lang }).catch((e: unknown) => {
      console.error(e);
      throw e;
    });
  });
}

export async function syncNotices(ctx: Ctx, outlet: HTMLElement): Promise<void> {
  const pending: AppNotice[] = [];
  let synced = false;
  ctx.events.on<AppNotice>(NOTICE_EVENT, (notice) => {
    if (synced) ctx.store.set((s) => ({ ...s, notices: applyNotice(s.notices, notice) }));
    else pending.push(notice);
  });
  await ctx.events.registered();
  try {
    const active = await ctx.api("notice_list", {});
    ctx.store.set((s) => ({ ...s, notices: pending.reduce(applyNotice, active) }));
    synced = true;
  } catch (e: unknown) {
    if (!(e instanceof IpcError)) throw e;
    ctx.store.set((s) => ({ ...s, notices: pending.reduce(applyNotice, s.notices) }));
    synced = true;
    errorView(outlet, { error: e.appError, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
  }
}
