# 09 — Sécurité

## 1. Actifs

| Actif | Gravité si compromis |
|---|---|
| Jeton de rafraîchissement OAuth | Élevée : pilotage du compte Colab, consommation de CU |
| Jeton court et URL du runtime | Moyenne : accès au runtime pendant ~1 h |
| Données des projets (prompts, fichiers d'entrée, artefacts) | Élevée si données personnelles (photos) |
| Clé privée Ed25519 de publication, compte de signature Windows | Critique : mise à jour malveillante de tous les postes |
| Intégrité du binaire installé | Critique |
| Identifiant interne du compte Google (`gaiaID=<chiffres>` dans le `message` d'une erreur `NO_RUNTIMES`, constaté le 2026-12-11 (CONNAISSANCES)) | Donnée personnelle (§5) : identifie le compte de façon stable |

**Révocation et client OAuth partagé** (ajout v0.6, **confirmé le 2026-12-11** (CONNAISSANCES), essai `diag_revoke` : jetons A puis B valides, révocation de A, puis A **et** B refusés en `invalid_grant`) : chez Google, révoquer un jeton révoque toute l'autorisation du couple client et compte, y compris les jetons émis après lui. **Conséquences** : une reconnexion révoque l'ancien jeton **avant** la nouvelle autorisation, jamais après (EXF-AUTH-014, [05](05-authentification-secrets.md)) ; un `logout` déconnecte **tous** les outils qui partagent le client OAuth, sondes comprises.

## 2. Surfaces d'attaque

1. Webview (contenu affiché : sortie de code, noms de fichiers, messages d'erreur distants).
2. IPC entre webview et Rust.
3. Écoute 127.0.0.1 pendant la connexion OAuth.
4. Réponses de l'API Colab et du runtime (données non fiables, dont le manifeste d'artefacts).
5. Fichiers téléchargés (artefacts) écrits sur le disque.
6. Canal de mise à jour.
7. Chaîne d'approvisionnement (crates, paquets npm, actions GitHub).
8. Coffre du système et dossier de données local.
9. **Archives de projet importées** (recettes) : format d'échange entre personnes, qui contient du code exécuté sur le runtime (objection A-13).
10. **Canal local entre instances** (passe 2, R-6) : la seconde instance demande à la première de passer au premier plan (mécanisme local de l'OS, fourni par le plugin d'instance unique de Tauri ; détail fixé au jalon 2). Tout processus de la même session utilisateur peut y écrire.

## 3. STRIDE

| Menace | Exemple | Mesures (exigences) |
|---|---|---|
| **S**poofing | Page tierce qui appelle `127.0.0.1:<port>/callback` avec un code volé (CSRF de connexion) | `state` 256 bits, PKCE (EXF-AUTH-001/002) ; port éphémère, durée ≤ 5 min (EXF-AUTH-003) |
| | Fausse mise à jour | Signature Ed25519 de `SHA256SUMS.txt` (EXF-UPD-002) |
| **T**ampering | Manifeste d'artefacts avec `../` | Confinement des chemins (EXF-ART-003) |
| | Valeur de paramètre qui injecte du code | Échappement en littéral (EXF-PRM-003) |
| | Base SQLite modifiée | Contraintes, vérification d'intégrité (ENF-RES-006) ; hors modèle si l'attaquant a déjà le compte utilisateur local |
| **R**epudiation | « Qui a arrêté ce runtime ? » | `GuardEvent` pour chaque action automatique ou d'urgence (EXF-CST-017) |
| **I**nformation disclosure | Jeton dans un journal, un rapport `doctor`, un message d'erreur | ENF-SEC-001, ENF-AUTH-001, EXF-IPC-002 |
| | Sortie de code affichée en HTML (XSS) | ENF-UIS-001/003, EXF-RUN-004 |
| | Photos laissées sur le runtime | §5 |
| **D**enial of service | Sortie de plusieurs Go | Plafond conservé (EXF-DAT-020), DOM virtualisé (EXF-UI-006), back-pressure (ENF-PERF-005) |
| | Dépassement de quota par l'application | Limiteur local (ENF-COL-005) |
| **E**levation of privilege | Webview compromise qui appelle des commandes coûteuses ou irréversibles | Confirmations dans des **boîtes de dialogue natives ouvertes par Rust**, hors de la webview (ENF-SEC-008). Une webview compromise ne peut pas les valider. |
| | Webview compromise qui appelle `run_start` : exécution de code arbitraire sur le runtime, y compris lecture des fichiers d'un projet `sensitive` | **Risque résiduel assumé et écrit** : la webview est une surface d'exécution de code distant. Mesures : CSP stricte, aucune ressource distante, aucun `innerHTML` (ENF-UIS-001/003), sortie affichée en texte ; premier run d'un prompt importé et premier envoi d'un projet `sensitive` confirmés nativement (ENF-SEC-008). Ce qui n'est **pas** couvert : un run d'un prompt déjà approuvé lancé par une webview compromise. |
| | Recette importée malveillante (exfiltration des entrées) | Validation et bornes de l'archive, code montré et accord natif avant la première exécution (EXF-PRJ-007) |
| | Artefact exécutable produit sur le runtime et ouvert localement | Marque de provenance sous Windows et macOS (EXF-ART-007) ; aucune marque sous Linux, faute de mécanisme standard (limite écrite) |

## 4. Mesures transverses

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-SEC-001 | DOIT | Aucun secret dans les journaux, rapports `doctor`, messages d'erreur ou exports : en-têtes `Authorization` et `X-Colab-Runtime-Proxy-Token`, corps de réponse du point de jeton, `connectionInfo.token` dans **toute** réponse qui le porte (création, `get` **et** `list` : constaté le 2026-12-11 (CONNAISSANCES), un nouveau jeton à chaque appel), `connectionInfo.url` (**sous-domaine et région masqués**, seul le domaine `colab.dev` reste lisible : le sous-domaine identifie la machine et la région varie, constaté le 2026-12-11 (CONNAISSANCES), 04 §2). | [test] Test : session complète avec jetons factices reconnaissables → aucune occurrence dans journaux, rapport, export ; hôte de runtime `<sous-domaine>.<région>.prod.r.colab.dev` journalisé sans sous-domaine ni région. | 1 |
| ENF-SEC-002 | DOIT | TLS obligatoire (rustls) vers Google et GitHub ; aucune option pour désactiver la vérification de certificat. | [test] Faux serveur TLS au certificat invalide → échec de connexion ; aucune option de configuration ne désactive la vérification (test sur le schéma de configuration). | 1 |
| ENF-SEC-003 | DOIT | Aucune écoute réseau hors fenêtre de connexion OAuth en v1. | [test] Test : après démarrage, aucun port en écoute par le processus (outil OS en test e2e). | 1 |
| ENF-SEC-004 | DOIT | **Retirée en passe 2** (objection A-05) : un booléen de confirmation transmis par l'IPC ne protège pas contre une webview compromise. Remplacée par ENF-SEC-008. | — | 3 |
| ENF-SEC-005 | DOIT | Dossier de données et journaux créés avec des droits réservés à l'utilisateur (0700 sous Linux/macOS ; ACL par défaut du profil sous Windows). | [test] Test par OS en CI : droits du dossier lus après création (Linux/macOS `0700` ; Windows : aucune ACE pour `Everyone` ni `Users`). | 1 |
| ENF-SEC-006 | DOIT | `SECURITY.md` décrit le signalement privé des vulnérabilités et le délai de réponse visé. | [revue] Revue (voir [15](15-publication-open-source.md)). | 7 |
| ENF-SEC-008 | DOIT | Les actions suivantes sont confirmées par une **boîte de dialogue native ouverte par Rust** (port `UserConfirm`, plugin `dialog` appelé côté Rust) : création d'un type cher (EXF-RTM-005) ou sans taux connu (EXF-CST-002) ; arrêt d'un runtime `discovered` ; relèvement d'un plafond ; **toute modification par `settings_save` qui affaiblit un garde-fou ou change la confiance** (passe 2, R-3) : hausse d'une valeur de `guards.*` (plafonds, délai d'inactivité), retrait d'un élément de `guards.expensive_accelerators`, baisse ou suppression d'un taux `rates.*`, changement de `oauth.client_id`, activation de `updates.enabled`. La boîte affiche l'ancienne et la nouvelle valeur ; suppression de toutes les données ; application d'une mise à jour ; premier envoi de fichiers d'un projet `sensitive` (ENF-PRIV-004) ; première exécution d'un prompt importé (EXF-PRJ-007). Aucun paramètre IPC ne peut remplacer cette confirmation. **Client OAuth** (décision du 2026-12-11) : `oauth.client_id` ne change que par `auth_import_client_file`, qui exige le choix d'un fichier dans le sélecteur natif (geste de l'utilisateur que la webview ne peut pas faire seule) ; c'est le seul chemin, `settings_save` refuse `client_id` (`INVALID_INPUT`, test `enf_sec_008_settings_save_refuses_client_id_as_invalid_input`). En tests, le port est simulé (fonctionnalité `test-fakes`, absente des builds `release`). | [test] Test d'intégration par action : port simulé « refus » → aucune action ; appel IPC direct, quels que soient ses paramètres → dialogue demandé ; `settings_save` qui vide `expensive_accelerators` ou baisse `rates.A100` → dialogue demandé, refus → configuration inchangée ; `settings_save` qui baisse un plafond → aucun dialogue ; vérification que `test-fakes` est absente du binaire publié (ENF-TST-004). | 3 |
| ENF-SEC-009 | DOIT | Le canal entre instances n'accepte qu'un message « premier plan », sans argument interprété : les arguments de ligne de commande ou les chemins transmis par la seconde instance sont ignorés et journalisés en `WARN`. | [test] Seconde instance lancée avec des arguments → première instance au premier plan, arguments ignorés, `WARN` présent. | 2 |
| ENF-SEC-007 | DOIT | Audit de sécurité avant la 1.0 : revue des exigences de ce document, `cargo audit` propre, test d'intrusion léger de l'IPC et de l'écoute OAuth. | [consigné] Rapport d'audit versionné. | 7 |

## 5. Données personnelles

L'application peut traiter des données personnelles (par exemple des photos de personnes, y compris de mineurs). Rien n'est envoyé ailleurs que vers Google (API Colab et runtime) et, si l'utilisateur l'a accepté, vers GitHub pour vérifier les mises à jour.

**Identifiant interne du compte** (ajout v0.6, constaté le 2026-12-11 (CONNAISSANCES)) : le `message` d'une erreur `NO_RUNTIMES` contient `gaiaID=<chiffres>`, identifiant stable du compte Google. C'est une **donnée personnelle**, traitée comme l'adresse e-mail (ENF-PRIV-007) : masquée en `gaiaID=<masqué>` à la source, avant tout affichage, journal ou stockage (EXF-COL-001, jalon 1, déjà testé), donc absente aussi des exports et du rapport `doctor` ; absente du dépôt et des comptes rendus d'essais. Aucune nouvelle exigence : EXF-COL-001 et EXF-UI-007 la couvrent.

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-PRIV-001 | DOIT | Aucune télémétrie ni rapport de plantage envoyé automatiquement. | [test] Test réseau e2e : seules les destinations Google (et GitHub si opt-in) sont contactées. | 1 |
| ENF-PRIV-002 | DOIT | La vérification de mise à jour est désactivée par défaut et proposée au premier lancement (seule donnée transmise : la requête HTTP elle-même, adresse IP comprise, ce que l'écran indique). | [test] Test e2e premier lancement. | 7 |
| ENF-PRIV-003 | DOIT | Projet `sensitive` : après téléchargement vérifié des artefacts, `in/` et `out/` du run sont supprimés sur le runtime ; échec de suppression → bandeau et `GuardEvent`. À la fin de la session de travail, l'application propose d'arrêter (donc supprimer) le runtime. | [test] Test faux Colab : fichiers distants absents après run ; échec simulé → bandeau. | 5 |
| ENF-PRIV-004 | DOIT | Projet `sensitive` : une boîte de dialogue native (ENF-SEC-008) au premier envoi rappelle que les fichiers sont envoyés chez Google et qu'ils sont supprimés après usage, puis demande un accord explicite, enregistré par projet. | [test] Test d'intégration : refus → aucun envoi ; accord → enregistré, plus demandé pour ce projet. | 5 |
| ENF-PRIV-005 | DOIT | Journaux : les chemins et noms de fichiers d'entrée ne sont journalisés qu'en `DEBUG` ; en `INFO` et au-dessus, seuls l'identifiant `ProjectFile`, la taille et l'empreinte tronquée. | [test] Test de journaux. | 4 |
| ENF-PRIV-006 | DOIT | Le dépôt du code ne contient aucune donnée personnelle ni fichier de test tiré de données réelles ; les jeux de test utilisent des images libres ou synthétiques. | [revue] Revue + vérification CI des fichiers binaires ajoutés (liste blanche de chemins de test). | 7 |
| ENF-PRIV-007 | DOIT | L'adresse e-mail du compte connecté est affichée dans l'application mais n'est jamais écrite dans les journaux (à aucun niveau), ni dans la configuration, ni dans le dépôt ; elle n'est conservée qu'en mémoire ou dans l'état de session prévu par la spec. | [test] Faux compte avec une adresse reconnaissable → absente de tous les journaux et fichiers écrits. Jalon 1 : test de non-journalisation (l'adresse arrive dans l'`id_token`) ; affichage au jalon 2. | 1 |

Décisions du 2026-12-12 (jalon 5, lot A0, porteur du projet) :
- **ENF-PRIV-003, « fin de la session de travail »** (n° 10) : l'application propose d'arrêter le runtime (i) à sa **fermeture** et (ii) après le **dernier run** d'un projet `sensitive` sur ce runtime (aucun autre run non terminé de ce projet). Une proposition, jamais un arrêt automatique.
- **ENF-PRIV-003, échec de suppression** (n° 11) : un échec de suppression de `in/` ou `out/` lève le bandeau et écrit un `GuardEvent` de nature **`remote_cleanup_failed`** (détail `run_id`, `error` ; 06 §4). Nouvelle nature ajoutée par la migration 0002 ([03](03-domaine-donnees.md) §4.1), qui reconstruit `guard_event`.
- **ENF-PRIV-004, accord enregistré** (n° 12) : colonne `project.upload_consent_at` (migration 0002), heure du premier accord ; écrite une fois par `ProjectRepo::record_upload_consent` (un nouvel accord ne change pas la date). Accord présent → plus demandé pour ce projet. **Décidé le 2026-12-12** : l'accord est **effacé à chaque passage de `sensitive` de faux à vrai** (dans la transaction de la modification du projet) et sera donc redemandé au prochain envoi ; un passage de vrai à faux, ou une modification qui laisse `sensitive` à vrai, le garde (test `partial_priv_004_consent_cleared_when_project_becomes_sensitive_again`).

Décisions du 2026-12-12 (jalon 5, lot C, zones d'ombre signalées par le développeur ; `collabview_engine::privacy`, `AppServices` dans `crates/app/src/services/privacy.rs`) :
- **ENF-PRIV-004, permis d'envoi** (révisé le 2026-12-13, revue du lot C) : le lancement d'un run obtient un `UploadPermit` (`AppServices::upload_permit`) **par entrée**, puis n'envoie que par `privacy::upload_with_permit`, qui **consomme** le permis (ni `Clone` ni `Copy`) et contrôle **une seule fois**, avant toute requête : le run est du projet du permis (sinon `WrongProject`), le nom est un seul composant confiné (sinon `InvalidName`), et le projet relu n'est pas devenu `sensitive` sans que le permis le couvre (sinon `PermitStale` : nouveau permis, donc l'accord, exigé). L'envoi passe par le `RuntimeSupervisor` (fusion du lot A, 2026-12-13) : `upload_with_permit` prend le superviseur, et `UploadRequest` porte une **fabrique de sources** (`SourceFactory`, même forme que `RuntimeSupervisor::upload`), appelée à chaque tentative : après un 404 à corps vide, le jeton court est rafraîchi et l'envoi repart du morceau 1 avec une source neuve (EXF-COL-010/014), sans refaire les contrôles du permis. `RuntimeSession::upload` et `RuntimeSupervisor::upload` sont interdits par `disallowed-methods` dans les trois `clippy.toml` (racine, `crates/app`, `crates/cli`), et `JupyterClient::put_file` (envoi direct de l'adaptateur, appelé par aucun code livré) dans `crates/app` et `crates/cli`, seuls paquets qui en dépendent. **Liste exacte des exceptions dans le code livré** (chacune un `#[allow]` commenté, réduit à l'instruction) : (1) l'appel de `RuntimeSupervisor::upload` dans `privacy::upload_with_permit` (`crates/engine/src/privacy.rs`) ; (2) le relais du décorateur, `RuntimeSession::upload` sur la session interne dans `RuntimeSupervisor::upload` (`crates/engine/src/runtime.rs`), atteint seulement par cette méthode, elle-même interdite. Les fichiers de test qui relaient le port (faux runtimes) ou éprouvent l'adaptateur ou le superviseur (`crates/cli/tests/runtime_transfers.rs`, `crates/cli/tests/transfer_metrics.rs`, `crates/colab-api/tests/jupyter_transfers.rs`, entre autres) l'autorisent en tête de fichier, avec un commentaire. Les exceptions `#[expect(clippy::disallowed_methods)]` posées pour les I/O bloquantes (ENF-CNC-005) masqueraient aussi un `upload` : elles sont réduites à l'appel concerné (instruction) ou à une fonction d'une ligne ; deux fonctions de quelques lignes gardent une exception entière et sont un **point de revue obligatoire** à chaque modification : `check_output_dir` (`crates/app/src/services/projects.rs`) et `read_client_file` (`crates/app/src/services.rs`). Projet non `sensitive`, ou accord déjà enregistré → permis sans boîte. Boîte refusée → `NOT_CONFIRMED`, aucune requête au runtime ; boîte impossible à ouvrir → `CONFIRM_UNAVAILABLE`, aucun accord enregistré. Clé de la boîte : `confirm.sensitive_upload` (paramètre `name`).
- **ENF-PRIV-003, nettoyage** : `in/` est supprimé après **toute** collecte d'un run `sensitive` ; `out/` seulement si tous les artefacts sont `verified` (sinon il reste pour « télécharger de nouveau », EXF-ART-005, et disparaît avec le runtime). Un dossier déjà absent (`FileNotFound`) compte comme supprimé. Les deux suppressions sont tentées ; à la première en échec : `GuardEvent` `remote_cleanup_failed` et bandeau `REMOTE_CLEANUP_FAILED` (paramètre `run_id`), retiré par `acknowledge_remote_cleanup_failure` ; l'issue du run n'en dépend pas.
- **ENF-PRIV-003, fin de session de travail** : (i) à la fermeture, la proposition est la boîte d'ENF-CNC-002, qui propose déjà l'arrêt de **tout** runtime `app` actif ; (ii) après un run, `AppServices::stop_offer_after_run` rend une proposition (`StopOffer { runtime_id, project_id }`) si le projet est `sensitive`, le run dans un état final et aucun autre run non terminé du même projet sur le même runtime. L'interface (lot D) la montre ; l'accord passe par l'arrêt ordinaire du runtime.

## 6. Chaîne d'approvisionnement

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-SUP-001 | DOIT | `cargo deny check` en CI : licences (liste blanche à fixer avec la licence du projet, Q5), interdictions (OpenSSL, crates dupliquées majeures signalées), sources (crates.io uniquement), avis de sécurité. | [ci] Job CI bloquant. | 1 |
| ENF-SUP-002 | DOIT | `cargo audit` en CI à chaque push et chaque jour. | [ci] Job CI. | 1 |
| ENF-SUP-003 | DOIT | `Cargo.lock` et `package-lock.json` versionnés ; CI en `--locked` et `npm ci --ignore-scripts`. | [ci] Job CI. | 1 |
| ENF-SUP-004 | DOIT | Dépendances npm directes limitées à (texte révisé en passe 2, objection B-06) : `typescript`, `vite`, `@tauri-apps/api`, `@tauri-apps/cli` ; en développement : `vitest`, `happy-dom` (DOM des tests de composants), `axe-core` (injecté par WebDriver dans la webview pour les audits). L'e2e est piloté depuis Rust par un client WebDriver W3C minimal écrit dans les tests (`crates/app/tests/e2e.rs`, sur `reqwest` déjà présent, HTTP local vers `tauri-driver`) : aucun client WebDriver npm, aucune crate WebDriver (décision du 2026-12-11 : `fantoccini` tirait `webdriver` 0.54 et `cookie` 0.16, avis RUSTSEC-2026-0594 sans correctif possible en amont). Le lint « pas de littéral de texte » et le contrôle des licences npm sont des scripts du dépôt qui n'utilisent que `typescript` et Node. Tout ajout est justifié dans une ADR. | [test] Test CI : liste des dépendances directes de `package.json` comparée à cette liste. | 2 |
| ENF-SUP-005 | DOIT | Actions GitHub épinglées par empreinte de commit ; permissions par défaut `contents: read` ; jamais `pull_request_target` (pratique LockNote). | [ci] Lint des workflows en CI. | 1 |
| ENF-SUP-006 | PEUT | Mises à jour de dépendances proposées automatiquement (Dependabot) et regroupées chaque semaine. | [ci] Configuration présente. | 7 |
| ENF-SUP-007 | PEUT | SBOM (CycloneDX) joint à chaque release. | [ci] Asset présent. | 7 |
