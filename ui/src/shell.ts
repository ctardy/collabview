// Coque de l'interface : lien d'évitement, barre supérieure (nom,
// indicateurs permanents EXF-UI-001, navigation, préférences), bandeaux,
// zone principale, région `aria-live`.
import { Disposer } from "./component";
import { LANGS, type Lang } from "./i18n/i18n";
import type { Ctx } from "./state";
import { select, selectMany } from "./store";
import { applyTheme, type ThemeChoice } from "./theme";
import { formatDateTime } from "./i18n/format";
import type { AppState } from "./state";
import { mountHelp } from "./help";
import { mountTopbar } from "./topbar";
import { banners, type BannersProps } from "./ui/banners";
import { el } from "./ui/dom";
import { RUNTIME_EVENT } from "./emergency";
import type { RuntimeView } from "./ipc/generated/RuntimeView";

export interface Shell {
  /** Zone où le routeur monte les écrans. */
  outlet: HTMLElement;
  /** Région `aria-live` des annonces (ENF-ACC-003). */
  live: HTMLElement;
  dispose(): void;
}

const THEMES: readonly ThemeChoice[] = ["system", "light", "dark"];

/** Entrées de la navigation : chemin et clé du libellé. */
export const NAV: readonly { path: string; key: string }[] = [
  { path: "", key: "nav.home" },
  { path: "gpu", key: "nav.gpu" },
  { path: "runtimes", key: "nav.runtimes" },
  { path: "projects", key: "nav.projects" },
  { path: "runs", key: "nav.runs" },
  { path: "settings", key: "nav.settings" },
  { path: "diagnostic", key: "nav.diagnostic" },
  { path: "setup", key: "nav.setup" },
];

function isLang(v: string): v is Lang {
  return (LANGS as readonly string[]).includes(v);
}

function isTheme(v: string): v is ThemeChoice {
  return (THEMES as readonly string[]).includes(v);
}

/** Texte du bandeau d'échéance (EXF-AUTH-012), si Rust le demande. */
function expiryText(ctx: Ctx, s: AppState): string | undefined {
  const a = s.auth.data;
  if (a === null || !a.expiry_banner || a.testing_expiry === null) return undefined;
  return ctx.t("banner.authExpiry", { when: formatDateTime(new Date(a.testing_expiry.at), s.lang) });
}

export function mountShell(root: HTMLElement, ctx: Ctx, media: MediaQueryList): Shell {
  const d = new Disposer();
  const html = root.ownerDocument.documentElement;

  const skip = el("button", { className: "skip-link", attrs: { type: "button" } });
  const appName = el("span", { className: "topbar__name" });
  const status = el("div", { className: "topbar__indicators" });
  const links = NAV.map((n) => ({ ...n, a: el("a", { attrs: { href: `#/${n.path}`, "data-nav": n.path } }) }));
  const nav = el("nav", {}, [el("ul", { className: "nav" }, links.map((l) => el("li", {}, [l.a])))]);
  const langLabel = el("label", { attrs: { for: "pref-lang" } });
  const langSelect = el("select", { attrs: { id: "pref-lang" } });
  const themeLabel = el("label", { attrs: { for: "pref-theme" } });
  const themeSelect = el("select", { attrs: { id: "pref-theme" } });
  const prefs = el("div", { className: "prefs", attrs: { role: "group" } }, [
    langLabel,
    langSelect,
    themeLabel,
    themeSelect,
  ]);
  const header = el("header", { className: "topbar" }, [appName, status, nav, prefs]);
  const bannerZone = el("div", { attrs: { role: "region" } });
  const outlet = el("main", { attrs: { id: "main", tabindex: "-1" } });
  const live = el("div", { className: "visually-hidden", attrs: { "aria-live": "polite" } });
  root.replaceChildren(skip, header, bannerZone, outlet, live);

  d.listen(skip, "click", () => outlet.focus());
  d.listen(langSelect, "change", () => {
    const v = langSelect.value;
    if (!isLang(v)) throw new Error(`langue inconnue : ${v}`);
    ctx.store.set((s) => ({ ...s, lang: v }));
  });
  d.listen(themeSelect, "change", () => {
    const v = themeSelect.value;
    if (!isTheme(v)) throw new Error(`thème inconnu : ${v}`);
    ctx.store.set((s) => ({ ...s, theme: v }));
  });

  const bannerProps = (): BannersProps => {
    const s = ctx.store.get();
    const expiry = expiryText(ctx, s);
    return expiry === undefined
      ? { notices: s.notices, t: ctx.t, lang: s.lang }
      : { notices: s.notices, t: ctx.t, lang: s.lang, expiry };
  };
  const bannerView = banners(bannerZone, bannerProps());
  d.add(() => bannerView.dispose());
  const topbar = mountTopbar(status, ctx);
  d.add(() => topbar.dispose());
  // Aide `?` : raccourcis clavier (EXF-UI-010).
  const help = mountHelp(prefs, ctx);
  d.add(() => help.dispose());

  d.add(
    select(ctx.store, (s) => s.lang, (lang) => {
      html.lang = lang;
      skip.textContent = ctx.t("shell.skip");
      appName.textContent = ctx.t("app.name");
      nav.setAttribute("aria-label", ctx.t("shell.nav"));
      for (const l of links) l.a.textContent = ctx.t(l.key);
      prefs.setAttribute("aria-label", ctx.t("shell.preferences"));
      bannerZone.setAttribute("aria-label", ctx.t("shell.notices"));
      langLabel.textContent = ctx.t("pref.language");
      langSelect.replaceChildren(
        ...LANGS.map((l) => el("option", { text: ctx.t(`pref.language.${l}`), attrs: { value: l } })),
      );
      langSelect.value = lang;
      themeLabel.textContent = ctx.t("pref.theme");
      themeSelect.replaceChildren(
        ...THEMES.map((th) => el("option", { text: ctx.t(`pref.theme.${th}`), attrs: { value: th } })),
      );
      themeSelect.value = ctx.store.get().theme;
      bannerView.update(bannerProps());
    }),
  );
  let stopTheme = (): void => {};
  d.add(() => stopTheme());
  d.add(
    select(ctx.store, (s) => s.theme, (theme) => {
      stopTheme();
      stopTheme = applyTheme(html, theme, media);
      themeSelect.value = theme;
    }),
  );
  d.add(
    selectMany(ctx.store, (s) => [s.notices, s.auth], () => bannerView.update(bannerProps())),
  );

  // Annonces (ENF-ACC-003) : passage d'un runtime à `ready`. Seul un
  // changement d'état est annoncé : un runtime déjà prêt à sa première
  // publication (relu au démarrage) n'a rien de nouveau pour l'utilisateur.
  const lastState = new Map<string, string>();
  d.add(
    ctx.events.on<RuntimeView>(RUNTIME_EVENT, (v) => {
      const state = v.pilot?.state;
      if (state === undefined) return;
      const before = lastState.get(v.id);
      lastState.set(v.id, state);
      if (state === "ready" && before !== undefined && before !== "ready") {
        live.textContent = ctx.t("live.runtimeReady", { id: v.id });
      }
    }),
  );

  return {
    outlet,
    live,
    dispose: () => {
      d.dispose();
      root.replaceChildren();
    },
  };
}
