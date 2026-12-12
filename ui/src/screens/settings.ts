// Paramètres (08 §2, jalon 2) : compte (état, e-mail affiché mais jamais
// journalisé, scopes, échéance de la connexion EXF-AUTH-012 et 017),
// client OAuth (import du fichier par le sélecteur natif, seul chemin,
// ENF-SEC-008), projet « Testing » (seule clé enregistrable au jalon 2 :
// `settings_save`, écriture atomique EXF-CFG-005), garde-fous et taux en
// lecture (source du taux, EXF-CST-001), surcharges d'environnement.
// Jalon 4 : données locales (tailles EXF-DAT-025, sauvegardes, export et
// suppression EXF-DAT-024 ; sélecteur et confirmations natifs ouverts par
// Rust, l'interface n'envoie aucun chemin).
import type { Component } from "../component";
import { loadAuth, loadDataStatus, loadSettings, setAuth } from "../data";
import { formatBytes, formatDateTime, formatNumber } from "../i18n/format";
import type { AuthStatus } from "../ipc/generated/AuthStatus";
import type { DataStatusView } from "../ipc/generated/DataStatusView";
import type { Settings } from "../ipc/generated/Settings";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { sourceText } from "../ui/cost";
import { el } from "../ui/dom";
import { actionStatus, bindZone, button, failUnlessDeclined, pair, run, screenParts } from "./common";

/** Échéance de la connexion (EXF-AUTH-017) : date et provenance, ou
 * « inconnue » (aucun arrêt préventif programmé). */
export function expiryText(ctx: Ctx, a: AuthStatus): string {
  if (a.testing_expiry === null) return ctx.t("settings.expiry.unknown");
  return ctx.t("settings.expiry.known", {
    when: formatDateTime(new Date(a.testing_expiry.at), ctx.store.get().lang),
    source: ctx.t(`settings.expiry.source.${a.testing_expiry.source}`),
  });
}

/** Contenu de la zone « Données locales » : intégrité, tailles, sauvegardes. */
function dataStatusNodes(ctx: Ctx, st: DataStatusView): Node[] {
  const lang = ctx.store.get().lang;
  const out: Node[] = [
    el("h2", { text: ctx.t("settings.data") }),
    el("dl", {}, pair(ctx.t("settings.data.integrity"), ctx.t(`settings.data.integrity.${st.integrity}`))),
  ];
  if (st.read_only) out.push(el("p", { className: "warning", text: ctx.t("settings.data.readOnly") }));
  const sizes = st.sizes;
  out.push(
    sizes === null
      ? el("p", { text: ctx.t("settings.data.sizes.none") })
      : el("dl", { className: "data-sizes" }, [
          ...pair(ctx.t("settings.data.main"), formatBytes(sizes.main_bytes, lang)),
          ...pair(ctx.t("settings.data.outputs"), formatBytes(sizes.outputs_bytes, lang)),
          ...pair(ctx.t("settings.data.backupsSize"), formatBytes(sizes.backups_bytes, lang)),
        ]),
    el("h3", { text: ctx.t("settings.data.backups") }),
    st.backups.length === 0
      ? el("p", { text: ctx.t("settings.data.backups.none") })
      : el(
          "ul",
          { className: "backups" },
          st.backups.map((b) =>
            el("li", {
              text: ctx.t("settings.data.backup", {
                when: formatDateTime(new Date(b.taken_at), lang),
                kind: ctx.t(`settings.data.backup.kind.${b.kind}`),
              }),
              attrs: { "data-backup": b.file_name },
            }),
          ),
        ),
  );
  return out;
}

export function settingsScreen(ctx: Ctx): Component<RouteProps> {
  return (parent) => {
    const s = screenParts(parent, ctx, "screen.settings.title", "settings");
    const { d, root } = s;
    const account = el("div");
    const config = el("div");
    const data = el("div");
    const status = actionStatus(ctx, d);
    const dataStatus = actionStatus(ctx, d);
    const dataActions = el("div", { className: "data-actions" }, [
      button(ctx, d, "settings.data.export", () => exportData()),
      button(ctx, d, "settings.data.deleteAll", () => deleteAll()),
    ]);
    root.append(account, status.el, config, data, dataActions, dataStatus.el);

    // Sélecteur fermé sans choix : rien n'est écrit, rien n'est affiché.
    const exportData = (): void => {
      dataStatus.clear();
      run(
        ctx.api("data_export", {}).then(
          (out) => {
            const x = out.exported;
            if (x === null) return;
            const lang = ctx.store.get().lang;
            const rows = Object.values(x.rows).reduce((a, n) => a + n, 0);
            dataStatus.ok("settings.data.export.done", {
              dir: x.dir_name,
              rows: formatNumber(rows, lang),
              prompts: formatNumber(x.prompt_files, lang),
              size: formatBytes(x.bytes, lang),
            });
          },
          (e: unknown) => failUnlessDeclined(dataStatus, e),
        ),
      );
    };
    // Réussite : Rust affiche le compte rendu dans une boîte native puis
    // ferme l'application.
    const deleteAll = (): void => {
      dataStatus.clear();
      run(
        ctx.api("data_delete_all", {}).then(
          (out) => {
            const lang = ctx.store.get().lang;
            dataStatus.ok("data.deleted.message", {
              removed: formatNumber(out.removed.length, lang),
              failed: formatNumber(out.failed.length, lang),
            });
          },
          (e: unknown) => failUnlessDeclined(dataStatus, e),
        ),
      );
    };

    const logout = (): void =>
      run(
        ctx.api("auth_logout", {}).then(
          (a) => {
            setAuth(ctx, a);
            status.ok("settings.logout.done");
          },
          (e: unknown) => status.fail(e),
        ),
      );
    const importClient = (): void =>
      run(
        ctx.api("auth_import_client_file", {}).then(
          (out) => {
            setAuth(ctx, out.status);
            status.ok(out.outcome === "imported" ? "settings.client.imported" : "settings.client.cancelled");
            return loadSettings(ctx);
          },
          (e: unknown) => status.fail(e),
        ),
      );
    const saveTesting = (value: boolean): void =>
      run(
        ctx.api("settings_save", { testing_project: value }).then(
          (saved) => {
            ctx.store.set((st) => ({ ...st, settings: { loading: false, data: saved, error: null } }));
            status.ok("settings.saved");
            return loadAuth(ctx);
          },
          (e: unknown) => {
            status.fail(e);
            return loadSettings(ctx);
          },
        ),
      );

    bindZone(ctx, account, d, "auth", {
      labelKey: "settings.account",
      emptyKey: "settings.account.empty",
      isEmpty: () => false,
      onRetry: () => run(loadAuth(ctx)),
      render: (a, zd) => {
        const rows = [
          ...pair(ctx.t("settings.state"), ctx.t(`auth.state.${a.state}`)),
          ...pair(ctx.t("settings.email"), a.account_email ?? ctx.t("settings.unknownAfterRestart")),
          ...pair(
            ctx.t("settings.scopes"),
            a.scopes === null ? ctx.t("settings.unknownAfterRestart") : a.scopes.join(ctx.t("list.separator")),
          ),
          ...pair(ctx.t("settings.expiry"), expiryText(ctx, a)),
        ];
        const out: Node[] = [el("h2", { text: ctx.t("settings.account") }), el("dl", {}, rows)];
        for (const w of a.warnings) {
          out.push(el("p", { className: "warning", text: ctx.t(`error.${w}`), attrs: { "data-warning": w } }));
          if (w === "REVOKE_FAILED") {
            out.push(
              button(ctx, zd, "settings.permissions", () =>
                run(ctx.api("open_external", { link: "google_permissions" }).catch((e: unknown) => status.fail(e))),
              ),
            );
          }
        }
        if (a.state === "connected") out.push(button(ctx, zd, "settings.logout", logout));
        else if (a.state === "vault_unavailable") out.push(button(ctx, zd, "auth.recheck", () => run(loadAuth(ctx))));
        else out.push(el("a", { text: ctx.t("settings.toSetup"), attrs: { href: "#/setup" } }));
        return out;
      },
    });

    bindZone(ctx, config, d, "settings", {
      labelKey: "settings.config",
      emptyKey: "settings.config.empty",
      isEmpty: () => false,
      onRetry: () => run(loadSettings(ctx)),
      render: (c: Settings, zd) => {
        const lang = ctx.store.get().lang;
        const testing = el("input", { attrs: { type: "checkbox", id: "testing-project" } });
        testing.checked = c.testing_project;
        zd.listen(testing, "change", () => saveTesting(testing.checked));
        const rates = el(
          "ul",
          { className: "rates" },
          c.rates.map((r) =>
            el("li", {
              text: ctx.t("settings.rate", {
                accelerator: r.accelerator,
                value: formatNumber(r.cu_per_hour, lang),
                source: sourceText(ctx, r.source),
              }),
              attrs: { "data-accelerator": r.accelerator },
            }),
          ),
        );
        const out: Node[] = [
          el("h2", { text: ctx.t("settings.client") }),
          el("dl", {}, [
            ...pair(ctx.t("settings.clientId"), c.client_id === "" ? ctx.t("settings.clientId.none") : c.client_id),
            ...pair(ctx.t("settings.oauthScopes"), ctx.t(`settings.oauthScopes.${c.scopes}`)),
          ]),
          button(ctx, zd, "settings.client.import", importClient),
          el("div", { className: "checkbox" }, [
            testing,
            el("label", { text: ctx.t("settings.testing"), attrs: { for: "testing-project" } }),
          ]),
          el("p", { className: "hint", text: ctx.t("settings.testing.hint") }),
          el("h2", { text: ctx.t("settings.guards") }),
          el("dl", {}, [
            ...pair(ctx.t("settings.guards.daily"), ctx.t("cost.cu", { value: formatNumber(c.daily_cap_cu, lang) })),
            ...pair(ctx.t("settings.guards.session"), ctx.t("cost.cu", { value: formatNumber(c.session_cap_cu, lang) })),
            ...pair(
              ctx.t("settings.guards.idle"),
              ctx.t("settings.minutes", { value: formatNumber(c.idle_timeout_min, lang) }),
            ),
          ]),
          el("h2", { text: ctx.t("settings.rates") }),
          rates,
        ];
        if (c.env_overrides.length > 0) {
          out.push(
            el("p", {
              className: "warning",
              text: ctx.t("settings.envOverrides", { keys: c.env_overrides.join(ctx.t("list.separator")) }),
            }),
          );
        }
        return out;
      },
    });

    bindZone(ctx, data, d, "dataStatus", {
      labelKey: "settings.data",
      emptyKey: "settings.data.empty",
      isEmpty: () => false,
      onRetry: () => run(loadDataStatus(ctx)),
      render: (st) => dataStatusNodes(ctx, st),
    });

    run(loadAuth(ctx));
    run(loadSettings(ctx));
    run(loadDataStatus(ctx));
    return s.mounted();
  };
}
