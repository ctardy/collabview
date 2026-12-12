# ADR-010 — Modèle d'isolation de Tauri : non activé en v1

Statut : **décidé** le 2026-12-12 : isolation **non activée** (option A). La spec conditionne l'isolation au respect des budgets ; ENF-PERF-002 (mémoire) est dépassé de 16 % avec elle. Exigence : ENF-UIS-005 (PEUT, [08](../08-interface-ux.md) §5). Jalon : 2.

## Contexte
ENF-UIS-005 demande d'activer le modèle d'isolation de Tauri « si compatible avec les budgets de performance », après mesure de l'impact sur ENF-PERF-001 (démarrage) et ENF-PERF-004 (latence IPC). L'exigence a été rétrogradée de DEVRAIT à PEUT ([00-index](../00-index.md) §8), car la CSP stricte (ENF-UIS-001) et l'absence de dépendance distante couvrent déjà l'essentiel.

**Fonctionnement** (documentation Tauri 2, page « Isolation Pattern », et sources de `tauri` 2.13.0 et `tauri-codegen` 2.8.0) :
- Configuration : `app.security.pattern = { "use": "isolation", "options": { "dir": "<dossier>" } }`, avec la fonctionnalité Cargo `isolation` de `tauri` et de `tauri-build`. Sans elle, tauri-build refuse la configuration.
- L'application d'isolation est une page à part (`index.html`, plus `index.js` qui pose `window.__TAURI_ISOLATION_HOOK__`). Elle est chargée dans un `<iframe>` caché, en bac à sable (`sandbox="allow-scripts"`), sur l'origine `http://isolation-<uuid>.localhost/`. Sous Windows, Tauri incorpore les scripts dans la page à la construction, donc un module ES n'y est pas chargé.
- Chaque `invoke` de la page part vers ce cadre (`postMessage`). Le crochet du cadre peut le contrôler ou le modifier. Le cadre le chiffre ensuite en AES-GCM, avec une clé tirée à chaque lancement, et le rend à la page, qui l'envoie au processus principal. Celui-ci refuse un message non chiffré.
- Tauri ajoute l'origine du cadre à `default-src` de la CSP servie avec la page. La CSP configurée n'est pas modifiée.

## Mesures (2026-12-12)
Le banc `crates/app/tests/startup_perf.rs` a tourné sans changement, avec la méthode de `docs/evidence/ENF-PERF-001.md` : artefact « release instrumenté », faux Colab (100 ms de latence) et faux OAuth sur 127.0.0.1, dossiers temporaires. Même poste que `docs/perf-budgets.md` §1 : VM VMware, i5-13600K, 14 processeurs logiques, Windows 11 26200, WebView2 et msedgedriver 159.0.4402.55, tauri-driver 2.2.0, rustc 1.100.0. Poste non isolé.

Deux binaires construits depuis le même arbre (HEAD `8c00c85`) :
- **A** : configuration actuelle, sans isolation (SHA-256 `d11bf0bb…d74a9025`) ;
- **B** : isolation activée, avec un crochet qui transmet le message sans le modifier (SHA-256 `f4202fe2…24c28364`).

Les séries de 5 lancements ont été alternées, B1, A1, B2, A2, de 06:53 à 07:28, soit **10 lancements par configuration**. Les médianes portent sur les 10.

| Mesure (médiane de 10) | A (sans) | B (avec) | Écart | Budget |
|---|---|---|---|---|
| ENF-PERF-001 : données locales affichées | 1 607 ms | 1 766 ms | **+159 ms (+10 %)** | 2 000 ms : tenu par les deux |
| ENF-PERF-001 : données distantes affichées | 1 794 ms | 1 953 ms | **+159 ms (+9 %)** | 4 000 ms : tenu par les deux |
| Début de navigation → données locales | 102 ms | 224 ms | **+122 ms** (min. B 172 > max. A 170) | — |
| Avant interface (journal : `run` → ligne « démarrage ») | 990 ms | 986 ms | ≈ 0 | — |
| ENF-PERF-004 : p95 `notice_list` | 2,3 ms | 3,8 ms | +1,5 ms | 50 ms : tenu |
| ENF-PERF-004 : p95 `settings_get` | 2,5 ms | 3,9 ms | +1,4 ms | 50 ms : tenu |
| ENF-PERF-004 : p95 `auth_status` | 2,1 ms | 3,6 ms | +1,5 ms | 50 ms : tenu |
| p95 le plus élevé sur 10 lancements (local) | 5,0 ms | 16,8 ms | lancement B2#3, lent sur toutes les phases | 50 ms |
| ENF-PERF-002 : arbre de processus, ensemble de travail, après 60 s | 351,2 Mio | 407,7 Mio | **+56,5 Mio (+16 %)** | 350 Mio (+10 % = 385) : **dépassé par B** |
| Arbre de processus, octets privés | 109,9 Mio | 136,1 Mio | +26,2 Mio | — |
| Processus de l'arbre | 8 | **9** | +1 processus de rendu | — |
| ENF-PERF-003 : `collabview-app.exe`, `release` sans `test-fakes` | 20 417 024 o | 20 508 672 o | +91 648 o | 20 Mio (20 971 520 o) : tenu par les deux |

Le 9e processus est un second processus de rendu WebView2 (`--type=renderer`, environ 45 Mio d'ensemble de travail). Le cadre d'isolation a une autre origine que la page, et WebView2 le rend dans un processus à part. Ce constat vient d'un lancement de chaque binaire, avec la liste des processus et de leur type.

Valeurs brutes par lancement : `docs/evidence/ENF-UIS-005.md` §3.

## Compatibilité constatée (binaire B, e2e sous tauri-driver)
- **IPC** : toutes les commandes passent par le cadre, y compris celles de l'interface et `plugin:event|listen`. L'origine émettrice est opaque (`null`), le message chiffré a la forme `{contentType, nonce, payload}` et le nonce fait 12 octets. Les réponses reviennent, et le banc a fait 10 démarrages complets avec les données affichées.
- **Capabilities** : une commande hors capabilities (`plugin:opener|open_url`) reste refusée.
- **CSP de la page** : elle tient. Un script en ligne injecté reste bloqué, et les appels ne provoquent aucune autre violation. Les e2e ENF-UIS-001, ENF-UIS-004 (navigation) et ENF-ACC-005 (reflow à 320 px et 200 %) passent sur B.
- **Défaut : le cadre d'isolation est visible.** Tauri le cache avec un `<style>` en ligne (`#__tauri_isolation__ { display: none !important }`). La CSP de la page (`style-src 'self'`, ENF-UIS-001) le bloque, et le cadre reste affiché en bas de page (`display: inline`, 304 × 154 px). Le corriger demanderait une règle de notre feuille de style qui dépend d'un identifiant interne de Tauri, ou un assouplissement de `style-src`, contraire à ENF-UIS-001.

## Décision
**Ne pas activer** le modèle d'isolation en v1. La configuration reste celle d'ENF-UIS-001 et d'ENF-UIS-002.

Justification :
1. ENF-PERF-001 et ENF-PERF-004, les deux mesures demandées, restent tenus, mais la marge du démarrage local passe de 393 à 234 ms (−40 %). Le surcoût de 120 ms environ est structurel : chargement du cadre et chiffrement à chaque appel. Il précède le jalon 4, qui ajoutera la base locale au premier écran.
2. **« Compatible avec les budgets de performance »** couvre aussi ENF-PERF-002. Sur ce poste, l'arbre WebView2 est déjà à la limite sans isolation (351,2 Mio pour 350 au bout de 60 s, interface vide de runs). L'isolation ajoute un processus de rendu et 56,5 Mio, ce qui dépasse la tolérance de 10 % dès 60 s.
3. Le gain de sécurité est faible tant que le crochet ne fait que transmettre. Les entrées sont déjà validées en Rust (EXF-IPC-001) et les commandes déjà bornées par les capabilities (ENF-UIS-002). La page n'exécute que du code embarqué, sous CSP stricte, sans dépendance distante (ENF-UIS-001, ENF-UIS-003, ENF-SUP-004).
4. L'activation impose un correctif hors contrat pour cacher le cadre (constat ci-dessus).

## Conséquences
- ENF-UIS-005 (PEUT) est satisfaite par sa preuve `[consigné]` : mesure et décision consignées. Rien ne change dans le code.
- **À revoir** si l'une des conditions change : budget ENF-PERF-002 fixé au jalon 7 avec une marge d'au moins 60 Mio ; besoin d'un crochet qui valide réellement les messages (par exemple un contrôle des chemins) ; mise à jour de Tauri qui cache le cadre sans style en ligne ; contenu distant ou tiers chargé dans la page.
- Pour réactiver : ajouter la fonctionnalité `isolation` à `tauri` et `tauri-build`, ainsi que `app.security.pattern` (dossier `ui/isolation`, deux fichiers, crochet `window.__TAURI_ISOLATION_HOOK__ = (payload) => payload;`). Il faut aussi cacher le cadre, ajouter la clé `pattern` au test `enf_uis_001_tauri_config_holds_exactly_the_specified_csp` et un e2e qui vérifie le passage par le cadre. Le banc doit être relancé et l'ADR révisé.

## Alternatives écartées
- **Activer avec un crochet qui transmet sans contrôler** : tout le coût mesuré, sans contrôle de plus que ceux déjà en place côté Rust.
- **Activer et assouplir `style-src`** (hachage ou `'unsafe-inline'`) pour cacher le cadre : contraire à ENF-UIS-001.
- **Activer et cacher le cadre par notre feuille de style** : techniquement possible sous la CSP actuelle, mais cela nous lie à un identifiant interne de Tauri et ne règle ni la mémoire ni le surcoût au démarrage.
