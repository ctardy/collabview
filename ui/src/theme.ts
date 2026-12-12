// Thèmes clair et sombre (ENF-THM-001) : le système par défaut, modifiable.
export type ThemeChoice = "system" | "light" | "dark";
export type Theme = "light" | "dark";

export const DARK_QUERY = "(prefers-color-scheme: dark)";

/** Thème effectif d'un choix. */
export function resolveTheme(choice: ThemeChoice, systemDark: boolean): Theme {
  if (choice === "system") return systemDark ? "dark" : "light";
  return choice;
}

/**
 * Applique le thème à `root` (`data-theme`) et suit le système quand le
 * choix est `system`. Rend la fonction de retrait de l'écouteur.
 */
export function applyTheme(root: HTMLElement, choice: ThemeChoice, media: MediaQueryList): () => void {
  const apply = (): void => {
    root.dataset["theme"] = resolveTheme(choice, media.matches);
  };
  apply();
  if (choice !== "system") return () => {};
  media.addEventListener("change", apply);
  return () => media.removeEventListener("change", apply);
}
