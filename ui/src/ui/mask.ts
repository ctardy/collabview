// Masquage du détail brut d'une erreur avant affichage (EXF-UI-007) :
// identifiant interne du compte (`gaiaID=<chiffres>`, EXF-COL-001) et
// hôtes de runtime `*.colab.dev`, avec leur URL (ENF-SEC-001). Rust masque
// déjà à la source ; l'interface ne fait pas confiance au détail reçu.

// Casse ignorée : défense en profondeur (sur-masquage sans risque).
const GAIA_ID = /(gaiaID=)\d+/gi;
/** URL dont l'hôte finit par `colab.dev`, ou hôte nu. */
const COLAB_DEV = /(?:[a-z][a-z0-9+.-]*:\/\/)?(?:[a-z0-9_-]+\.)*colab\.dev(?::\d+)?(?:\/[^\s"'<>]*)?/gi;

/** `text` masqué ; `masked` est le remplaçant traduit (`<masqué>`). */
export function maskDetail(text: string, masked: string): string {
  return text.replace(GAIA_ID, (_m, prefix: string) => `${prefix}${masked}`).replace(COLAB_DEV, masked);
}
