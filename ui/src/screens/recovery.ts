// Écran de récupération de la base (ENF-RES-006) : affiché à la place des
// fonctions qui dépendent de la base dès qu'une commande répond
// `DB_CORRUPT`, qu'un bandeau `DB_CORRUPT` est actif ou que `data_status`
// signale `recovery_needed`. Deux voies (`data_recover`) : restaurer la
// dernière sauvegarde, ou repartir d'une base vide (le fichier corrompu est
// conservé, renommé, par Rust). La confirmation est une boîte native
// ouverte par Rust ; un refus (`NOT_CONFIRMED`) n'est pas une erreur.
import type { Component } from "../component";
import { loadDataStatus } from "../data";
import { formatDateTime } from "../i18n/format";
import type { BackupView } from "../ipc/generated/BackupView";
import type { DataRecoverOutput } from "../ipc/generated/DataRecoverOutput";
import type { RecoveryActionView } from "../ipc/generated/RecoveryActionView";
import { IpcError } from "../ipc/ipc";
import { parseHash, type RouteProps } from "../router";
import type { AppState, Ctx } from "../state";
import { select } from "../store";
import { el } from "../ui/dom";
import { actionStatus, bindZone, button, failUnlessDeclined, run, screenParts } from "./common";

/** Route de l'écran de récupération. */
export const RECOVERY_PATH = "recovery";

/** Écrans encore accessibles pendant la récupération : celui-ci et le
 * Diagnostic (le message `DB_CORRUPT` y renvoie). */
const ALLOWED: ReadonlySet<string> = new Set([RECOVERY_PATH, "diagnostic"]);

/** Vrai si la base doit être récupérée avant tout autre usage. */
export function recoveryNeeded(s: AppState): boolean {
  return s.dbCorrupt || s.notices.some((n) => n.code === "DB_CORRUPT") || s.dataStatus.data?.recovery_needed === true;
}

/**
 * Redirige vers l'écran de récupération tant qu'elle est nécessaire : dès
 * que le besoin apparaît, et à chaque navigation vers un autre écran que
 * ceux d'`ALLOWED`. À enregistrer avant le démarrage du routeur. Rend la
 * fonction de retrait.
 */
export function guardRecovery(ctx: Ctx, win: Window): () => void {
  const enforce = (): void => {
    if (!recoveryNeeded(ctx.store.get())) return;
    if (!ALLOWED.has(parseHash(win.location.hash)[0] ?? "")) win.location.hash = `#/${RECOVERY_PATH}`;
  };
  const stop = select(ctx.store, recoveryNeeded, enforce);
  win.addEventListener("hashchange", enforce);
  return () => {
    stop();
    win.removeEventListener("hashchange", enforce);
  };
}

/** Sauvegarde la plus récente (par date, sans dépendre de l'ordre reçu). */
export function latestBackup(backups: readonly BackupView[]): BackupView | undefined {
  return backups.reduce<BackupView | undefined>((best, b) => (best === undefined || b.taken_at > best.taken_at ? b : best), undefined);
}

export function recoveryScreen(ctx: Ctx): Component<RouteProps> {
  return (parent) => {
    const s = screenParts(parent, ctx, "screen.recovery.title", RECOVERY_PATH);
    const { d, root } = s;
    const intro = el("p");
    const zone = el("div");
    const status = actionStatus(ctx, d);
    root.append(intro, zone, status.el);
    d.add(select(ctx.store, (st) => st.lang, () => (intro.textContent = ctx.t("recovery.intro"))));

    const recover = async (action: RecoveryActionView): Promise<void> => {
      status.clear();
      let out: DataRecoverOutput;
      try {
        out = await ctx.api("data_recover", { action });
      } catch (e: unknown) {
        failUnlessDeclined(status, e);
        return;
      }
      const recovered = out.status;
      ctx.store.set((st) => ({ ...st, dbCorrupt: false, dataStatus: { loading: false, data: recovered, error: null } }));
      // Bandeaux relus : celui de `DB_CORRUPT` ne doit plus être actif.
      try {
        const notices = await ctx.api("notice_list", {});
        ctx.store.set((st) => ({ ...st, notices }));
      } catch (e: unknown) {
        if (!(e instanceof IpcError)) throw e;
        status.fail(e);
        return;
      }
      window.location.hash = "#/";
    };

    bindZone(ctx, zone, d, "dataStatus", {
      labelKey: "recovery.zone",
      emptyKey: "recovery.zone.empty",
      isEmpty: () => false,
      onRetry: () => run(loadDataStatus(ctx)),
      render: (st, zd) => {
        const latest = latestBackup(st.backups);
        const restore = button(ctx, zd, "recovery.restore", () => run(recover("restore_latest")));
        const hint = el("p", {
          className: "hint",
          attrs: { id: "recovery-restore-hint" },
          text:
            latest === undefined
              ? ctx.t("recovery.restore.none")
              : ctx.t("recovery.restore.latest", {
                  when: formatDateTime(new Date(latest.taken_at), ctx.store.get().lang),
                  kind: ctx.t(`settings.data.backup.kind.${latest.kind}`),
                }),
        });
        restore.disabled = latest === undefined;
        restore.setAttribute("aria-describedby", "recovery-restore-hint");
        const startEmpty = button(ctx, zd, "recovery.startEmpty", () => run(recover("start_empty")));
        return [restore, hint, startEmpty];
      },
    });

    run(loadDataStatus(ctx));
    return s.mounted();
  };
}
