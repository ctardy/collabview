// Assistant de démarrage (08 §2, EXF-AUTH-008) : guide de création du
// client OAuth en 7 étapes, dans l'ordre de la spécification ; le lien
// vers la console passe par `open_external` (EXF-IPC-005) ; le fichier du
// client s'importe par le sélecteur natif (`auth_import_client_file`, le
// secret ne traverse jamais l'IPC) ; le statut « Testing » est demandé à
// l'utilisateur (EXF-AUTH-012) ; puis la connexion, ouverte par Rust dans
// le navigateur du système. La langue se choisit dans la barre supérieure.
import { Disposer, type Component } from "../component";
import { loadAuth, loadSettings, setAuth } from "../data";
import type { AuthStatus } from "../ipc/generated/AuthStatus";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { selectMany } from "../store";
import { el } from "../ui/dom";
import { errorView } from "../ui/errorView";
import { actionStatus, bindZone, button, run, screenParts } from "./common";

/** Étapes du guide, dans l'ordre (EXF-AUTH-008). */
export const SETUP_STEPS = 7;

export function setupScreen(ctx: Ctx): Component<RouteProps> {
  return (parent) => {
    const s = screenParts(parent, ctx, "screen.setup.title", "setup");
    const { d, root } = s;
    const status = actionStatus(ctx, d);
    const intro = el("p");
    const steps = el("ol", { className: "steps" });
    const login = el("div");
    root.append(intro, steps, status.el, login);

    const authCall = (cmd: "auth_start_login" | "auth_cancel_login"): void =>
      run(
        ctx.api(cmd, {}).then(
          (a) => {
            setAuth(ctx, a);
            status.clear();
          },
          (e: unknown) => {
            status.fail(e);
            return loadAuth(ctx);
          },
        ),
      );
    const openLink = (link: "cloud_console_guide" | "google_authorize"): void =>
      run(ctx.api("open_external", { link }).catch((e: unknown) => status.fail(e)));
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

    // Étapes : reconstruites à chaque changement de langue ou de
    // paramètres (identifiant du client, case « Testing »).
    let stepsD = new Disposer();
    d.add(() => stepsD.dispose());
    d.add(
      selectMany(ctx.store, (st) => [st.lang, st.settings], () => {
        stepsD.dispose();
        stepsD = new Disposer();
        intro.textContent = ctx.t("setup.intro");
        const settings = ctx.store.get().settings.data;
        const items: HTMLElement[] = [];
        for (let n = 1; n <= SETUP_STEPS; n += 1) {
          const li = el("li", { attrs: { "data-step": String(n) } }, [
            el("p", { className: "step__text", text: ctx.t(`setup.step.${n}`) }),
          ]);
          if (n === 1) li.append(button(ctx, stepsD, "setup.openConsole", () => openLink("cloud_console_guide")));
          if (n === 6) {
            li.append(button(ctx, stepsD, "settings.client.import", importClient));
            if (settings !== null && settings.client_id !== "") {
              li.append(el("p", { className: "hint", text: ctx.t("setup.clientId", { id: settings.client_id }) }));
            }
          }
          if (n === 7) {
            const box = el("input", { attrs: { type: "checkbox", id: "setup-testing" } });
            box.checked = settings?.testing_project ?? false;
            box.disabled = settings === null;
            stepsD.listen(box, "change", () =>
              run(
                ctx.api("settings_save", { testing_project: box.checked }).then(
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
              ),
            );
            li.append(
              el("div", { className: "checkbox" }, [
                box,
                el("label", { text: ctx.t("settings.testing"), attrs: { for: "setup-testing" } }),
              ]),
            );
          }
          items.push(li);
        }
        steps.replaceChildren(...items);
      }),
    );

    bindZone(ctx, login, d, "auth", {
      labelKey: "setup.login",
      emptyKey: "setup.login",
      isEmpty: () => false,
      onRetry: () => run(loadAuth(ctx)),
      render: (a: AuthStatus, zd) => {
        const out: Node[] = [
          el("h2", { text: ctx.t("setup.login") }),
          el("p", { className: "login-state", text: ctx.t(`setup.state.${a.state}`) }),
        ];
        if (a.login_error !== null) {
          const host = el("div");
          const v = errorView(host, { error: a.login_error, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
          zd.add(() => v.dispose());
          out.push(host);
        }
        for (const w of a.warnings) {
          out.push(el("p", { className: "warning", text: ctx.t(`error.${w}`), attrs: { "data-warning": w } }));
        }
        if (a.login_pending) {
          out.push(
            el("p", { text: ctx.t("setup.pending") }),
            button(ctx, zd, "setup.reopen", () => openLink("google_authorize")),
            button(ctx, zd, "setup.cancel", () => authCall("auth_cancel_login")),
          );
        } else if (a.state === "disconnected" || a.state === "reauth_required") {
          out.push(button(ctx, zd, "setup.connect", () => authCall("auth_start_login"), "primary"));
        } else if (a.state === "vault_unavailable") {
          out.push(button(ctx, zd, "auth.recheck", () => run(loadAuth(ctx))));
        } else if (a.state === "connected") {
          if (a.account_email !== null) out.push(el("p", { text: ctx.t("setup.account", { email: a.account_email }) }));
          out.push(el("a", { text: ctx.t("setup.toDashboard"), attrs: { href: "#/" } }));
        }
        return out;
      },
    });

    run(loadAuth(ctx));
    run(loadSettings(ctx));
    return s.mounted();
  };
}
