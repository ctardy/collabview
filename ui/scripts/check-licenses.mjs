// Licences des paquets npm (ENF-SUP-004, ENF-OSS-010) : même liste blanche
// que `deny.toml` côté Rust ; toute licence absente ou hors liste échoue.
// Source : `package-lock.json` (champ `license` de chaque paquet verrouillé,
// y compris les paquets optionnels des autres plateformes).
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

/** Miroir de `[licenses] allow` de `deny.toml`. */
export const ALLOWED = new Set([
  "MIT",
  "Apache-2.0",
  "Apache-2.0 WITH LLVM-exception",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",
  "Unicode-3.0",
  "Zlib",
]);

/**
 * Exceptions limitées à un paquet (et non ajout à la liste blanche).
 * lightningcss (MPL-2.0, copyleft au niveau du fichier) : minifieur CSS de
 * Vite, outil de construction seulement (dépendance de développement),
 * aucun de ses fichiers n'est livré dans l'interface. Comme option-ext côté
 * Rust : à revoir avec le choix de licence (Q5).
 */
export const EXCEPTIONS = [{ pattern: /^lightningcss(-[a-z0-9-]+)?$/, license: "MPL-2.0", devOnly: true }];

/** Vrai si l'expression SPDX simple (`A`, `A OR B`, `(A OR B)`, `A AND B`) est admise. */
export function licenseAllowed(expr, allowed) {
  const e = expr.trim().replace(/^\((.*)\)$/, "$1");
  if (e.includes(" OR ")) return e.split(" OR ").some((x) => licenseAllowed(x, allowed));
  if (e.includes(" AND ")) return e.split(" AND ").every((x) => licenseAllowed(x, allowed));
  return allowed.has(e);
}

/** Violations du verrou : `{ name, license, reason }`. */
export function checkLock(lock) {
  const out = [];
  for (const [path, pkg] of Object.entries(lock.packages ?? {})) {
    if (path === "") continue;
    const name = path.replace(/^.*node_modules\//, "");
    const license = pkg.license;
    if (typeof license !== "string" || license.trim() === "") {
      out.push({ name, license: "(absente)", reason: "licence absente du verrou" });
      continue;
    }
    if (licenseAllowed(license, ALLOWED)) continue;
    const ex = EXCEPTIONS.find((x) => x.pattern.test(name) && x.license === license);
    if (ex !== undefined && (!ex.devOnly || pkg.dev === true)) continue;
    out.push({ name, license, reason: ex === undefined ? "licence hors liste" : "exception réservée au développement" });
  }
  return out;
}

if (process.argv[1] !== undefined && fileURLToPath(import.meta.url) === process.argv[1]) {
  const lock = JSON.parse(readFileSync(new URL("../package-lock.json", import.meta.url), "utf8"));
  const violations = checkLock(lock);
  for (const v of violations) console.error(`${v.name} : ${v.license} (${v.reason})`);
  if (violations.length > 0) {
    console.error(`check-licenses : ${violations.length} paquet(s) refusé(s)`);
    process.exit(1);
  }
  console.log(`check-licenses : ${Object.keys(lock.packages).length - 1} paquets conformes`);
}
