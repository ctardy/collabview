# Passe 2 — Réponses de clôture

Date : 2026-12-11. Rapports traités : `passe-2-challenger-A.md` et `passe-2-challenger-B.md`. Il n'y aura pas de relecture complète : le coordinateur vérifiera le diff.

Bilan : **13 points corrigés** (6 du challenger A, 7 du challenger B), **2 décisions du porteur du projet complétées** sans être tranchées (Q7 / B-01, Q17 / B-19). Aucun rejet.

Contrôles après correction :
- **Identifiants** : 306 au total, dont 1 retiré (ENF-SEC-004). Aucun doublon, aucune référence pendante, aucun critère sans type, aucune ligne sans niveau ou jalon valide.
- **Contenu personnel** sur les fichiers publiables de `specs/` (hors `revues/`), avec les motifs ancrés d'ENF-OSS-001 plus une recherche de noms propres et de mots du cas personnel : une seule correspondance trouvée, l'exemple `/home/…` du critère d'ENF-OSS-001 lui-même. Il a été reformulé, et une relance ne trouve plus rien.

## Challenger A

| ID | Statut | Changement |
|---|---|---|
| R-1 | corrigée | **06 §2** : le rejeu du `POST` n'a lieu que si `maintenant − requested_at < creation_timeout_min`, et seulement après avoir revérifié le plafond journalier, EXF-RTM-007 et une confirmation « type cher » de moins de `creation_timeout_min`. Sinon : `runtimes.list` et `get` seulement, aucun `POST`. Citation MCP ajoutée (« repeating the identical call waits for it instead of creating another », vérifiée par le challenger A le 2026-12-11). **EXF-RTM-003** réécrite, avec les tests (d) « `requested` vieux de 3 jours, runtime absent → zéro `create` » et (e) « plafond atteint → zéro `create` ». |
| R-2 | corrigée | **03 §3.2** : arc `failed → starting` (rattachement par la réconciliation) ajouté, et arc `requested → starting` étendu au rattachement. **06 §5** renvoie à ces arcs. **EXF-DAT-005** : critère précisé (arcs de rattachement acceptés, `stopped → starting` refusé). |
| R-3 | corrigée | **ENF-SEC-008** étendue : toute modification par `settings_save` qui affaiblit un garde-fou ou change la confiance (`guards.*` à la hausse, retrait de `expensive_accelerators`, baisse ou suppression de `rates.*`, `oauth.client_id`, `updates.enabled`) passe par une confirmation native qui affiche l'ancienne et la nouvelle valeur. Tests : vider `expensive_accelerators` → dialogue, refus → configuration inchangée ; baisser un plafond → aucun dialogue. |
| R-4 | corrigée | **EXF-DAT-008** (nouvelle) : identifiant d'installation de 8 caractères, stocké dans `installation-id` hors des bases et des sauvegardes, donc inchangé après une restauration. **EXF-DAT-001** : forme `cv-<installation>-<ulid>` (38 caractères). **EXF-RTM-009** réécrite : seuls les runtimes de cette installation sont reclassés `app` ; ceux d'une autre installation restent `discovered`. Ligne de réconciliation alignée (06 §5). |
| R-5 | corrigée | **EXF-RTM-010** (nouvelle) : lors d'un reclassement, lecture unique de `collabview/runs/*/status.json`, par exception explicite à **EXF-RTM-022**. Si un run est en cours, l'arrêt à l'inactivité est suspendu et remplacé par un bandeau et un arrêt confirmé nativement ; les plafonds de coût restent actifs. |
| R-6 | corrigée | **ENF-CNC-006** : `collabview-cli stop-all` est autorisée même quand l'application tient le verrou. C'est la voie d'arrêt d'urgence si l'application est figée ; elle est idempotente et passe par des transactions courtes. Nouveau test (d). **09 §2** : surface 10 « canal local entre instances ». **ENF-SEC-009** (nouvelle) : seul le message « premier plan » est accepté, les arguments sont ignorés et journalisés. |

## Challenger B

| ID | Statut | Changement |
|---|---|---|
| R-1 | corrigée | **ENF-TST-010** (nouvelle) : artefact « release instrumenté » (profil `release` avec `test-fakes`), avec un nom distinct, un bandeau « build de test », et jamais publié. Le workflow de release échoue si un tel fichier figure parmi les assets. L'e2e (12 §1) et les mesures (11 §1) portent sur cet artefact ; les tailles de paquet se mesurent sur les artefacts publiés. **ENF-COL-011** : critère couvrant chaque type de build. **12 §4 étape 7** : test de fumée manuel du binaire publié, avant de marquer la release « Latest ». |
| B-11 | corrigée | **EXF-DAT-027** (nouvelle) : version, migrations, `DB_TOO_NEW` et `quick_check` propres à `outputs.sqlite3` ; en cas de corruption, le fichier est recréé et les runs passent `output_lost`. **EXF-DAT-028** (nouvelle) : table `pending_output_purge` alimentée dans la même transaction que la suppression, purge en tâche de fond, reprise et balayage des orphelins au démarrage ; test d'un plantage entre les deux étapes. |
| B-14 | corrigée | Valeurs des paramètres du `setup` dans `project.setup_params_json`, saisies dans un formulaire généré sur la fiche du projet. L'empreinte de ces valeurs (`params_sha256`) fait partie de la clé de `setup_status`. **EXF-RUN-002** réécrite, avec les tests (d) `model_repo` modifié sans nouvelle version → nouvelle exécution, et (f) paramètre requis vide → refus. 07 §2 et 14 §2 alignés. |
| R-2 | corrigée | **03 §4** : `ON DELETE CASCADE` sur `setup_status.run_id` et `setup_status.runtime_id`. **EXF-RUN-002** : au redémarrage, une ligne `running` prend l'état de son run. Tests (g) et (h). |
| R-3 | corrigée | **03 §4** : colonnes `output_purged` et `output_lost` ajoutées à `run`. |
| R-4 | corrigée | **EXF-ART-003** : l'exemple de chemin de lecteur est neutralisé (chaîne construite par le test). **ENF-OSS-001** : motifs ancrés écrits explicitement (`https:/` exclu), fichier d'exceptions `oss-scan-exceptions.txt` justifié ligne par ligne, tests du script. L'exemple `/home/…` du critère a aussi été neutralisé, après avoir été détecté par le contrôle. |
| R-5 | corrigée | **ADR-009** : « Alternatives écartées » réécrites (client du projet écarté pour les jalons 0 à 6 seulement, obligatoire pour la 1.0 publique dans la décision proposée). Tableau 05 §2 : A « jalons 0 à 6, proposé », B « proposé comme obligatoire avant la 1.0 publique ». |

## Décisions du porteur du projet (complétées, non tranchées)

| ID | Statut | Changement |
|---|---|---|
| Q7 / B-01 | décision du porteur du projet | **05 §2** : conduite à tenir si Google refuse la vérification ou la rend trop coûteuse. Quatre options, aucune choisie : public technique avec le modèle A et révision du cahier §1 et §6 ; client non vérifié (avertissement, plafond d'utilisateurs, quota partagé) ; report de la 1.0 publique ; renoncement à la publication grand public. Q7 (00 §7) y renvoie. |
| Q17 / B-19 | décision du porteur du projet | **00 §8** : ajout de l'**option B « socle strict »**, alignée sur le cahier §8. 30 exigences déplacées (liste et raison par groupe) ; jalon 1 : 98 → 68 ; total de DOIT inchangé (293) ; combinée à l'option A : 286 DOIT et un jalon 1 de 68 exigences, dont 66 DOIT. Le risque est écrit. Le constat est écrit honnêtement : la passe 1 a fait passer le jalon 1 de 89 à 96 et le total de 250 à 287 DOIT, puis la clôture de la passe 2 à 98 et 293. |

## Décisions du porteur du projet (2026-12-11)

| Question | Décision | Application dans la spec |
|---|---|---|
| Q4 | Nom `collabview` ; la description dit « … for Google Colab ». | Crates `collabview-*`, binaire `collabview-cli`, runtimes `cv-<installation>-<ulid>` (38 caractères, conforme à la règle de l'API), variables `COLLABVIEW_*`, service du coffre `collabview`. Le dossier `colab-dashboard/` n'est pas renommé. |
| Q7 | Échelonnement : client de l'utilisateur pour les jalons 0 à 6, client du projet vérifié par Google exigé avant la 1.0 publique. | ADR-009 et 05 §2 « décidé » ; EXF-AUTH-016 et 13 §6. Reste ouvert : la conduite si Google refuse. |
| Q12 | Exécution détachée, sous réserve de l'essai EXF-VAL-008. | ADR-008 « décidé (conditionnel) », avec la conduite en cas d'échec de l'essai (retour au choix). |
| Q13 | Types de prompts `code` / `text` + exécuteur / `setup`. | 07 §2. |
| Q17 | Découpage du périmètre v1 : options A et B appliquées ensemble. | 00 §8 et §5 : jalon 1 de 68 exigences dont 66 DOIT ; 286 DOIT au total. |

## Nouvelles exigences de cette clôture

EXF-DAT-008, EXF-DAT-027, EXF-DAT-028, EXF-RTM-010, ENF-SEC-009, ENF-TST-010. Aucune renumérotation.
