// Construction de l'interface (ADR-002) et tests de composants (12 §1).
// Sortie compatible avec la CSP stricte (ENF-UIS-001) : aucun script ni
// style en ligne, aucune ressource convertie en `data:` (sauf images,
// admises par `img-src`), pas de polyfill injecté.
import { defineConfig } from "vitest/config";

export default defineConfig({
  base: "./",
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    sourcemap: false,
  },
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts", "scripts/**/*.test.ts"],
    restoreMocks: true,
    // La feuille de style est lue telle quelle par les tests de thème
    // (ENF-THM-001) ; sans traitement CSS, Vitest la remplace par du vide.
    css: { include: [/styles\/app\.css/] },
  },
});
