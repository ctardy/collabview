// État coloré : icône et texte, jamais la couleur seule (ENF-ACC-004).
import type { Component } from "../component";
import { el } from "./dom";
import { TONE_ICON, type Tone } from "./icons";

export interface StatusBadgeProps {
  tone: Tone;
  /** Texte déjà traduit. */
  label: string;
}

export const statusBadge: Component<StatusBadgeProps> = (parent, props) => {
  const icon = el("span", { className: "badge__icon", attrs: { "aria-hidden": "true" } });
  const label = el("span", { className: "badge__label" });
  const root = el("span", {}, [icon, label]);
  const render = (p: StatusBadgeProps): void => {
    root.className = `badge badge--${p.tone}`;
    icon.textContent = TONE_ICON[p.tone];
    label.textContent = p.label;
  };
  render(props);
  parent.append(root);
  return { update: render, dispose: () => root.remove() };
};
