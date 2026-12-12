# Passe 1 — Réponses aux challengers

Date : 2026-12-11. Rapports traités : `passe-1-challenger-A.md` (19 objections) et `passe-1-challenger-B.md` (24 objections), lus en entier.

Bilan : **41 corrigées**, **0 rejetée**, **2 décisions du porteur du projet** (B-01, B-19).

Contrôle après correction (script sur les tableaux d'exigences) : 300 identifiants, aucun doublon, aucune référence pendante. Un identifiant est retiré (ENF-SEC-004), et les nouvelles exigences ont reçu de nouveaux identifiants, sans renumérotation.

Sources vérifiées pendant cette passe :
- docs.rs, page des fonctionnalités de `keyring` 4.2.0 : la fonctionnalité par défaut `v1` active les magasins Apple, Windows et zbus Secret Service. Ce fait confirme A-07.
- README public de colab-forge (https://github.com/stdevMac/colab-forge) : il sert de source des taux de CU recopiés dans 06 §3 (B-20).

## Challenger A

| ID | Gravité | Statut | Changement |
|---|---|---|---|
| A-01 | bloquante | corrigée | **06 §2** : reprise d'un `requested` par rejeu du même `POST` (même `requestId` et même `runtimeId`) ; un 404 de `get_runtime` ne suffit jamais pour conclure. Fondement : contrat de découverte (idempotence avec `requestId` ; `ALREADY_EXISTS` pour un `runtimeId` existant). La citation MCP « waits for it… » donnée par le challenger n'a pas été revérifiée et n'est pas utilisée. **EXF-RTM-003** réécrite (3 cas de test, dont « runtime visible 30 s plus tard ») ; **EXF-RTM-009** (nouvelle) : préfixe `cd-` reclassé en `app` ; **06 §5** : deux nouvelles lignes de réconciliation, **EXF-RTM-020** passée à 6 cas ; `operation_name` enregistré dès la réponse. |
| A-02 | majeure | corrigée | **04 §4** : seul un PUT en une seule requête est relancé ; un envoi par morceaux recommence au morceau 1. **EXF-COL-014** complétée ; **EXF-RUN-011** (nouvelle) : le lanceur vérifie le SHA-256 des entrées (`in.manifest.json`, 07 §3–4). Sémantique de `chunk = 1` ajoutée à **EXF-VAL-006** (Q18). |
| A-03 | majeure | corrigée | **04 §4** : ligne 404 réécrite ; **EXF-COL-006** (nouvelle) : un appel `GET /api/status` distingue un 404 du proxy d'un fichier absent ; **EXF-RUN-012** (nouvelle) : l'absence de `status.json` pendant 60 s est normale. Forme des 404 ajoutée à **EXF-VAL-006**. **ENF-COL-005** précise que le limiteur ne porte pas sur les requêtes au runtime. |
| A-04 | majeure | corrigée | **ENF-CNC-006** (nouvelle) : verrou d'instance unique partagé par l'application et la CLI, et refus des commandes CLI qui écrivent (code 3). **EXF-AUTH-011** réécrite : `delete_if_equals` ; port `SecretVault` complété (02 §2). |
| A-05 | majeure | corrigée | **ENF-SEC-004 retirée** ; **ENF-SEC-008** (nouvelle) : confirmations natives ouvertes par Rust (port `UserConfirm`). Les booléens de confirmation sont retirés de l'IPC (08 §4). Ligne E du STRIDE (09 §3) réécrite, avec le risque résiduel de `run_start` écrit. EXF-RTM-005, EXF-CST-002, ENF-PRIV-004, EXF-UPD-001 et EXF-DAT-024 renvoient à ENF-SEC-008. |
| A-06 | majeure | corrigée | **ENF-UIS-002** réécrite : aucune permission de plugin côté webview. **EXF-IPC-005** (nouvelle) : commandes Rust `pick_directory`, `reveal_artifact_dir` et `open_external` avec un énuméré fermé d'URL. EXF-PRJ-003, EXF-ART-005, EXF-AUTH-008 et EXF-AUTH-013 alignées. |
| A-07 | majeure | corrigée | **05 §6** et **ADR-007** : `keyring` 4.x, `default-features = false`, un magasin explicite par OS, garde `compile_error!`. **ENF-AUTH-005** (nouvelle) : test de persistance entre deux processus sur chaque OS. Choix `keyring` ou `keyring-core` : Q21 (jalon 1, sans effet sur le contrat). |
| A-08 | majeure | corrigée | **ENF-AUTH-006** (nouvelle) : `spawn_blocking` et délai de 30 s → `VAULT_LOCKED`. **ENF-CNC-005** étendue au coffre, avec un test sur un coffre qui bloque. Commentaire ajouté sur le port `SecretVault`. |
| A-09 | majeure | corrigée | **13 §2** : manifeste signé `release-manifest.json` (`product`, `version`, `channel`, fichiers) ; contrôle de la version **après** la signature (13 §4 étape 3). **EXF-UPD-007** (nouvelle) ; EXF-UPD-002 alignée. **ADR-004** : clé propre à l'application, distincte de celle de LockNote. |
| A-10 | mineure | corrigée | **ENF-LIV-011** : tableau non vide de clés publiques. **ENF-LIV-012** précisée. **ENF-LIV-013** (nouvelle) : procédure en cas de compromission, limite écrite. |
| A-11 | majeure | corrigée | **EXF-RUN-006** réécrite : la durée maximale est appliquée par le lanceur sur le runtime. 07 §4.1 et ADR-008 mis à jour. **ENF-COL-013** (nouvelle) : tests du vrai lanceur. |
| A-12 | majeure | corrigée | **EXF-RTM-009** (nouvelle, commune avec A-01) : reclassement par préfixe `cv-` (alors `cd-`, renommé avec Q4) après restauration ou suppression des données ; 03 §3.2 et 06 §5 mis à jour. |
| A-13 | majeure | corrigée | **09 §2** surface 9 et deux lignes ajoutées au STRIDE. **EXF-PRJ-007** (nouvelle) : validation du schéma, bornes, code montré et accord natif avant la première exécution. |
| A-14 | majeure | corrigée | **EXF-ART-003** réécrite : liste blanche de caractères, noms réservés, `C:x`, `\\?\`, UNC, `:`, points et espaces finaux, profondeur, collisions de casse ; test de propriétés sur les 3 OS. Liens symboliques ignorés par le lanceur (07 §4.1). |
| A-15 | mineure | corrigée | **EXF-ART-007** (nouvelle) : `Zone.Identifier` sous Windows, `com.apple.quarantine` sous macOS ; absence sous Linux écrite dans 09 §3. |
| A-16 | mineure | corrigée | **02 §2** : `async-trait` et `Arc<dyn Port>`, avec la justification. |
| A-17 | mineure | corrigée | Port `Clock` avec `monotonic()` (02 §2) ; **EXF-DAT-007** (nouvelle) : durées monotones, test d'un saut de −10 min. |
| A-18 | mineure | corrigée | **EXF-CST-020** (nouvelle) : file prioritaire hors limiteur pour les suppressions d'urgence et de garde-fou, test avec le seau vide. ENF-COL-005 renvoie à EXF-CST-020. |
| A-19 | mineure | corrigée | **EXF-VAL-007** complétée : activation MCP, scope exigé, effet sur le consentement, cible `runtime` ou `session`. |

## Challenger B

| ID | Gravité | Statut | Changement |
|---|---|---|---|
| B-01 | bloquante | **décision du porteur du projet** | La décision n'est pas tranchée. Ce qui a été écrit : **05 §2** nomme le conflit avec le cahier §1, §5 et §6, et pose la **PROPOSITION** échelonnée (client de l'utilisateur pour les jalons 0 à 6, puis client fourni par le projet et vérifié par Google avant la 1.0 grand public). **ADR-009** est au statut « proposé, en attente de décision ». **Q7** est rendue bloquante pour la 1.0, avec **EXF-AUTH-016** (nouvelle) : aucune 1.0 publique avant la décision. **EXF-AUTH-015** (nouvelle) : 3 personnes non techniques, 20 min. L'étape « s'ajouter comme utilisateur test » est ajoutée au parcours (**EXF-AUTH-008**, 08 §2). |
| B-02 | majeure | corrigée | Personas (**01 §2 bis**, 08 §1). **EXF-RUN-013** (nouvelle) : formulaire de lancement généré depuis `params_schema`. **EXF-UI-007** (nouvelle) : message générique par classe d'erreur, détail brut repliable ; 04 §4 `FAILED_PRECONDITION` aligné. |
| B-03 | majeure | corrigée | **EXF-CST-002** réécrite : création possible sans taux, après confirmation native ; coût « inconnu » ; plafonds non applicables, annoncés ; l'arrêt à l'inactivité s'applique. Le CPU a désormais un taux source (0,08 CU/h, non vérifié, 06 §3), et 12 §4 est aligné. |
| B-04 | majeure | corrigée | **03 §4** : `rate_cu_per_hour` nullable, `requested_at` nullable pour `discovered`, `first_seen_at` ajoutée, contrainte `CHECK`. **06 §3** : coût des `discovered` compté comme un minimum, et règle des plafonds avec un coût partiel. |
| B-05 | majeure | corrigée | **08 §1 bis** : store, routeur par hash, `mount/dispose`, dialogues. Commande `run_output_unsubscribe` ajoutée ; **EXF-IPC-006** et **EXF-UI-008** (test de fuite sur 100 navigations) nouvelles. |
| B-06 | majeure | corrigée | **ENF-SUP-004** réécrite : `happy-dom`, `axe-core` injecté par WebDriver, e2e piloté depuis Rust (`fantoccini`), scripts maison pour le lint de texte et les licences npm. |
| B-07 | majeure | corrigée | **12 §1** : matrice de couverture par OS. **ENF-TST-009** (nouvelle) : liste de contrôle manuelle macOS à chaque jalon qui livre un écran. **ENF-QUA-003** réécrite pour lever la contradiction avec ENF-QUA-006. |
| B-08 | majeure | corrigée (variante) | Le type est écrit en **préfixe du critère** (`[test]`, `[ci]`, `[revue]`, `[consigné]`, `[mesure]`) plutôt que dans une nouvelle colonne : le résultat est aussi lisible par un script, sans changer la forme de 15 tableaux. Les 299 critères actifs sont typés (00 §2). **ENF-TST-002** réécrite : preuve par type et fichier `docs/milestones.toml`. Colonne « Niv. » ajoutée aux lignes ENF-RES. Tous les critères vagues (« Test. », « Tests. », « Test e2e. ») ont été remplacés par l'observable attendu. |
| B-09 | majeure | corrigée | **ENF-TST-004** réécrite : doublures sous la fonctionnalité Cargo `test-fakes`, absente des builds `release` (vérifiée en CI), sans variable d'environnement de contournement. 05 §6 et ADR-007 alignés. |
| B-10 | majeure | corrigée | **04 §8** réécrit : faux runtime (table de processus simulée, signaux simulés), contrat Jupyter observé épinglé, faux OAuth, couverture du plan B. **ENF-COL-012** et **ENF-COL-013** nouvelles. |
| B-11 | majeure | corrigée | **EXF-DAT-026** (nouvelle) : sorties dans `outputs.sqlite3`, hors des sauvegardes. **EXF-DAT-025** (nouvelle) : plafond global de 2 Gio et tailles affichées. **EXF-DAT-023** réécrite : sauvegarde en tâche de fond après le premier rendu. **ENF-RES-006** : `quick_check` en tâche de fond avec un budget. |
| B-12 | majeure | corrigée | **ENF-PERF-005** et **EXF-RUN-008** : « sans perte jusqu'au plafond ». **EXF-RUN-014** (nouvelle) : sémantique des offsets et marqueur `gap`. |
| B-13 | majeure | corrigée | **11 §1** : budgets provisoires, protocole écrit (runner, 5 répétitions, médiane, tolérance de 10 %, processus comptés, cas macOS « non mesuré »). **ENF-PERF-011** (nouvelle) : mesure au jalon 1 et budgets par format. **ENF-PERF-003** et **ENF-PERF-008** : AppImage et `collabview-cli` comptés, référence de débit définie (mêmes corps base64). |
| B-14 | majeure | corrigée | **07 §2** : le `setup` est un run (sortie, délai, annulation, activité). Table **`setup_status`** (03 §4). **EXF-RUN-002** réécrite avec la règle de réexécution par version. 14 §2 aligné. |
| B-15 | majeure | corrigée | **EXF-PRJ-006** réécrite : aucun chemin, aucun `output_dir` ni `ProjectFile` dans l'archive ; type de paramètre `files` (07 §2) ; test qui vérifie l'absence de chemin. 14 §2 aligné. |
| B-16 | majeure | corrigée | **EXF-CST-018** (nouvelle) : arrêt préventif 30 min avant l'expiration du jeton de rafraîchissement. **EXF-CST-019** (nouvelle) : avertissement et confirmation si la fin estimée dépasse cette expiration. **EXF-AUTH-017** (nouvelle) et **EXF-VAL-013** (nouvelle) : lecture de la durée dans la réponse de jeton, à vérifier (Q19). |
| B-17 | majeure | corrigée | Même correction que A-04 : **ENF-CNC-006**. |
| B-18 | majeure | corrigée | **EXF-UI-010** (nouvelle) : `Ctrl+Alt+Maj+S` (`Cmd+Option+Maj+S`), inactif dans les champs de saisie, avec un test e2e. EXF-CST-014 y renvoie. |
| B-19 | majeure | **décision du porteur du projet** | Découpage **proposé, non appliqué** : **00 §8**, table de 20 exigences avec niveau ou jalon proposé et raison ; effet chiffré (jalon 1 : 96 → 92 ; 7 DOIT de moins). Question **Q17**. |
| B-20 | majeure | corrigée | **ENF-OSS-001** : le script ne porte que sur les chemins publiables (`publishable-paths.txt`) ; `CAHIER_DES_CHARGES.md`, `ANALYSE.md` et `specs/revues/` en sont exclus. Les taux de CU sont recopiés dans **06 §3** avec leur source publique et la mention « non vérifié » ; le renvoi à `ANALYSE.md` est supprimé. 13 et 15 n'utilisent plus de référence non publique (dépôt de releases non public, étude interne SignPath, mot « personnel »). Le prénom est retiré des specs publiables. Aucun document de cadrage n'a été modifié. |
| B-21 | mineure | corrigée | **01 §4 bis** : table des écarts avec le cahier (`../modeles/`, winget et Homebrew, client OAuth, crates). **ENF-LIV-022** (nouvelle, DEVRAIT). Délais 15 min et 10 min clarifiés (06 §2, configuration 02 §5). Configuration d'exemple exhaustive. **EXF-IPC-004** : pagination de toutes les commandes `*_list`. |
| B-22 | mineure | corrigée | **EXF-UI-009** (nouvelle) : recherche dans la sortie (commande `run_output_search`). **ENF-ACC-005** (nouvelle) : zoom à 200 % et reflow. **ENF-ACC-006** (nouvelle) : clavier et lecteur d'écran à chaque jalon. |
| B-23 | mineure | corrigée | Opt-in de mise à jour déplacé au jalon 7 (**ENF-LIV-024** nouvelle, 08 §2). **EXF-UI-001** : plafond affiché à partir du jalon 3. Confirmation « sensible » vérifiée côté Rust (ENF-SEC-008, ENF-PRIV-004). Arc `pending → uploading` corrigé et arc `pending → interrupted` ajouté (03 §3.3). |
| B-24 | mineure | corrigée | Hypothèses gardées comme telles, à vérifier au jalon 7 (Q20). **ENF-LIV-023** (nouvelle) : signature ad hoc sous macOS. **ENF-LIV-006** : `libfuse2` ajouté, guide testé sur des installations neuves. |

## Nouveaux points ouverts (00-index §7)

- **Q17** : découpage du périmètre v1 (B-19), décision du porteur du projet.
- **Q18** : sémantique de `chunk = 1` et forme des 404 à travers le proxy (A-02, A-03).
- **Q19** : durée de validité du jeton de rafraîchissement lisible dans la réponse de jeton (B-16).
- **Q20** : Gatekeeper sur macOS 15 et `libfuse2` pour l'AppImage (B-24).
- **Q21** : `keyring` ou `keyring-core` (A-07).
- **Q7** est désormais bloquante pour la 1.0 (B-01).
- **Q4** porte aussi sur le préfixe réservé des runtimes (décidé le 2026-12-11 : `cv-`).
