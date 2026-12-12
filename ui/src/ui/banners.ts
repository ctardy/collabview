// Bandeaux des modes dégradés (ENF-ERR-003) : empilés dans l'ordre
// d'apparition, présents tant que le mode est actif, icône et texte
// (ENF-ACC-004).
import type { Component } from "../component";
import { formatDateTime } from "../i18n/format";
import type { Lang, Params } from "../i18n/i18n";
import type { AppNotice } from "../ipc/generated/AppNotice";
import { el } from "./dom";
import { TONE_ICON } from "./icons";

export interface BannersProps {
  notices: readonly AppNotice[];
  t: (key: string, params?: Params) => string;
  /** Langue de l'interface : heures affichées en heure locale. */
  lang: Lang;
  /** Bandeau d'échéance de la connexion (EXF-AUTH-012), texte traduit,
   * affiché après les modes dégradés ; `undefined` : aucun. */
  expiry?: string;
}

/** Applique une annonce `app://notice` à la liste des modes actifs. */
export function applyNotice(list: readonly AppNotice[], notice: AppNotice): AppNotice[] {
  const others = list.filter((n) => n.code !== notice.code);
  if (!notice.active) return others;
  const existing = list.findIndex((n) => n.code === notice.code);
  if (existing === -1) return [...others, notice];
  const copy = [...list];
  copy[existing] = notice;
  return copy;
}

/** Paramètres d'heure (RFC 3339, UTC, côté IPC) affichés en heure locale. */
const TIME_PARAMS = ["next_attempt"] as const;

/** Paramètres du bandeau prêts à l'affichage : `next_attempt`
 * (ENF-RES-011) en date et heure locales. Une heure illisible lève une
 * `RangeError` explicite, jamais affichée telle quelle ; le composant met
 * alors ce bandeau seul en état d'erreur. */
export function displayParams(params: Params, lang: Lang): Params {
  const out: Record<string, string> = { ...params };
  for (const name of TIME_PARAMS) {
    const raw = params[name];
    if (raw === undefined) continue;
    const date = new Date(raw);
    if (Number.isNaN(date.getTime())) {
      throw new RangeError(`paramètre ${name} illisible : ${raw}`);
    }
    out[name] = formatDateTime(date, lang);
  }
  return out;
}

export const banners: Component<BannersProps> = (parent, initial) => {
  const root = el("div", { className: "banners" });
  parent.append(root);
  const render = (props: BannersProps): void => {
    const expiry =
      props.expiry === undefined
        ? []
        : [
            el("div", { className: "banner banner--warn", attrs: { role: "status", "data-code": "AUTH_EXPIRY" } }, [
              el("span", { className: "banner__icon", text: TONE_ICON.warn, attrs: { "aria-hidden": "true" } }),
              el("span", { className: "banner__text", text: props.expiry }),
            ]),
          ];
    root.replaceChildren(
      ...props.notices.map((n) => {
        // Texte du bandeau ; un paramètre illisible ou absent (ex.
        // `next_attempt`) met **ce** bandeau seul en état d'erreur explicite,
        // sans interrompre le montage ni les autres bandeaux.
        let text: string;
        let broken = false;
        try {
          text = props.t(n.messageKey, displayParams(n.params, props.lang));
        } catch (e) {
          console.error(e);
          broken = true;
          text = props.t("banner.unreadable", { code: n.code });
        }
        const tone = broken || n.level === "error" ? "error" : n.level === "warn" ? "warn" : "info";
        return el(
          "div",
          {
            className: `banner banner--${tone}`,
            attrs: {
              role: tone === "error" ? "alert" : "status",
              "data-code": n.code,
              ...(broken ? { "data-state": "unreadable" } : {}),
            },
          },
          [
            el("span", { className: "banner__icon", text: TONE_ICON[tone], attrs: { "aria-hidden": "true" } }),
            el("span", { className: "banner__text", text }),
          ],
        );
      }),
      ...expiry,
    );
  };
  render(initial);
  return { update: render, dispose: () => root.remove() };
};
