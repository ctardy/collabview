// Traductions (ENF-I18N-001) : clés uniquement, catalogues fr et en.
// Clé absente ou paramètre manquant : exception (aucun texte inventé) ;
// la complétude des catalogues est vérifiée par les tests.
import en from "./en.json";
import fr from "./fr.json";

export type Lang = "fr" | "en";
export const LANGS: readonly Lang[] = ["fr", "en"];

export const CATALOGS: Readonly<Record<Lang, Readonly<Record<string, string>>>> = { fr, en };

/** Locale `Intl` de chaque langue (ENF-I18N-002). */
export const LOCALES: Readonly<Record<Lang, string>> = { fr: "fr-FR", en: "en-US" };

export class MissingTranslation extends Error {
  constructor(lang: Lang, key: string) {
    super(`traduction absente : ${lang}/${key}`);
    this.name = "MissingTranslation";
  }
}

/**
 * Langue du système (ENF-I18N-001) : première langue préférée en `fr` ou
 * `en`. Aucune des deux : anglais (choix proposé, la spécification ne
 * traite pas ce cas).
 */
export function detectLang(preferred: readonly string[]): Lang {
  for (const tag of preferred) {
    const base = tag.toLowerCase().split("-")[0];
    if (base === "fr" || base === "en") return base;
  }
  return "en";
}

export type Params = Readonly<Record<string, string>>;

/** Texte d'une clé, paramètres `{nom}` remplacés. */
export function translate(lang: Lang, key: string, params: Params = {}): string {
  const text = CATALOGS[lang][key];
  if (text === undefined) throw new MissingTranslation(lang, key);
  return text.replace(/\{(\w+)\}/g, (_, name: string) => {
    const value = params[name];
    if (value === undefined) throw new Error(`paramètre {${name}} manquant pour ${key}`);
    return value;
  });
}

/** Vrai si la clé existe dans la langue. */
export function hasKey(lang: Lang, key: string): boolean {
  return CATALOGS[lang][key] !== undefined;
}
