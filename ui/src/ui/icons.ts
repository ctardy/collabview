// Icônes textuelles des états (ENF-ACC-004 : jamais la couleur seule ;
// l'icône double toujours un texte, et elle est masquée aux lecteurs
// d'écran par `aria-hidden`).
export type Tone = "ok" | "info" | "warn" | "error";

export const TONE_ICON: Readonly<Record<Tone, string>> = {
  ok: "✔",
  info: "ℹ",
  warn: "⚠",
  error: "✖",
};
