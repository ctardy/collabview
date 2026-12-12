// Affichage d'une erreur (02 §4, 08 §1 point 3, EXF-UI-003, EXF-UI-007) :
// message générique traduit d'abord, propre à la classe de l'erreur (code,
// raison connue, ou `kind` à défaut), puis code et identifiant de
// corrélation copiables, puis le détail brut **masqué** dans une zone
// repliable ; « réessayer » si `retryable`. Tout le texte passe par
// `textContent` (ENF-UIS-003).
import type { Component } from "../component";
import { Disposer } from "../component";
import type { Params } from "../i18n/i18n";
import type { AppError } from "../ipc/generated/AppError";
import { el } from "./dom";
import { TONE_ICON } from "./icons";
import { maskDetail } from "./mask";

export interface Clipboard {
  writeText(text: string): Promise<void>;
}

export interface ErrorViewProps {
  error: AppError;
  t: (key: string, params?: Params) => string;
  /** Vrai si la clé de traduction existe. */
  has: (key: string) => boolean;
  clipboard: Clipboard;
  onRetry?: () => void;
}

/** Raison Google admise dans une clé (`NO_RUNTIMES`…). */
const REASON = /^[A-Z][A-Z0-9_]*$/;

/**
 * Clé du message générique (EXF-UI-007) : `error.<CODE>.<reason>` pour
 * une raison qui a son propre message (`NO_RUNTIMES`), sinon
 * `error.<CODE>`, sinon `error.kind.<kind>`. Jamais le texte distant.
 */
export function genericMessageKey(error: AppError, has: (key: string) => boolean): string {
  const reason = error.params["reason"];
  if (reason !== undefined && REASON.test(reason)) {
    const key = `${error.messageKey}.${reason}`;
    if (has(key)) return key;
  }
  if (has(error.messageKey)) return error.messageKey;
  return `error.kind.${error.kind}`;
}

/** Texte copié : code et identifiant de corrélation. */
export function copiedText(error: AppError): string {
  return error.correlationId === "" ? error.code : `${error.code} ${error.correlationId}`;
}

/** Paramètres du message générique (`{count}`…), masqués comme le détail
 * (EXF-UI-007). Un paramètre attendu par le texte et absent de l'erreur
 * lève une exception (`translate`), jamais un texte inventé. */
export function messageParams(error: AppError, masked: string): Params {
  return Object.fromEntries(Object.entries(error.params).map(([k, v]) => [k, maskDetail(v, masked)]));
}

export const errorView: Component<ErrorViewProps> = (parent, initial) => {
  const root = el("section", { className: "error-view", attrs: { role: "alert" } });
  parent.append(root);
  let disposer = new Disposer();

  const render = (props: ErrorViewProps): void => {
    disposer.dispose();
    disposer = new Disposer();
    const { error, t } = props;
    const status = el("p", { className: "error-view__status", attrs: { "aria-live": "polite" } });
    const copy = el("button", { text: t("error.action.copy"), attrs: { type: "button" } });
    disposer.listen(copy, "click", () => {
      props.clipboard.writeText(copiedText(error)).then(
        () => {
          status.textContent = t("error.action.copied");
        },
        () => {
          status.textContent = t("error.action.copyFailed");
        },
      );
    });
    const ids = el("dl", { className: "error-view__ids" }, [
      el("dt", { text: t("error.label.code") }),
      el("dd", {}, [el("code", { text: error.code })]),
    ]);
    if (error.correlationId !== "") {
      ids.append(
        el("dt", { text: t("error.label.correlation") }),
        el("dd", {}, [el("code", { text: error.correlationId })]),
      );
    }
    const actions = el("div", { className: "error-view__actions" }, [copy]);
    if (error.kind === "retryable" && props.onRetry !== undefined) {
      const onRetry = props.onRetry;
      const retry = el("button", { text: t("error.action.retry"), attrs: { type: "button" } });
      disposer.listen(retry, "click", () => onRetry());
      actions.append(retry);
    }
    const children: Node[] = [
      el("p", { className: "error-view__message" }, [
        el("span", { text: TONE_ICON.error, attrs: { "aria-hidden": "true" } }),
        el("span", { text: t(genericMessageKey(error, props.has), messageParams(error, t("error.masked"))) }),
      ]),
      ids,
      actions,
      status,
    ];
    const params = Object.entries(error.params);
    if (params.length > 0) {
      const list = el("dl");
      const masked = t("error.masked");
      for (const [name, value] of params) {
        list.append(el("dt", { text: name }), el("dd", { text: maskDetail(value, masked) }));
      }
      children.push(el("details", {}, [el("summary", { text: t("error.label.details") }), list]));
    }
    root.replaceChildren(...children);
  };

  render(initial);
  return {
    update: render,
    dispose: () => {
      disposer.dispose();
      root.remove();
    },
  };
};
