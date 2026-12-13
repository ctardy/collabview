# Spécification — collabview

`collabview` : a desktop dashboard for Google Colab. Le nom du produit ne contient pas la marque « Colab » ; la description dit « … for Google Colab » (Q4, décidé le 2026-12-11).

Date : 2026-12-11. Version : **v0.6** (v0.5 + constats réels de l'étape 0, reportés dans 04, 07, ADR-008 et ici §6–7 ; seconde passe le 2026-12-11 dans 02, 03 §3.2, 06, 08, 09, 10, 12 et ici §5, §8). Statut : **projet de spécification**, à relire. Fait foi en amont : [`../CAHIER_DES_CHARGES.md`](../CAHIER_DES_CHARGES.md) (décisions §9, non rouvertes ici).

## 1. Sommaire

| Doc | Objet |
|---|---|
| [01-perimetre](01-perimetre.md) | Vision, acteurs, cas d'usage, v1 / v2 / hors périmètre |
| [02-architecture](02-architecture.md) | Couches hexagonales, crates, ports, concurrence, erreurs, configuration |
| [03-domaine-donnees](03-domaine-donnees.md) | Entités, invariants, machines à états, schéma SQLite, migrations, rétention |
| [04-integration-colab](04-integration-colab.md) | Contrat REST et Jupyter, erreurs, relances, transferts, faux Colab |
| [05-authentification-secrets](05-authentification-secrets.md) | Client OAuth, PKCE, repli manuel, rafraîchissement, révocation, coffre |
| [06-runtimes-couts](06-runtimes-couts.md) | Cycle de vie, estimation, garde-fous, réconciliation |
| [07-projets-prompts-execution](07-projets-prompts-execution.md) | Projets, prompts versionnés, exécution, sortie, artefacts |
| [08-interface-ux](08-interface-ux.md) | Design, écrans, accessibilité, i18n, contrat IPC, sécurité de l'interface |
| [09-securite](09-securite.md) | STRIDE, surfaces, données personnelles, chaîne d'approvisionnement |
| [10-resilience-observabilite](10-resilience-observabilite.md) | Modes de défaillance, journaux, `doctor`, métriques |
| [11-performance](11-performance.md) | Budgets chiffrés et stratégie |
| [12-tests-qualite](12-tests-qualite.md) | Pyramide, règles, CI, test manuel, Definition of Done |
| [13-livraison-mise-a-jour](13-livraison-mise-a-jour.md) | Paquets, signature, `SHA256SUMS` Ed25519, mise à jour, release |
| [14-recette-figurine](14-recette-figurine.md) | Premier cas réel (image → 3D), générique |
| [15-publication-open-source](15-publication-open-source.md) | Préparation à l'open source : rien de personnel, licence, fichiers, signature |
| [adr/](adr/) | ADR-001 à ADR-007 (décisions prises), ADR-009 (décidée le 2026-12-11), ADR-008 (décidée sous condition de l'essai EXF-VAL-008), ADR-010 (décidée le 2026-12-12 : isolation non activée), ADR-011 (décidée le 2026-12-13 : aucun budget de taille) |
| [revues/](revues/) | Rapports des challengers et réponses (`passe-1-reponses.md`) |

Découpage : un document par préoccupation, pour que chaque relecteur puisse contester un sujet sans lire le reste. Le document 15 est séparé de 13 parce que l'open source touche aussi l'authentification, la sécurité et la gouvernance.

## 2. Conventions

- **Identifiants** : `EXF-<DOMAINE>-NNN` (exigence fonctionnelle), `ENF-<DOMAINE>-NNN` (non fonctionnelle), `EXF-VAL-NNN` (vérification du jalon 0). Un identifiant n'est jamais réutilisé ; une exigence retirée est barrée, pas supprimée.
- **Niveaux** (RFC 2119) : **DOIT** (obligatoire pour livrer le jalon), **DEVRAIT** (attendu ; écart justifié par écrit), **PEUT** (optionnel).
- Chaque exigence porte un **critère d'acceptation** vérifiable et un **jalon** (0 à 7, cahier §8). Le critère commence par son **type** : `[test]` (test automatisé nommé par l'identifiant), `[ci]` (job ou étape de CI), `[revue]` (relecture), `[consigné]` (compte rendu dans `docs/evidence/`), `[mesure]` (banc ou mesure chiffrée). Voir ENF-TST-002.
- Une exigence retirée garde son identifiant et porte la mention « Retirée en passe N » avec sa remplaçante.
- **Fait sourcé** : vient du cahier des charges ou d'une documentation officielle citée. **Choix de conception** : décision de cette spécification, contestable. **À VÉRIFIER (jalon 0)** : inconnue, jamais comblée ; l'exigence concernée n'est pas implémentée avant sa levée.
- Noms de code (entités, états, crates) en anglais, identiques dans tous les documents ; texte en français.

## 3. Glossaire

| Terme | Définition |
|---|---|
| CU | Compute unit : unité de consommation Colab. Aucun solde ni taux n'est exposé par l'API (fait sourcé). |
| Runtime | Serveur Jupyter attribué par Colab (`runtimes/{runtime_id}`). Côté application : `RuntimeSession`. |
| Type de runtime | `RuntimeSpec` : `variant` (CPU/GPU/TPU), `accelerator` (ex. T4, "NONE"), `shape` (standard/highmem), `eligible`. |
| Origine | `app` (créé par cette installation) ou `discovered` (trouvé dans la liste, créé ailleurs ou par une autre installation). |
| Identifiant d'installation | 8 caractères propres à une installation, inclus dans le nom des runtimes `cv-<installation>-<ulid>` (EXF-DAT-008). |
| Artefact « release instrumenté » | Build `release` avec `test-fakes`, pour l'e2e et les mesures, jamais publié (ENF-TST-010). |
| Jeton court | `connectionInfo.token`, en-tête `X-Colab-Runtime-Proxy-Token`, ~1 h. |
| Run | Une exécution d'une version de prompt sur un runtime. |
| Prompt | Modèle paramétrable versionné, de type `code`, `text` ou `setup`. |
| Exécuteur | Prompt `code` d'un projet qui exécute les prompts `text`. |
| Artefact | Fichier produit par un run, récupéré et vérifié par SHA-256. |
| Garde-fou | Mécanisme de maîtrise des coûts : inactivité, plafonds, confirmation, arrêt d'urgence. |
| Réconciliation | Comparaison périodique des runtimes réels (API) et de la base locale. |
| Contrat épinglé | Copie versionnée des documents de découverte Colab (révision 20261210). |
| Faux Colab | Serveur de test qui imite l'API et le runtime (`collabview-testkit`). |
| Mode dégradé | Fonctionnement réduit, toujours annoncé (journal `WARN`, bandeau, `doctor`). |
| Recette | Archive de projet réutilisable (prompts, paramètres, liste de fichiers sans contenu). |

## 4. Jalons (cahier §8) et contenu

| J | Contenu | Documents principaux |
|---|---|---|
| 0 | Vérifications (§6) | 04, 05, 06 |
| 1 | Socle strict (§8, décidé le 2026-12-11) : espace de travail, CI, journaux, configuration, OAuth (connexion par la CLI), coffre, client Colab, faux Colab | 02, 04, 05, 09, 10, 12 |
| 2 | Lecture seule : abonnement, types, runtimes, coûts estimés, interface de base (IPC, sécurité de la webview, assistant de connexion), `doctor` | 06, 08, 10 |
| 3 | Pilotage : créer/arrêter, garde-fous, réconciliation | 06, 10 |
| 4 | Projets, prompts, base SQLite, historique | 03, 07 |
| 5 | Exécution, sortie en direct, artefacts | 07, 11 |
| 6 | Recette image → 3D | 14 |
| 7 | Durcissement, livraison, signature, mise à jour, 1.0 | 09, 13, 15 |

## 5. Traçabilité exigence → jalon → tests

La matrice détaillée n'est **pas** tenue à la main : un script CI la génère (ENF-TST-002). Il relie chaque identifiant à sa preuve selon le type du critère : test nommé par l'identifiant (`exf_rtm_003_*`), job CI annoté `# req: <ID>`, ou fichier `docs/evidence/<ID>.md`. Il échoue si une exigence `DOIT` d'un jalon listé dans `docs/milestones.toml` n'a pas de preuve. Une preuve qui ne couvre qu'une partie du critère (test `partial_<domaine>_<n°>_*`, fichier `docs/evidence/<ID>.partial.md`, jalon 5, lot D) est affichée « partielle » dans la matrice et ne compte jamais comme preuve. Le résultat est publié en artefact CI (`traceability.md`).

Recompte du 2026-12-12 (jalon 4, lot B, par `cargo xtask traceability`, après l'ajout d'ENF-RES-013) : **312 identifiants actifs, dont 294 DOIT, 9 DEVRAIT, 9 PEUT** ; les chiffres détaillés ci-dessous datent du 2026-12-11. Répartition recalculée le 2026-12-11 (jalon 3, passe 2) par script sur les tableaux, avec la même lecture que `cargo xtask traceability` (`xtask/src/traceability.rs`) : 311 identifiants, dont 1 retiré (ENF-SEC-004). Sur les 310 actifs : 297 exigences et 13 vérifications `EXF-VAL` ; 292 DOIT, 9 DEVRAIT, 9 PEUT. Écart avec la décision du découpage (§8 : 306 identifiants, 286 DOIT) : 5 exigences DOIT ajoutées depuis, ENF-PRIV-007 (J1, Q8), EXF-COL-007 et EXF-RUN-015 (J5, v0.6), ENF-RES-012 (J3, v0.6 seconde passe), EXF-RTM-011 (J3, créations rapprochées, décision du 2026-12-11) ; et EXF-RTM-006 revenu de DEVRAIT à DOIT (§8, décision du 2026-12-11).

| Domaine | Doc | Jalons (nombre d'exigences actives) |
|---|---|---|
| ENF-ARC, ENF-CNC, ENF-ERR, EXF-CFG | 02 | J1 : 14 · J2 : 3 · J3 : 2 · J4 : 1 |
| EXF-DAT | 03 | J1 : 3 · J3 : 1 · J4 : 14 · J5 : 3 |
| EXF-COL, ENF-COL | 04 | J1 : 10 · J2 : 4 · J3 : 1 · J5 : 7 |
| EXF-AUTH, ENF-AUTH | 05 | J1 : 17 · J2 : 3 · J7 : 2 |
| EXF-RTM, EXF-CST | 06 | J2 : 3 · J3 : 28 · J4 : 1 · J7 : 1 |
| EXF-PRJ, EXF-PRM, EXF-RUN, EXF-ART | 07 | J4 : 9 · J5 : 23 · J6 : 2 · J7 : 1 |
| EXF-UI, EXF-IPC, ENF-ACC, ENF-I18N, ENF-THM, ENF-UIS | 08 | J2 : 21 · J3 : 3 · J4 : 1 · J5 : 4 · J7 : 1 |
| ENF-SEC, ENF-PRIV, ENF-SUP | 09 | J1 : 10 · J2 : 2 · J3 : 1 · J4 : 1 · J5 : 2 · J7 : 6 |
| ENF-RES, ENF-OBS, EXF-DIAG | 10 | J1 : 6 · J2 : 5 · J3 : 5 · J4 : 2 · J5 : 3 · J7 : 2 |
| ENF-PERF | 11 | J2 : 2 · J3 : 1 · J4 : 2 · J5 : 4 · J7 : 2 |
| ENF-TST, ENF-QUA | 12 | J1 : 9 · J2 : 3 · J7 : 4 |
| ENF-LIV, EXF-UPD | 13 | J7 : 22 |
| EXF-FIG | 14 | J6 : 8 |
| ENF-OSS | 15 | J7 : 13 |
| EXF-VAL | 00 | J0 : 13 |

Total par jalon : J0 13 · J1 69 (dont 67 DOIT) · J2 46 · J3 42 · J4 31 · J5 46 · J6 10 · J7 54 (J4 30 → 31 le 2026-12-12, lot B : ajout d'ENF-RES-013, DOIT ; critère d'ENF-PERF-004 découpé, partie « écriture de sortie soutenue » mesurée au jalon 5, l'exigence restant au jalon 4 sur le modèle d'ENF-RES-001 ; J2 et J4 corrigés le 2026-12-11 : ce total ne correspondait plus à la somme des lignes du tableau ci-dessus, 46 et 31 ; J4 31 → 30 et J7 53 → 54 le 2026-12-12 : EXF-PRM-006, PEUT, reportée au jalon 7). À la décision du découpage : J1 68 (dont 66 DOIT) et 286 DOIT ; avant le découpage : J1 98 et 293 DOIT.

## 6. Vérifications du jalon 0

Chaque vérification produit une réponse **brute et anonymisée** consignée dans [`../validation/jalon-0-resultats.md`](../validation/jalon-0-resultats.md) (sans identifiant de compte ni donnée personnelle ; constats synthétiques et conduite à tenir dans [`../CONNAISSANCES.md`](../CONNAISSANCES.md)), et met à jour cette spécification (retrait des `À VÉRIFIER` levés).

| ID | Niv. | Vérification | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-VAL-001 | DOIT | Niveau d'abonnement réel du compte (`GET /v1beta/subscription`). | [consigné] Réponse brute consignée. | 0 |
| EXF-VAL-002 | DOIT | Types de runtime et éligibilité (`GET /v1beta/runtimespecs`), en particulier GPU. | [consigné] Réponse brute consignée ; liste des types éligibles. | 0 |
| EXF-VAL-003 | DOIT | Création d'un projet Google Cloud, activation de l'API, client Desktop ; le secret client est-il requis à l'échange du code ; scope accepté. | [consigné] Procédure pas à pas consignée, réutilisable dans le guide utilisateur. | 0 |
| EXF-VAL-004 | DOIT | Classification du scope `colaboratory` (sensible ou restreint) et conséquences pour une application publiée. | [test] Source officielle citée. | 0 |
| EXF-VAL-005 | DOIT | Valeurs de quotas visibles dans la console ; durée réelle d'une création ; valeurs de `ErrorInfo.reason` observées. | [consigné] Valeurs consignées ; ENF-COL-004/005 ajustées. | 0 |
| EXF-VAL-006 | DOIT | Accès au serveur Jupyter par `connectionInfo` : `/api/status`, `contents` (dont `chunk`), `files` avec `Range`, suppression, création de dossier. En plus (passe 2) : effet de `chunk = 1` sur un fichier existant (écrasement ou ajout) ; forme exacte d'un 404 du proxy (jeton absent ou expiré) et d'un 404 de Jupyter (fichier absent), pour EXF-COL-006. | [consigné] Échanges bruts consignés (jetons masqués). | 0 |
| EXF-VAL-007 | DOIT | WebSocket du noyau à travers le proxy avec l'en-tête de jeton ; sinon essai du plan B MCP `execute_code`. Pour le plan B (passe 2, objection A-19) : procédure d'activation des serveurs MCP, scope OAuth réellement exigé par `/mcp` et effet sur le consentement (nouvelle connexion nécessaire ou non), choix de la cible `runtime` ou `session`. | [consigné] Choix consigné et figé (04 §3). | 0 |
| EXF-VAL-008 | DOIT | Lancement d'un processus détaché par le noyau, présence de `python`, survie du processus à la fermeture de la session du noyau (ADR-008). | [consigné] Essai consigné. | 0 |
| EXF-VAL-009 | DOIT | Existence d'une source **officielle et documentée** du solde de CU ; à défaut, constat écrit. | [consigné] Constat consigné avec sources. | 0 |
| EXF-VAL-010 | DOIT | `runtimes.list` inclut-il les runtimes ouverts dans le navigateur ? | [consigné] Essai consigné. | 0 |
| EXF-VAL-011 | DOIT | Politique d'arrêt de Colab pour un runtime créé par l'API (inactivité, durée maximale), si documentée ou observable sans activité artificielle. | [consigné] Constat consigné. | 0 |
| EXF-VAL-012 | DOIT | Conditions d'utilisation applicables à l'API Colab. | [consigné] Lien et résumé consignés. | 0 |
| EXF-VAL-013 | DOIT | La réponse du point de jeton Google indique-t-elle une durée de validité du jeton de rafraîchissement (projet en « Testing ») ? Si oui, quel champ (EXF-AUTH-017) ? | [consigné] Réponse brute consignée, jetons masqués. | 0 |

Coût du jalon 0 : runtime CPU, ou le type GPU le moins cher éligible pour une seule vérification, arrêté immédiatement.

**État au 2026-12-11 (v0.6)**, d'après `jalon-0-resultats.md` et `CONNAISSANCES.md` :

| ID | État | Constat principal, report dans la spec |
|---|---|---|
| EXF-VAL-001 | fait | `SUBSCRIPTION_TIER_PRO` pour un compte Google AI Pro (Q1). |
| EXF-VAL-002 | fait | 11 types ; GPU T4, L4, A100, G4 éligibles ; H100 : `eligible` **absent** = non éligible (04 §2, EXF-COL-001). |
| EXF-VAL-003 | fait | `client_secret` **exigé** par le serveur de jetons, contrairement à la doc (05) ; compte à ajouter dans *Test users*, sinon blocage sans redirection. |
| EXF-VAL-004 | fait | `colaboratory` et `colaboratory.readonly` : **sensibles**, pas restreints (Q6). |
| EXF-VAL-005 | en partie | Création en ~6,5 s ; `NO_RUNTIMES` (quota d'attribution bas, non publié, `gaiaID` dans le message ; 04 §2). Reste : quotas de la console, délai de levée de `NO_RUNTIMES` (Q22). |
| EXF-VAL-006 | en partie | Racine `contents` = `/` ; dossier et fichier 201 ; `chunk: 1` écrase ; `Range` → 206 (`Content-Range` non relevé) ; deux formes de 404 ; `/api/status` 500 après des coupures (04 §3, EXF-COL-006, EXF-COL-014). Reste : suppression, `Content-Range`. |
| EXF-VAL-007 | en partie | WebSocket : protocole JSON seul, jeton en en-tête et en paramètre, `kernel_info` avant usage ; **coupures intermittentes** pendant `execute_request` (04 §3.1, EXF-COL-007). Reste : diagnostic n°6, choix du plan B (Q11). |
| EXF-VAL-008 | à faire | Non essayé : attend une exécution réussie dans la sonde complète. Règle de lancement idempotent ajoutée (ADR-008, EXF-RUN-015). |
| EXF-VAL-009 | fait | Solde de CU non exposé par l'API publique ; le CLI officiel lit un point non documenté, non utilisé (Q2). |
| EXF-VAL-010 | en partie | Un runtime créé par l'API apparaît dans `runtimes.list` puis disparaît après suppression ; liste vide = `{}`. Reste : runtime ouvert dans le navigateur (Q16). |
| EXF-VAL-011 | en partie | Documenté (FAQ) : 12 h, 24 h en Pro+, délai d'inactivité non publié. Reste : observation de l'arrêt automatique (Q16). |
| EXF-VAL-012 | fait | Conditions consignées dans `validation/jalon-0-documentaire.md`. |
| EXF-VAL-013 | fait | `refresh_token_expires_in` = 604799 s (7 jours) en Testing (Q19). |

## 7. Questions ouvertes

Les questions marquées **[porteur du projet]** sont des décisions produit ; les autres se lèvent par vérification.

1. **Q1 — Droits du compte** : que donne côté Colab (niveau, GPU, crédits) un compte qui a un abonnement Google autre que Colab, comme celui utilisé pour le jalon 0 ? (EXF-VAL-001/002.) Sans GPU éligible, le jalon 6 est bloqué. **LEVÉE le 2026-12-11** : niveau `SUBSCRIPTION_TIER_PRO`, GPU T4, L4, A100 et G4 éligibles ; le jalon 6 n'est pas bloqué par les droits du compte. Crédits : 200 CU par mois pour Google AI Pro selon la source officielle citée dans `jalon-0-documentaire.md`, non lisibles par l'API.
2. **Q2 — Solde et taux de CU** : aucune source officielle connue. Les taux par défaut viennent d'une source publique tierce non vérifiée (README de colab-forge, 06 §3), et aucun taux n'existe pour le TPU. (EXF-VAL-009.) **Solde : constaté le 2026-12-11** qu'il n'est pas exposé par l'API publique (le CLI officiel lit un point non documenté, exclu par ADR-005) : la consommation reste estimée. Taux : toujours ouverts.
3. **Q3 — Projet Google Cloud de l'utilisateur** : est-il obligatoire pour utiliser l'API ? Le secret client est-il requis à l'échange du code ? Quelles sont les étapes exactes (dont « s'ajouter comme utilisateur test ») ? (EXF-VAL-003.) **En partie levée le 2026-12-11** : le secret client est **exigé** (contrairement à la doc, 05) ; sans ajout du compte dans *Test users*, Google bloque sans redirection ; procédure suivie consignée dans `jalon-0-resultats.md`.
4. **Q4 [porteur du projet] — Nom de l'application** : **DÉCIDÉ le 2026-12-11** : `collabview` (sans la marque « Colab » dans le nom ; description « … for Google Colab »). Crates `collabview-*`, binaire `collabview-cli`, runtimes `cv-<installation>-<ulid>` (EXF-DAT-001, EXF-RTM-009), variables `COLLABVIEW_*`, service du coffre `collabview` (05 §6). Le dossier `colab-dashboard/` du dépôt n'est pas renommé.
5. **Q5 [porteur du projet] — Licence** : **DÉCIDÉ le 2026-12-12** : double licence **MIT OR Apache-2.0** (`LICENSE-MIT`, `LICENSE-APACHE`, `license` du `[workspace.package]` et de `ui/package.json`), contributions sous **DCO** (`Signed-off-by`, `git commit -s`, voir `CONTRIBUTING.md`), sans CLA. La liste blanche permissive de `cargo deny` reste compatible avec ce choix.
6. **Q6 — Stabilité de v1beta, conditions d'utilisation, classification du scope** `colaboratory` (sensible ou restreint). (EXF-VAL-004/012.) **En partie levée le 2026-12-11** : scopes **sensibles** (vérification Google nécessaire, sans CASA) ; conditions consignées. Reste ouverte : stabilité de v1beta.
7. **Q7 [porteur du projet] — Conduite si Google refuse la vérification — BLOQUANTE pour la 1.0 seulement dans ce cas** (objection B-01). L'échelonnement est **DÉCIDÉ le 2026-12-11** (05 §2, ADR-009) : client propre à l'utilisateur pour les jalons 0 à 6, puis client fourni par le projet et vérifié par Google, exigé avant toute 1.0 grand public. Reste ouvert : si Google refuse la vérification ou la rend trop coûteuse, quatre options sont écrites en 05 §2 : public technique avec le modèle A, client non vérifié (avertissement, plafond d'utilisateurs), report de la 1.0 publique, renoncement à la publication grand public.
8. **Q8 [porteur du projet] — Scopes `openid email`** pour afficher le compte connecté : utile, mais ajoute une ligne au consentement. **DÉCIDÉ le 2026-12-11 : option (a), on garde `openid email`** ; l'adresse est affichée dans l'application, jamais écrite dans les journaux ni dans le dépôt (ENF-PRIV-007, [09](09-securite.md)).
9. **Q9 [porteur du projet] — Signature Windows avec le compte Azure individuel du mainteneur** pour un projet communautaire : identité affichée, continuité, conditions d'utilisation pour du code de contributeurs ; alternative SignPath Foundation. (15 §4.)
10. **Q10 [porteur du projet] — Documents de cadrage** : `CAHIER_DES_CHARGES.md` et `ANALYSE.md`, situés dans le dossier de l'application, contiennent un chemin local, des prénoms et des éléments propres au compte de l'auteur. Ils sont exclus du script de contenu personnel (ENF-OSS-001), et les specs n'en tirent plus aucune valeur normative. Avant publication, il faut les nettoyer ou les sortir du dossier publié.
11. **Q11 — WebSocket du noyau à travers le proxy** : bloquant pour le jalon 5 ; plan B MCP `execute_code` avec ses prérequis (EXF-VAL-007). **Constaté le 2026-12-11** (04 §3.1) : la connexion fonctionne (protocole JSON, `kernel_info` d'abord), mais `execute_request` est coupé de façon intermittente, sans cause connue (ni le jeton, ni `/api/sessions`, ni le délai). Reste ouvert : le code tourne-t-il malgré une coupure ? **À CONFIRMER (diagnostic n°6)**. La v0.6 rend le lancement sûr dans les deux cas (EXF-COL-007, EXF-RUN-015, ADR-008) ; le choix entre WebSocket et plan B reste à figer après ce diagnostic.
12. **Q12 [porteur du projet] — Exécution détachée** (ADR-008) : **DÉCIDÉ le 2026-12-11, sous réserve que l'essai EXF-VAL-008 du jalon 0 réussisse** (non encore essayé au 2026-12-11 ; ADR-008 amendé en v0.6 pour les coupures de WebSocket, sans changer la décision). Elle exclut l'état Python conservé entre deux runs en v1. Si l'essai échoue : ADR-008 repasse à « proposé », Q12 est rouverte et le choix est repris (ADR-008, « Si l'essai EXF-VAL-008 échoue »).
13. **Q13 [porteur du projet] — Sens de « exécuter un prompt »** : **DÉCIDÉ le 2026-12-11** : types `code` / `text` + exécuteur / `setup`, et formulaire généré (07 §2, EXF-RUN-013).
14. **Q14 [porteur du projet] — Vérification des mises à jour** : opt-in au premier lancement (ENF-PRIV-002), parce que le cahier dit « aucune donnée envoyée ailleurs que Google ». À valider.
15. **Q15 — Runners CI** : Linux arm64 et macOS x86_64 pour un dépôt privé (disponibilité, coût) ; signature et notarisation Apple reportées (cahier §4.1).
16. **Q16 — Comportement de Colab envers les runtimes de l'API** : figurent-ils dans la liste avec ceux du navigateur ? Colab les arrête-t-il automatiquement ? (EXF-VAL-010/011.) Constaté le 2026-12-11 : un runtime créé par l'API figure dans `runtimes.list` pendant sa vie. Restent ouverts : le cas d'un runtime ouvert dans le navigateur, et l'arrêt automatique observé.
17. **Q17 [porteur du projet] — Découpage du périmètre v1** (objection B-19) : **DÉCIDÉ le 2026-12-11**, options A et B appliquées ensemble (§8). Jalon 1 : 68 exigences dont 66 DOIT ; 286 DOIT au total, à la date de la décision (chiffres courants en §5).
18. **Q18 — Sémantique du protocole Jupyter via le proxy** : effet de `chunk = 1` sur un fichier existant, forme des 404 (EXF-VAL-006 ; EXF-COL-006, EXF-COL-014). **LEVÉE le 2026-12-11** : `chunk = 1` écrase, les morceaux suivants s'ajoutent ; 404 à corps vide = jeton du proxy, 404 à corps HTML = fichier absent (04 §3).
19. **Q19 — Durée de validité du jeton de rafraîchissement** lisible dans la réponse de jeton ? (EXF-VAL-013, EXF-AUTH-017.) **LEVÉE le 2026-12-11** : champ `refresh_token_expires_in` (604799 s, soit 7 jours, en Testing).
20. **Q20 — Installation macOS 15 et AppImage** : comportement de Gatekeeper pour un binaire avec signature ad hoc, dépendance `libfuse2` (hypothèses du challenger B, ENF-LIV-006, ENF-LIV-023 ; vérification au jalon 7).
21. **Q21 — Crate de coffre** : `keyring` 4.x avec des fonctionnalités par OS, ou `keyring-core` avec des crates de magasin (ADR-007 ; choix au jalon 1, sans effet sur le contrat).
22. **Q22 — Quota d'attribution de machines** (`NO_RUNTIMES`, ajoutée en v0.6) : bas et non publié (3 créations en 3 min ont suffi le 2026-12-11) ; fenêtre de reconstitution inconnue. À observer (EXF-VAL-005) ; d'ici là, viser une création par session de travail et réutiliser le runtime (04 §2).

## 8. Découpage du périmètre v1 — DÉCIDÉ le 2026-12-11 (objection B-19, Q17)

**Décision du porteur du projet (2026-12-11)** : les options A et B ci-dessous sont appliquées ensemble dans les fichiers. Résultat calculé par script à la date de la décision : jalon 1 de **68 exigences, dont 66 DOIT** (les 2 DEVRAIT : ENF-AUTH-004 et EXF-CFG-003) ; **286 DOIT** au total ; 10 DEVRAIT ; 9 PEUT. Chiffres courants, après les ajouts ultérieurs (ENF-PRIV-007 au jalon 1, puis trois exigences de la v0.6) : jalon 1 de **69 exigences, dont 67 DOIT** ; **292 DOIT** (§5, recalculé le 2026-12-11, après EXF-RTM-011 et le retour d'EXF-RTM-006 à DOIT). Les exigences relevées à DOIT au jalon 7 (ENF-I18N-001 pour l'anglais, ENF-THM-001, ENF-QUA-004, ENF-TST-005) sont listées dans la procédure de release ([13](13-livraison-mise-a-jour.md) §6, étape 8). Les tableaux ci-dessous gardent la colonne « Proposé » comme trace de ce qui a été décidé.

**Constat honnête sur l'évolution** : la spec initiale comptait 89 exigences au jalon 1 et 250 DOIT, vérifications `EXF-VAL` comprises. Les corrections de la passe 1 ont porté ces chiffres à 96 et 287, puis la clôture de la passe 2 à **98 et 293**. Chaque correction répondait à une objection, mais le volume du jalon 1 s'éloigne du « socle » du cahier §8. Deux options ont été proposées, non exclusives ; les deux sont retenues.

### Option A — Ajuster les niveaux (appliquée le 2026-12-11)

Les identifiants ne changent pas ; seuls le niveau ou le jalon changent. Combinée à l'option B, une exigence déplacée au jalon 7 garde le niveau de l'option A (ENF-QUA-004 et ENF-TST-005 : DEVRAIT au jalon 7, DOIT exigé à la release 1.0). ENF-I18N-001 reste une seule exigence DOIT au jalon 2 ; son texte précise que l'anglais complet n'est exigé qu'au jalon 7.

| Exigence | Actuel | Proposé | Raison |
|---|---|---|---|
| EXF-DIAG-001 à 003 (`doctor`) | DOIT J1 | DOIT J2 | Les vérifications distantes n'ont de sens qu'avec la lecture seule (J2). |
| ENF-OSS-020 (fichiers open source) | DOIT J1 | DOIT J7 | Documentation de publication, pas du socle. |
| ENF-QUA-004 (MSRV) | DOIT J1 | DEVRAIT J1, DOIT J7 | Utile, pas bloquant pour le socle. |
| ENF-TST-005 (seuils de couverture) | DOIT J1 | Mesure J1, seuils DOIT J7 | On mesure d'abord, on impose ensuite. |
| EXF-CFG-003 (surcharge par variables `COLLABVIEW_*`) | DOIT J1 | DEVRAIT J1 | Confort. |
| ENF-I18N-001 (anglais complet) | DOIT J2 | Clés i18n DOIT J2 ; anglais complet DOIT J7 | Le français suffit pour l'usage privé. |
| ENF-THM-001 (thème sombre) | DOIT J2 | DEVRAIT J2, DOIT J7 | Confort. |
| EXF-RTM-006 (proposer la réutilisation) | DOIT J3 | DEVRAIT J3 — **revenu à DOIT J3 le 2026-12-11** (porteur du projet) | Confort ; aucun risque de coût. Révisé : le quota `NO_RUNTIMES` (Q22) rend chaque création superflue coûteuse. |
| EXF-RUN-007 (runs parallèles) | DOIT J5 | DEVRAIT J5 (défaut 1 : file d'attente seulement) | La file suffit pour la v1. |
| EXF-PRJ-006, EXF-PRJ-007 (export et import) | DOIT J4 | DOIT J6 | Nécessaires à la recette, pas avant. |
| EXF-UI-009 (recherche dans la sortie) | DOIT J5 | DEVRAIT J5 | Confort. |
| EXF-PRM-006 (recherche plein texte) | DEVRAIT J4 | PEUT | Confort. |
| EXF-ART-006 (téléchargement du journal complet) | DEVRAIT J5 | PEUT | Rare. |
| ENF-TST-007 (fuzzing) | DEVRAIT J7 | PEUT | Les tests de propriétés couvrent déjà les analyseurs. |
| ENF-OBS-011 (résumé quotidien) | DEVRAIT J7 | PEUT | Confort. |
| ENF-UIS-005 (modèle d'isolation) | DEVRAIT J1 | PEUT | La CSP stricte et l'absence de dépendance distante couvrent l'essentiel. |
| ENF-LIV-005 (builds reproductibles) | DEVRAIT J7 | PEUT | Coût élevé. |
| ENF-LIV-022 (winget, Homebrew) | DEVRAIT J7 | v2 (appliqué : PEUT, « reportée en v2 ») | Hors prérequis de la 1.0. |
| ENF-SUP-006, ENF-SUP-007 (Dependabot, SBOM) | DEVRAIT | PEUT | Confort. |

Effet de l'option A : le jalon 1 passe de 98 à 94 exigences, dont 3 deviennent DEVRAIT ou simple mesure (ENF-QUA-004, ENF-TST-005, EXF-CFG-003). Le nombre total de DOIT baisse de 7 (293 → 286).

### Option B — Socle strict aligné sur le cahier §8 (appliquée le 2026-12-11)

Le jalon 1 ne garde que ce que le cahier y place : espace de travail, CI et lint, journalisation, configuration, OAuth et coffre, client Colab typé, faux Colab. On y ajoute les règles transverses qui conditionnent ce code dès la première ligne (architecture vérifiée, erreurs, concurrence, secrets, chaîne d'approvisionnement Rust). Tout le reste va au jalon où il sert. Aucun niveau ne change.

| Exigences déplacées | Vers | Raison |
|---|---|---|
| EXF-IPC-001, 002, 003, 005 ; ENF-UIS-001 à 005 ; ENF-SUP-004 ; ENF-QUA-002 ; EXF-AUTH-008 (assistant) ; ENF-TST-010 (artefact instrumenté pour l'e2e) | J2 | L'interface commence au jalon 2 ; au jalon 1, la connexion se fait par la CLI. |
| EXF-DIAG-001 à 003 (`doctor`) ; ENF-PERF-011 (mesures sur le squelette) | J2 | Besoin de la lecture seule et de la fenêtre. |
| EXF-DAT-008 (identifiant d'installation) | J3 | Il ne sert qu'à nommer les runtimes créés (pilotage). |
| ENF-OSS-001, 002, 003, 010, 011, 013, 020 ; ENF-PRIV-006 | J7 | Préparation de la publication. (Les licences Rust restent contrôlées dès J1 par ENF-SUP-001.) |
| ENF-TST-005 (seuils de couverture) ; ENF-QUA-004 (MSRV) ; ENF-QUA-006 ; ENF-SUP-006 | J7 | Durcissement. |

Effet de l'option B (calculé par script) : 30 exigences déplacées. Jalon 1 : 98 → **68** ; J2 : 30 → 47 ; J3 : 39 → 40 ; J7 : 41 → 53. Le total de DOIT ne change pas (293) : l'option B réduit la charge du socle, pas le périmètre. Combinée à l'option A, elle donne 286 DOIT et un jalon 1 de 68 exigences, dont 66 DOIT.

Risque de l'option B : des règles de sécurité de l'interface (CSP, capabilities) arrivent au jalon 2 avec la première fenêtre. C'est sans effet tant qu'aucune fenêtre n'existe au jalon 1. Le reste du jalon 1 relève de la sécurité, de l'architecture vérifiable et de la CI, que le cahier §6 place dans les exigences « industrielles ».

## 9. Plateforme cible — DÉCIDÉ le 2026-12-11

**Décision du porteur du projet (2026-12-11)** : « tu codes pour Windows pour le moment ». Le développement, la CI de build et de tests, et les livrables visent **Windows seul**. L'objectif final reste une application installable sur Windows, Linux et macOS (README, cahier) : le code reste portable (aucune API propre à Windows hors des adaptateurs prévus, comme le coffre), mais Linux et macOS ne sont ni testés ni livrés tant que le porteur ne les a pas réintroduits. Exigences touchées : ENF-QUA-003 (texte amendé), ENF-QUA-006 (sans objet tant que macOS est hors CI) ; les critères « 3 systèmes » des autres exigences s'appliquent à Windows seul jusqu'à nouvel ordre.
