# 12 — Tests et qualité

## 1. Pyramide

| Niveau | Cible | Outils | Où |
|---|---|---|---|
| Unitaires + propriétés | `collabview-core` : machines à états, coûts, rendu des prompts, normalisation des chemins, attente exponentielle, analyse de `SHA256SUMS.txt` | `cargo test`, `proptest` | dans chaque crate |
| Contrat | `collabview-colab` contre le faux Colab validé par le contrat épinglé ; `collabview-auth` contre un faux serveur OAuth | `collabview-testkit` | `crates/*/tests` |
| Intégration | `collabview-engine` + adaptateurs réels (SQLite fichier temporaire, faux Colab, faux coffre) ; scénarios de panne de [10](10-resilience-observabilite.md) | `tokio::test`, horloge simulée | `tests/` |
| Interface | Composants TS, rendu des quatre états, i18n | `vitest` | `ui/` |
| Bout en bout | Artefact **« release instrumenté »** (ENF-TST-010) + faux Colab : parcours principal, arrêt d'urgence, reprise après plantage, accessibilité | WebDriver (`tauri-driver`), axe-core | `tests/e2e` |
| Manuel contre le vrai Colab | Procédure documentée (§4) | — | `docs/manual-test.md` |

Limite connue : `tauri-driver` ne fonctionne pas sous macOS (pas de pilote WebDriver pour WKWebView) ; l'e2e tourne sous Windows et Linux, et macOS est couvert par une liste de contrôle manuelle. **À VÉRIFIER (jalon 1)** sur la version de Tauri utilisée.

Couverture par OS (objection B-07) :

| Catégorie | Windows | Linux | macOS |
|---|---|---|---|
| Unitaires, propriétés, contrat, intégration | CI | CI | CI (`main`, tags) |
| Coffre réel entre deux processus (ENF-AUTH-005) | CI | CI | CI (`main`, tags) |
| e2e, accessibilité automatisée, performance de l'interface | CI | CI | **manuel** : `docs/manual-macos.md` à chaque jalon qui livre un écran (ENF-TST-009) |
| Test contre le vrai Colab | manuel | manuel | manuel |

## 2. Règles

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-TST-001 | DOIT | Tout correctif de bug commence par un test qui échoue (rouge) et le fait passer. | [revue] Revue : le commit du test précède ou accompagne le correctif ; le test échoue sur le commit parent. | 1 |
| ENF-TST-002 | DOIT | Chaque critère d'acceptation commence par son **type** entre crochets : `[test]`, `[ci]`, `[revue]`, `[consigné]` ou `[mesure]` (objection B-08). Une exigence `[test]` a au moins un test dont le nom contient son identifiant en minuscules (ex. `exf_rtm_003_*`). Une exigence `[ci]` est liée au job qui la vérifie par un commentaire `# req: <ID>` dans le workflow. Les exigences `[revue]`, `[consigné]` et `[mesure]` pointent vers un fichier de preuve dans `docs/evidence/<ID>.md`. Une preuve partielle (test `partial_<domaine>_<n°>_*`, fichier `docs/evidence/<ID>.partial.md`) est affichée comme telle dans la matrice et ne compte pas comme preuve (décision du 2026-12-11, étendue aux fichiers de preuve au jalon 5, lot D). Les jalons livrés sont listés dans le fichier versionné `docs/milestones.toml`. | [ci] Script CI : il produit la matrice exigence → preuve et échoue si une exigence `DOIT` d'un jalon listé dans `milestones.toml` n'a pas de preuve de son type, ou si un critère n'a pas de type. | 1 |
| ENF-TST-003 | DOIT | Aucun test ne dépend du réseau externe, de l'heure réelle (horloge simulée) ni de l'ordre d'exécution. | [ci] Exécution en ordre aléatoire 3 fois en CI nocturne ; garde réseau (ENF-COL-011). | 1 |
| ENF-TST-004 | DOIT | Les tests n'écrivent jamais dans les vrais dossiers de l'utilisateur. Les dossiers de données et de configuration sont injectés par paramètre de construction (pas de variable d'environnement lue en production). Le coffre, la confirmation native et les autres doublures de test ne sont disponibles que sous la fonctionnalité Cargo `test-fakes`, **absente des builds `release`** ; il n'existe aucune variable d'environnement de contournement (cohérent avec ENF-AUTH-002, objection B-09). | [test] Test qui échoue si un chemin réel est utilisé ; job CI qui construit le binaire `release` et vérifie avec `cargo tree -e features` que `test-fakes` n'est pas activée. | 1 |
| ENF-TST-005 | DEVRAIT | Couverture de lignes mesurée (`cargo llvm-cov`) : `collabview-core` ≥ 90 %, `collabview-engine` ≥ 80 %, ensemble ≥ 70 % ; baisse > 1 point bloquante. Décision du 2026-12-11 : couverture mesurée et publiée dès le jalon 1 ; les seuils deviennent bloquants (DOIT) au jalon 7 (13 §6). | [ci] Job CI. | 7 |
| ENF-TST-006 | DOIT | Tests de propriétés pour : transitions d'état, calcul de coût, rendu et échappement des prompts, normalisation des chemins d'artefacts, analyse de l'URL de retour OAuth, attente exponentielle. | [ci] Présence et exécution en CI (chaque cible ajoutée au jalon de sa fonction). | 1 |
| ENF-TST-007 | PEUT | Fuzzing (`cargo fuzz`) des analyseurs : URL de retour OAuth, `SHA256SUMS.txt`, manifeste d'artefacts, réponses Colab. | [ci] Cibles présentes, 10 min par cible en CI nocturne. | 7 |
| ENF-TST-010 | DOIT | **Artefact « release instrumenté »** (passe 2, R-1 du challenger B) : profil `release` (mêmes optimisations) **avec** la fonctionnalité `test-fakes`. Il peut viser le faux Colab (hôte `127.0.0.1` seulement, garde ENF-COL-011) et simuler les confirmations natives. Il sert à l'e2e et à toutes les mesures `[mesure]` de [11](11-performance.md). Il porte un nom distinct (`*-instrumented`), n'est **jamais** publié, et un bandeau permanent « build de test » s'affiche dans sa fenêtre. Le binaire publié est couvert par la vérification `cargo tree -e features` (ENF-TST-004) et par le test de fumée manuel de §4. Doublures injectées (décision du 2026-12-11) : options `--test-colab-url`, `--test-oauth-url` et `--test-vault`, **les trois ensemble** (URL sur `127.0.0.1` seulement). Lancé sans aucune d'elles, l'artefact démarre **sans aucun service réseau ni coffre** (jamais le vrai Google, le vrai Colab ni le vrai coffre) ; avec une partie seulement, il refuse de démarrer. Le démarrage sans service réseau est implémenté et testé au lot 2b-2. | [ci] Le workflow de release échoue si un fichier `*-instrumented*` ou un binaire dont la chaîne de fonctionnalités contient `test-fakes` figure parmi les assets ; l'e2e de la CI utilise l'artefact instrumenté. | 2 |
| ENF-TST-009 | DOIT | Une liste de contrôle manuelle macOS (parcours principal, clavier, VoiceOver, thèmes, zoom à 200 %) est exécutée et consignée à chaque jalon qui livre ou modifie un écran, et pas seulement à la release. **Reportée tant que la cible est Windows seul ([00](00-index.md) §9, décision du 2026-12-11)** : elle ne bloque pas la livraison des jalons tant que macOS n'est pas une cible. | [consigné] Compte rendu daté par jalon dans `docs/evidence/` (reporté, voir l'exigence). | 2 |
| ENF-TST-008 | DOIT | Tests de panne : chaque ligne de [10](10-resilience-observabilite.md) §1 a un test d'intégration ou e2e. | [ci] Matrice ENF-TST-002 (chaque test ajouté au jalon de sa fonction). | 1 |

Convention de ENF-TST-008 (lot 1d, 2026-12-11), vérifiée par `cargo xtask check-failure-tests` (job `repo-checks`) : une ligne de [10](10-resilience-observabilite.md) §1 est couverte par une fonction de test (`#[test]`, `#[tokio::test]`, attribut éventuellement écrit sur plusieurs lignes ; un test `#[ignore]`, même conditionnel, ne compte pas) dont le nom contient son identifiant en minuscules (`enf_res_002_*`), placée dans un test d'intégration (`crates/<crate>/tests/`) ou de bout en bout (`tests/`) ; un test unitaire de `src/` ne compte pas. La ligne n'est exigée qu'une fois son jalon listé dans `docs/milestones.toml`.

**Coupures de la WebSocket du noyau** (ajout v0.6, constaté le 2026-12-11 (CONNAISSANCES) ; 04 §3.1 et §8) : on ne sait pas encore si le code d'un `execute_request` suivi d'une coupure a tourné (**À CONFIRMER, diagnostic n°6**). Tant que ce n'est pas tranché, tout test d'une exécution de contrôle sur le faux runtime (lancement, annulation : EXF-COL-007, EXF-RUN-015, EXF-RUN-005) couvre une coupure après l'envoi dans **les deux** variantes : code exécuté, et code non exécuté. Il vérifie dans les deux cas : aucun renvoi par la passerelle (`OutcomeUnknown`, 02 §4), un seul processus lancé, et l'issue lue dans les fichiers. Après le diagnostic n°6, la variante démentie par l'essai peut être retirée, avec la référence de l'essai.

## 3. Qualité du code et CI

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-QUA-001 | DOIT | `cargo fmt --check` et `clippy --all-targets -- -D warnings` (avec les lints de ENF-ERR-001) sans erreur. | [ci] Job CI bloquant. | 1 |
| ENF-QUA-002 | DOIT | TypeScript en mode `strict`, `tsc --noEmit` sans erreur ; lint de sécurité ENF-UIS-003. | [ci] Job CI bloquant. | 2 |
| ENF-QUA-003 | DOIT | **Cible actuelle : Windows seul** (décision du 2026-12-11, [00](00-index.md) §9). CI sur `windows-latest` à chaque push : build, tests, lints. `cargo deny`, `cargo audit` et les contrôles du dépôt, indépendants du système cible, tournent sur `ubuntu-22.04`. Quand Linux et macOS seront réintroduits : `ubuntu-22.04` à chaque push, `macos-latest` sur `main` et les tags tant que le dépôt est privé (ENF-QUA-006), et un échec macOS sur `main` bloque le tag suivant (objection B-07). | [ci] Configuration du workflow ; le workflow de release vérifie que le dernier job macOS de `main` est vert. | 1 |
| ENF-QUA-004 | DEVRAIT | Version minimale de Rust (MSRV) déclarée dans `Cargo.toml` (`rust-version`) et testée en CI. DEVRAIT jusqu'au jalon 7, exigée (DOIT) avant la 1.0 (13 §6), décision du 2026-12-11. | [ci] Job CI MSRV. | 7 |
| ENF-QUA-005 | DOIT | `#![forbid(unsafe_code)]` dans toutes les crates sauf justification écrite (ADR). | [test] Test : recherche de `unsafe` hors liste. | 1 |
| ENF-QUA-006 | DEVRAIT | Coût des minutes CI suivi : les jobs macOS d'un dépôt privé sont facturés plus cher que Linux selon la grille GitHub (à confirmer sur la page de facturation) ; macOS limité aux pushes sur `main` et aux tags tant que le dépôt est privé. | [ci] Configuration du workflow. | 7 |

## 4. Test manuel contre le vrai Colab

Procédure écrite dans `docs/manual-test.md`, exécutée à chaque jalon à partir du 2 et avant chaque release, coût limité (runtime CPU sauf étape GPU explicite). **Quota d'attribution** (constaté le 2026-12-11 (CONNAISSANCES), `NO_RUNTIMES` après 3 créations en 3 min, Q22) : une seule création par séance de test. Les étapes suivantes réutilisent la machine déjà ouverte, et tout outil de test doit pouvoir travailler sur un runtime **existant**. L'étape 4 (GPU) se fait dans une séance distincte.

1. `doctor` complet, abonnement et types affichés identiques à la console Colab.
2. Création d'un runtime CPU (taux par défaut 0,08 CU/h, non vérifié, 06 §3), état `ready`, jeton court rafraîchi après ~50 min (test long, une fois par release).
3. Run « hello » : sortie en direct, artefact de 100 Mio téléchargé, empreinte vérifiée.
4. Run GPU (type le moins cher éligible) : `nvidia-smi` en sortie.
5. Annulation d'un run ; arrêt d'urgence ; vérification dans la console Colab que plus aucun runtime n'est actif.
6. Résultat consigné (date, version, réponses brutes anonymisées utiles au faux Colab).
7. **Test de fumée du binaire publié** (et non de l'artefact instrumenté), installé depuis les assets de la release sur chaque OS : démarrage, assistant, connexion, `doctor`, création puis arrêt d'un runtime CPU. Il est exécuté à chaque release, avant de marquer la release « Latest ».

## 5. Definition of Done (par exigence ou correctif)

- Test(s) rouge(s) puis vert(s), nommés par l'identifiant de l'exigence.
- Code sans erreur avalée, sans `unwrap` non justifié ; mode dégradé explicite.
- Journaux structurés aux frontières, avec corrélation.
- Cas limites (entrées invalides, pannes réseau, délais, concurrence) couverts.
- Documentation à jour (spécification, guide utilisateur fr/en, CHANGELOG).
- CI verte sur les trois OS.
- Relecture : conformité (conventions, cohérence code/tests/doc) et réfutation (cas limites) sans objection ouverte.
