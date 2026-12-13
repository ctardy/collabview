# 08 — Interface et expérience utilisateur

## 1. Principes de design

1. **L'argent d'abord** : ce qui consomme des CU (runtimes actifs, coût estimé du jour, arrêt d'urgence) est visible en permanence dans la barre supérieure.
2. **Hiérarchie** : un écran = une tâche ; une action principale par écran, mise en avant ; actions destructrices séparées et en rouge.
3. **États explicites** : chaque zone de données a quatre états dessinés : vide (avec l'action pour en sortir), chargement (squelette, pas de spinner seul au-delà de 300 ms), erreur (message, code, identifiant de corrélation copiable, action « réessayer » si `retryable`), données.
4. **Vérité** : une estimation est étiquetée « estimé » ; une donnée périmée affiche son âge ; aucun chiffre inventé.
5. **Sobriété** : TypeScript sans framework ; pas de bibliothèque d'interface (architecture au §1 bis).
6. **Deux personas** (définis en [01](01-perimetre.md) §2 bis) : l'utilisatrice non technique lance des recettes importées par formulaire (EXF-RUN-013) ; le développeur écrit des prompts `code`.

## 1 bis. Architecture de l'interface (objection B-05)

- **Store unique** (`ui/src/store.ts`) : état immuable remplacé à chaque mise à jour, alimenté **uniquement** par les réponses de commandes et les événements Tauri ; les vues s'abonnent à des sélecteurs.
- **Routeur par hash** (`#/projects/<id>`, `#/runs/<id>`…) : une route = un écran ; état de navigation dans l'URL, retour arrière du système respecté.
- **Contrat de composant** : `mount(parent, props) → { update(props), dispose() }`. `dispose()` retire les écouteurs DOM, les abonnements au store, les écouteurs d'événements Tauri et les canaux de sortie (`run_output_unsubscribe`). Le routeur appelle `dispose()` en quittant un écran.
- **Dialogues** : élément `<dialog>` modal, focus piégé, `Échap` pour fermer (sauf confirmation en cours), retour du focus à l'élément d'origine. Les confirmations coûteuses ou irréversibles ne sont pas des dialogues web mais des boîtes natives ouvertes par Rust (ENF-SEC-008).
- **Textes** : clés i18n uniquement, rendues par `textContent`.

## 2. Écrans et parcours

| Écran | Contenu | Jalon |
|---|---|---|
| Assistant de démarrage | Choix de la langue, guide de création du client OAuth (modèle A, 7 étapes de EXF-AUTH-008), saisie du `client_id`, question « projet en Testing ? », connexion ; étape opt-in de mise à jour ajoutée au jalon 7 | 1 |
| Tableau de bord | Abonnement, runtimes actifs et coût estimé, consommation estimée du jour vs plafond, solde saisi, alertes | 2 |
| GPU | Types de runtime, éligibilité, taux estimé, bouton « créer » | 2–3 |
| Runtimes | Liste (origine, état, durée, coût estimé), détail, arrêt, réutilisation | 2–3 |
| Projets | Liste, détail : prompts, fichiers, runs ; export/import | 4 |
| Éditeur de prompt | Corps, schéma de paramètres, versions, diff | 4 |
| Run | Sortie en direct, état, progression des transferts, artefacts, annuler | 5 |
| Historique | Runs filtrables (projet, état, période), coût | 4–5 |
| Paramètres | Compte, client OAuth, garde-fous, tarifs, rétention, langue, thème, données (export, suppression), mise à jour | 1–7 |
| Diagnostic | Résultat de `doctor`, copie du rapport | 1 |

Parcours principal : **connexion → choisir un GPU → créer (confirmation si cher) → projet → lancer un run → suivre → récupérer → arrêter le runtime**.

```mermaid
flowchart LR
  A[Assistant] --> B[Tableau de bord]
  B --> C[GPU] --> D{cher ?} -- oui --> E[Confirmation] --> F[Runtime prêt]
  D -- non --> F
  B --> G[Projet] --> H[Lancer run] --> I[Run : sortie] --> J[Artefacts]
  F --> H
  I --> K[Arrêter runtime]
```

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-UI-001 | DOIT | La barre supérieure montre en permanence : état de connexion, nombre de runtimes actifs, coût estimé du jour / plafond, bouton d'arrêt d'urgence. Le bouton d'arrêt d'urgence arrive au jalon 3 avec son action (EXF-CST-014) ; au jalon 2, ni bouton factice ni bouton désactivé (décision du 2026-12-11). | [test] Test e2e sur chaque écran : au jalon 2, les trois premiers éléments sont présents (coût seul) et aucun bouton d'arrêt ; à partir du jalon 3, les quatre éléments, avec le plafond. | 2 |
| EXF-UI-002 | DOIT | Chaque zone de données implémente les quatre états (vide, chargement, erreur, données). | [test] Test de composant par zone. | 2 |
| EXF-UI-003 | DOIT | Tout message d'erreur affiche le code et l'identifiant de corrélation, copiables. | [test] Test de composant : erreur `COLAB_RATE_LIMITED` → code et identifiant visibles ; bouton « copier » → presse-papiers contient les deux. | 2 |
| EXF-UI-007 | DOIT | Chaque erreur affiche d'abord un message générique traduit, propre à sa classe (`AppError.code`, ou `kind` à défaut), qui dit quoi faire. Le détail brut (`reason`, `message` distant, statut HTTP) est dans une zone repliable, **après masquage** : chaque `gaiaID=<chiffres>` y devient `gaiaID=<masqué>` (EXF-COL-001), et aucun jeton ni URL de runtime n'y figure (ENF-SEC-001). Aucun message ne prétend connaître une cause que la réponse ne donne pas (objection B-02). Raison `NO_RUNTIMES` (constaté le 2026-12-11 (CONNAISSANCES), 04 §4) : message générique propre, sans le texte brut de Google : Colab n'a pas de machine disponible pour l'instant, réessayer plus tard ou réutiliser un runtime existant. | [test] Test : chaque `code` a un message générique fr/en ; `FAILED_PRECONDITION` → message générique + détail replié contenant `reason` ; `NO_RUNTIMES` dont le `message` contient `gaiaID=123456789` → message générique propre à `NO_RUNTIMES`, détail replié contenant `gaiaID=<masqué>` et aucune occurrence de `123456789` dans l'écran. | 2 |
| EXF-UI-008 | DOIT | Aucune fuite à la navigation : après 100 allers-retours entre deux écrans, le nombre d'abonnements au store, d'écouteurs d'événements Tauri et de canaux de sortie ouverts est identique au départ. | [test] Test e2e avec compteurs exposés en build de test. | 2 |
| EXF-UI-009 | DEVRAIT | Recherche dans la sortie d'un run (texte simple, sensible ou non à la casse), portant sur toute la sortie conservée et pas seulement sur les lignes du DOM ; navigation entre occurrences au clavier (objection B-22). | [test] Test : 50 000 lignes, mot présent à la ligne 10 → trouvé et affiché. | 5 |
| EXF-UI-010 | DOIT | Raccourci d'arrêt d'urgence : `Ctrl+Alt+Maj+S` (macOS : `Cmd+Option+Maj+S`), **inactif quand le focus est dans un champ de saisie** (éditeur, formulaire) ; affiché dans l'aide `?` (objection B-18). | [test] **Jalon 3** (décision du 2026-12-12, critère découpé par jalon) : test e2e : frappe de la combinaison dans un champ de formulaire → aucun arrêt ; même combinaison hors champ → arrêt d'urgence. **Preuve dans l'éditeur refaite au jalon 4** (arrivée de l'éditeur de prompt, §2), critère complet exigé alors : frappe de la combinaison dans l'éditeur → aucun arrêt ; même combinaison hors champ → arrêt d'urgence. | 3 |
| EXF-UI-004 | DOIT | Les bandeaux de mode dégradé (ENF-ERR-003) sont empilés en haut, persistants tant que la cause dure, non masquables pour `guards_blind` et `vault_unavailable`. | [test] Test e2e : `vault_unavailable` → bandeau sans bouton de fermeture ; cause levée → bandeau retiré ; deux bandeaux → empilés dans l'ordre d'apparition. | 2 |
| EXF-UI-005 | DOIT | Toute action destructrice (supprimer projet, arrêter un runtime `discovered`, suppression des données) demande une confirmation qui nomme l'objet et les conséquences. | [test] **Jalon 3** (décision du 2026-12-12, critère découpé par jalon) : test e2e : arrêter un runtime `discovered` ouvre une confirmation qui contient l'identifiant du runtime et la conséquence (notebook peut-être ouvert ailleurs) ; annuler → aucune commande envoyée. **Suppression de projet reportée au jalon 4**, **suppression des données au jalon d'EXF-DAT-024** (jalon 4), critère complet exigé alors : chaque action listée ouvre une confirmation qui contient le nom de l'objet ; annuler → aucune commande envoyée. | 3 |
| EXF-UI-006 | DOIT | La sortie d'un run est affichée dans une liste virtualisée (au plus 2 000 lignes dans le DOM), avec défilement automatique désactivé dès que l'utilisateur remonte. | [test] Test de performance (ENF-PERF-006). | 5 |

## 3. Accessibilité, clavier, langue, thème

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-ACC-001 | DOIT | Conformité WCAG 2.1 AA : contrastes (4,5:1 texte, 3:1 éléments graphiques), libellés, rôles ARIA, ordre de focus logique, focus visible. | [test] Audit automatisé (axe-core en test e2e) sans violation ; audit manuel avec lecteur d'écran (NVDA Windows, VoiceOver macOS, Orca Linux) au jalon 7. | 7 |
| ENF-ACC-002 | DOIT | Tout est utilisable au clavier seul ; raccourcis documentés et visibles (`?`) : arrêt d'urgence, nouveau run, recherche. | [test] Test e2e clavier seul sur le parcours principal. | 5 |
| ENF-ACC-003 | DOIT | Les changements d'état importants (runtime prêt, run terminé, garde-fou déclenché) sont annoncés par une région `aria-live`. | [test] Test de composant : passage d'un runtime à `ready` → texte annoncé dans la région `aria-live`. | 3 |
| ENF-ACC-004 | DOIT | Respect de `prefers-reduced-motion` ; aucune information portée par la couleur seule (icône + texte). | [test] Avec `prefers-reduced-motion`, aucune animation CSS active ; chaque état coloré porte une icône et un texte (test de composant). | 2 |
| ENF-ACC-005 | DOIT | Zoom à 200 % sans perte de contenu ni de fonction (WCAG 1.4.4) et reflow à 320 px CSS de large sans défilement horizontal, sauf pour la sortie de code (WCAG 1.4.10). | [test] Test e2e à 200 % et à 320 px : aucune barre horizontale hors de la zone de sortie. | 2 |
| ENF-ACC-006 | DOIT | Chaque jalon qui livre un écran inclut un passage au clavier seul et au lecteur d'écran sur cet écran (NVDA ou Orca, et VoiceOver pour macOS), consigné. L'audit complet reste au jalon 7 (ENF-ACC-001). | [consigné] Compte rendu consigné par jalon. | 2 |
| ENF-I18N-001 | DOIT | Français et anglais complets ; langue du système par défaut, modifiable ; aucun texte d'interface en dur. Découpage décidé le 2026-12-11 : au jalon 2, toutes les chaînes passent par des clés i18n et le français est complet ; l'anglais complet est exigé au jalon 7 (13 §6). | [test] Test : chaque clé présente dans les deux fichiers ; lint : pas de littéral de texte dans les composants. | 2 |
| ENF-I18N-002 | DOIT | Dates, nombres et durées formatés par `Intl` selon la langue choisie. | [test] Test : une même date, un nombre décimal et une durée rendus en fr (`11/12/2026`, `1,5`) et en en (`12/11/2026`, `1.5`). | 2 |
| ENF-THM-001 | DEVRAIT | Thèmes clair et sombre, suivant le système par défaut, modifiables ; contrastes AA dans les deux. DEVRAIT au jalon 2, exigé (DOIT) avant la 1.0 au jalon 7 (13 §6), décision du 2026-12-11. | [test] Audit automatisé dans les deux thèmes. | 2 |

## 4. Contrat IPC Tauri

Les types TypeScript sont **générés** depuis Rust (`ts-rs`) ; la CI échoue si le fichier généré diffère du fichier commité.

### Commandes (`invoke`)

| Commande | Entrée | Sortie |
|---|---|---|
| `auth_status` | — | `AuthStatus { state, vault_cause?, account_email?, scopes?, testing_expiry?, expiry_banner, login_pending, login_error?, warnings }` : `account_email` et `scopes` en mémoire du processus qui a fait la connexion, « inconnus » (`null`) après un redémarrage ; `testing_expiry` = échéance du jeton de rafraîchissement et sa provenance (EXF-AUTH-017), `null` si inconnue ; `login_error` et `warnings` : résultat de la dernière action de connexion, qui se termine après `auth_start_login` (lot 2b-2a, 2026-12-11) |
| `auth_start_login` | — | `AuthStatus` : l'URL d'autorisation ne traverse **jamais** l'IPC ; Rust l'ouvre dans le navigateur du système (EXF-IPC-005, EXF-AUTH-005), et `open_external(google_authorize)` la rouvre (décision du 2026-12-11) |
| `auth_submit_redirect` | `{ pasted: string }` | `AuthStatus` |
| `auth_cancel_login`, `auth_logout` | — | `AuthStatus` ; `auth_cancel_login` attend la fin de la connexion : annulée pendant l'échange du code, la connexion obtenue est défaite (révocation, coffre vide), état `disconnected` |
| `auth_import_client_file` | — (sélecteur de fichier **natif** ouvert par Rust ; Rust lit le JSON du client « Desktop », range le secret au coffre et écrit `oauth.client_id` dans `config.toml` ; le secret ne traverse jamais l'IPC ; seul chemin de changement du client OAuth, ENF-SEC-008 ; ajout du 2026-12-11) | `{ outcome: "imported" \| "cancelled", status: AuthStatus }` : sélecteur fermé sans choix → `cancelled`, pas une erreur ; fichier invalide → `CLIENT_FILE_INVALID` sans écho du contenu ; coffre indisponible → `VAULT_*`, configuration inchangée |
| `catalog_get` | `{ refresh: boolean }` | `{ subscription, specs: RuntimeSpecView[], fetched_at, stale? }` : `stale` = erreur de la relecture, les données étant celles de `fetched_at` (hors ligne, ENF-RES-001) |
| `runtime_list` | `{ cursor?, limit ≤ 100 }` (jalon 5, lot D, EXF-IPC-004 : pages triées par identifiant, curseur = dernier identifiant rendu ; chaque page relit la liste, sans cache : arbitrage du lot D) | `{ items: RuntimeView[], next_cursor?, total, fetched_at, stale?, pilot?, pilot_error? }` (jalon 3, ajout du 2026-12-12 : chaque `RuntimeView` porte `pilot?` = `PilotRuntimeView { state, origin, other_installation, creating, countdown?, session_cu?, session_cap_cu?, cap_alert, unknown_rate, unknown_run, stop_reason?, stop_failed?, creation_error?, closure? }`, état vu par le pilotage, et la liste ajoute les runtimes connus du seul pilotage ; `pilot` = `PilotStatusView { verifying, daily, daily_cap_reached, guards_blind?, store_error? }` ; `pilot_error` = `AppError` du pilotage indisponible (base illisible, pas de connexion), la lecture Colab restant servie ; même règle hors ligne que `catalog_get` ; objet plutôt que tableau pour porter l'âge, et la pagination d'EXF-IPC-004 au jalon 4). **Données hors ligne** (catalogue et runtimes) : après `auth_logout`, le client reste le même, elles restent servies avec `stale = NOT_CONNECTED` ; après un **changement de client** (`auth_import_client_file`), elles sont vidées, car le nouveau client peut être un autre compte et les données d'un compte ne s'affichent jamais sous un autre : sans données, `NOT_CONNECTED`, et une lecture commencée avant le changement est écartée (`NOT_CONNECTED`) |
| `runtime_create` | `{ spec_key: { variant, accelerator, shape } }` (valeurs brutes de l'API, 1 à 64 caractères `[A-Za-z0-9_-]` ; confirmation native ouverte par Rust si nécessaire, ENF-SEC-008 ; refus → `NOT_CONFIRMED` ; suppression des données engagée ou faite → `DATA_DELETE_IN_PROGRESS` avant toute confirmation, [03](03-domaine-donnees.md) §7) | `RuntimeView` |
| `runtime_stop` | `{ runtime_id }` (confirmation native pour un runtime `discovered`) | `RuntimeView` |
| `runtime_stop_all` | `{ include_discovered: boolean }` (`true` : chaque `discovered` est arrêté après sa confirmation native, EXF-RTM-008) | `StopAllView { results: StopReport[], discovered: string[], store_error?: AppError }` (jalon 3, décision du 2026-12-12 : objet plutôt que tableau pour porter les `discovered` proposés et l'échec d'écriture de l'arrêt d'urgence, 06 §2) ; `StopReport { runtime_id, outcome: "stopped" \| "stopping" \| "failed" \| "cancellation_pending" \| "timed_out", error?: AppError }` |
| `guard_cancel_countdown` | `{ runtime_id }` (sans compte à rebours → `NO_COUNTDOWN`) | `RuntimeView` |
| `guard_raise_cap` | `{ runtime_id, new_cap_cu }` (`new_cap_cu` fini et > 0, sinon `INVALID_INPUT`) | `RuntimeView` |
| `ui_set_lang` | `{ lang: "fr" \| "en" }` (liste fermée ; envoyée par l'interface au démarrage puis à chaque changement de langue ; ajout du 2026-12-12, ENF-I18N-001) | — : les boîtes natives suivent cette langue |
| `usage_summary` | `{ day }` | `UsageSummary` (jour local et jour futur : 06 §3) |
| `usage_record_balance` | `{ balance_cu }` | `UsageSample` |
| `project_list` | `{ cursor, limit, include_archived }` (`limit` 1 à 100, EXF-IPC-004) | `ProjectPage { items: ProjectView[], next_cursor }` ; `ProjectView { id, name, description, sensitive, output_dir, executor_prompt_id, created_at, updated_at, archived_at }` |
| `project_get` | `{ project_id }` | `ProjectDetailView { project, files: ProjectFileView[] }` ; `ProjectFileView { id, name, local_path, size_bytes, sha256, added_at }` |
| `project_save` | `{ project_id, name, description, sensitive, executor_prompt_id }` (`project_id = null` : création, `executor_prompt_id` alors `null` ; sinon remplacement de ces champs ; **aucun chemin** : un champ `output_dir` est refusé ; règles de 07 §1, décisions du 2026-12-12) | `ProjectView` |
| `project_pick_output_dir` | `{ project_id }` (sélecteur de dossier **natif** ouvert par Rust, puis enregistrement du dossier choisi, recontrôlé ; le chemin ne transite jamais de la webview vers Rust ; ajout du 2026-12-12, EXF-PRJ-003 ; projet contrôlé avant l'ouverture du sélecteur) | `{ project: ProjectView \| null }` : `null` = sélecteur fermé sans choix, rien n'est modifié |
| `project_archive` | `{ project_id }` (ajout du 2026-12-12, EXF-PRJ-001) | `ProjectView` |
| `project_delete` | `{ project_id }` (confirmation native ouverte par Rust avec les volumes, ENF-SEC-008, EXF-PRJ-002 ; refus → `NOT_CONFIRMED`) | `ProjectVolumesView { prompts, prompt_versions, files, runs, artifacts }` supprimés |
| `project_add_file` | `{ project_id }` (sélecteur de fichier **natif** ouvert par Rust ; taille et SHA-256 calculés par Rust, aucun chemin venu de la webview ; ajout du 2026-12-12, EXF-PRJ-005 ; projet contrôlé avant l'ouverture du sélecteur) | `{ file: ProjectFileView \| null }` : `null` = sélecteur fermé sans choix |
| `project_remove_file` | `{ project_id, project_file_id }` (le fichier local n'est jamais touché ; une référence d'un autre projet → `INVALID_INPUT`, décision du 2026-12-12) | — |
| `project_export` / `project_import` | … (jalon 6) | … |
| `prompt_list` | `{ project_id, cursor, limit }` | `PromptPage { items: PromptView[], next_cursor }` ; `PromptView { id, project_id, title, kind, current_version, created_at, archived_at, launch_blockers: ErrorCode[] }` (raisons qui désactivent « Lancer », 07 §1) |
| `prompt_get` | `{ prompt_id, version }` (`version = null` : la dernière) | `PromptDetailView { prompt, version: { version, body, params_schema, created_at }, versions: { version, created_at }[] }` |
| `prompt_save` | `{ prompt_id, project_id, title, kind, body, params_schema }` (`prompt_id = null` : création, `project_id`, `title`, `kind` requis ; sinon nouvelle version `n+1`, ces trois champs `null` ; schéma et corps validés, placement des paramètres des prompts Python compris, fins de ligne normalisées en LF, 07 §2) | `PromptDetailView` |
| `prompt_duplicate` | `{ prompt_id, title }` (ajout du 2026-12-12) | `PromptDetailView` du nouveau prompt, version 1 |
| `prompt_archive` | `{ prompt_id }` (ajout du 2026-12-12) | `PromptView` |
| `prompt_diff` | `{ prompt_id, from, to }` | `PromptDiffView { from, to, lines: { op: "same" \| "added" \| "removed", text }[] }` ; au-delà de 2 000 lignes modifiées → `DIFF_TOO_LARGE` |
| `run_start` | `{ project_id, prompt_id, version, params, file_ids, runtime_id }` (jalon 5, lot D, 2026-12-12 : `params` = objet nom → valeur, un paramètre `files` reçoit la liste des identifiants de références ; `file_ids` = exactement les références des paramètres `files`. Contrôles, dans l'ordre : identifiants, prompt du projet, version, raisons de non-lancement (`OUTPUT_DIR_MISSING`, `NO_EXECUTOR`, `ITEM_ARCHIVED`), exécuteur d'un prompt `text` rendu avec ses seules valeurs par défaut (`EXECUTOR_PARAM_MISSING`, paramètre `param`, 07 §4.2 n° 6), valeurs du schéma (`INVALID_INPUT` : hors schéma, mauvais type, hors bornes, requise sans défaut, fichier absent du projet ou donné deux fois ; `files` dans un `setup`, n° 7), runtime admis (n° 8 : absent → `RUNTIME_UNKNOWN`, autre origine ou autre installation → `RUNTIME_DISCOVERED`, ni `ready` ni `busy` → `RUNTIME_NOT_ACTIVE`), premier envoi d'un projet `sensitive` → confirmation native `confirm.run_upload_sensitive`, refus → `NOT_CONFIRMED`, accord enregistré (ENF-PRIV-004). **Tant que le moteur d'exécution (lot B) n'est pas livré**, un lancement valide rend `RUNS_NOT_AVAILABLE` et aucun run n'est créé) | `RunView` |
| `run_cancel` | `{ run_id }` | `RunView` |
| `run_list` | `{ filter: { project_id?, state? }, cursor?, limit ≤ 100 }` (lot D : du plus récent au plus ancien, curseur opaque) | `RunPage { items: RunView[], next_cursor? }` ; `RunView { id, project_id, prompt_id, prompt_version, runtime_id, kind, executor_prompt_id?, executor_version?, params_json, state, failure_reason?, exit_code?, created_at, started_at?, ended_at?, output_bytes_seen, output_truncated, output_purged, output_lost, estimated_cu? }` |
| `run_get` | `{ run_id }` (ajout du lot D, 2026-12-12) | `RunDetailView { run: RunView, prompt_title, project_name }` |
| `run_output_subscribe` | `{ run_id, from_offset, channel: Channel<OutputBatch> }` (run inconnu → `NOT_FOUND`) | `{ subscription_id }` |
| `run_output_unsubscribe` | `{ subscription_id }` (abonnement inconnu ou déjà fermé → `NOT_FOUND` ; aucun lot n'est émis après le retour) | — |
| `run_output_search` | `{ run_id, query (1 à 200 caractères, texte simple), case_sensitive, cursor? }` (toute la sortie conservée, 100 occurrences par page, curseur = position de l'occurrence suivante) | `{ hits: {offset, line}[], next_cursor? }` : `offset` = position en octets du **début de la ligne**, `line` = extrait d'au plus 256 caractères autour de la première occurrence |
| `run_output_page` | `{ run_id, from_offset, max_bytes de 1 à 1 Mio }` (au-delà → `INVALID_INPUT`, ENF-PERF-009 ; un début dans le trou saute au premier octet conservé ; une page ne traverse jamais le trou) | `OutputBatch` |
| `guard_event_list` | `{ cursor?, limit ≤ 100 }` (ajout du lot D, EXF-IPC-004) | `GuardEventPage { items: { id, at, runtime_id?, kind, detail: [clé, valeur][] }[], next_cursor? }`, du plus récent au plus ancien |
| `settings_get` / `settings_save` | — / `{ testing_project? }` (jalon 2 ; `client_id` refusé en `INVALID_INPUT` : le client OAuth ne change que par `auth_import_client_file`, ENF-SEC-008 ; les autres clés arrivent avec leurs confirmations natives, jalon 3) | `Settings` |
| `doctor_run` | — | `DoctorReport` |
| `data_status` | — (jalon 4, ajout du 2026-12-12 : Paramètres, écran de récupération, ENF-RES-006, EXF-DAT-025) | `DataStatusView { integrity: "not_checked" \| "checking" \| "ok" \| "corrupt" \| "failed", recovery_needed, read_only, sizes: { main_bytes, outputs_bytes, backups_bytes } \| null, backups: BackupView[], open_error? }` ; `BackupView { file_name, kind: "daily" \| "pre_migration", schema_version, taken_at }` ; aucun chemin complet |
| `data_recover` | `{ action: "restore_latest" \| "start_empty" }` (jalon 4, ajout du 2026-12-12, ENF-RES-006 : seulement si la base est corrompue, sinon `RECOVERY_NOT_NEEDED` ; sans sauvegarde → `NO_BACKUP` ; confirmation native ouverte par Rust ; refus → `NOT_CONFIRMED` ; le fichier corrompu est renommé, jamais supprimé) | `DataRecoverOutput { set_aside, restored_from?, status: DataStatusView }` |
| `data_export` | — (sélecteur de dossier **natif** ouvert par Rust ; un nouveau dossier `collabview-export-<horodatage>` y est créé ; format de [03](03-domaine-donnees.md) §7 ; aucun secret ; décision du 2026-12-12, EXF-DAT-024) | `DataExportOutput { exported: { dir_name, rows: Record<table, number>, prompt_files, bytes } \| null }` : `null` = sélecteur fermé sans choix, rien n'est écrit |
| `data_delete_all` | — (refus `RUNTIMES_ACTIVE` si un runtime créé par l'application est actif ou en cours de création, revérifié après la confirmation, admission des créations fermée ; confirmation native ouverte par Rust avec les volumes ; refus → `NOT_CONFIRMED` ; règles de [03](03-domaine-donnees.md) §7 ; décision du 2026-12-12, EXF-DAT-024) | `DataDeleteOutput { removed: DeletedItemView[], failed: DeletedItemView[], complete }` ; `DeletedItemView { kind, name, bytes }` ; compte rendu dans une boîte native, puis l'application se ferme |
| `pick_directory` | `{ purpose: "output_dir" }` | `{ path? }` (sélecteur natif, dossiers seulement) |
| `reveal_artifact_dir` | `{ run_id }` | — (ouvre le dossier, confiné au dossier de sortie du projet) |
| `open_external` | `{ link: ExternalLink }` (énuméré fermé, EXF-IPC-005 ; format de fil en snake_case : `"google_authorize"`, `"google_permissions"`, `"cloud_console_guide"`) | — |
| `notice_list` | `{}` | `AppNotice[]` : modes dégradés actifs, dans l'ordre d'apparition (synchronisation initiale de l'interface, ajout du 2026-12-11) |
| `update_check` / `update_apply` | — | `UpdateStatus` |

Fermeture de la fenêtre (jalon 3, ENF-CNC-002, ENF-CNC-003) : aucune commande ; Rust intercepte la demande de fermeture, ouvre la boîte native de choix (arrêter, laisser tourner, annuler ; fermée sans choix : annuler), arrête les runtimes dans le budget de 20 s puis enregistre l'heure de fermeture (EXF-RTM-031). Les boîtes natives sont dans la langue choisie dans l'interface, transmise par `ui_set_lang` ; avant la première transmission, Rust applique la règle de `detectLang` (première locale `fr` ou `en` de la liste des locales du système, sinon `en`). Textes des catalogues (`confirm.*`, `exit.*`) ; décision du 2026-12-12.

Toute commande renvoie `Result<T, AppError>` ([02](02-architecture.md) §4). Heures sur le fil : millisecondes depuis l'époque Unix (UTC) ; noms de champs en snake_case.

### Événements (`emit`)

| Événement | Charge utile |
|---|---|
| `auth://state` | `AuthStatus` |
| `runtime://state` | `RuntimeView` |
| `run://state` | `RunView` |
| `guard://alert` | `GuardAlert { kind, runtime_id?, countdown_s?, measured?, threshold? }` : `kind` = nature du `GuardEvent` (06 §4) ; `measured` et `threshold` en texte, tels qu'enregistrés dans le `GuardEvent` (jalon 3, précision du 2026-12-12) |
| `transfer://progress` | `{ run_id, file, done_bytes, total_bytes, rate_bps }` |
| `app://notice` | `AppNotice = { level, code, messageKey, params, active }` (modes dégradés). `active: true` : mode activé ; `active: false` : mode levé, bandeau retiré (ajout du 2026-12-11). L'interface écoute d'abord l'événement, puis lit `notice_list` ; les annonces reçues entre-temps sont appliquées après la lecture. |

La sortie en direct passe par un `tauri::ipc::Channel<OutputBatch>` dédié, regroupé toutes les 100 ms ou 64 Kio (offsets définis par EXF-RUN-014). Un abonnement est fermé par `run_output_unsubscribe`, par `dispose()` ou à la fermeture de la fenêtre.

**`OutputBatch` (forme décidée au lot D, 2026-12-12)** : `{ run_id, offset, next_offset, lines: { offset, text, complete }[], gap?: {from, to}, accelerated, end }`. Le texte est déjà décodé par Rust (UTF-8 avec remplacement, séquences d'échappement retirées, caractères de contrôle et de direction neutralisés, EXF-RUN-004) et découpé en **morceaux de ligne** positionnés en octets, plutôt qu'un `text` brut : la recherche place ses occurrences et le trou retire ses lignes sans recalcul côté interface. `complete = false` : la ligne continue dans le morceau suivant (ligne de plus de 16 Kio, ou texte sans fin de ligne). `next_offset` : où reprendre la lecture (une séquence incomplète en fin de lot est reportée). `gap` : bornes **actuelles** du trou unique. `end` : fin de la sortie reçue. `accelerated` : lot fusionné (voir ci-dessous).

**Contre-pression (lot D, ENF-PERF-005)** : la sortie n'est jamais gardée en mémoire entre l'écrivain et l'interface. L'écrivain (suivi des runs, lot B) écrit le morceau dans `outputs.sqlite3`, avance `output_bytes_seen`, puis signale le run ; chaque abonnement a son émetteur, qui relit la base depuis sa position au plus toutes les 100 ms par lots de 64 Kio. En retard de plus d'un lot, il fusionne jusqu'à 1 Mio (`accelerated = true`, l'interface affiche « sortie accélérée ») ; resté derrière la sortie conservée, il saute le trou. L'interface applique les lots reçus une fois par image (`requestAnimationFrame`) et affiche aussi « sortie accélérée » quand plusieurs lots arrivent dans la même image. Un envoi en échec (canal rompu) ou la destruction de la fenêtre (`WindowEvent::Destroyed`) libère l'abonnement côté Rust (EXF-IPC-006).

**Vue de la sortie (lot D)** : liste virtualisée à hauteur de ligne fixe (au plus 2 000 lignes dans le DOM, EXF-UI-006), lignes affichées coupées à 4 096 caractères, 100 000 lignes au plus en mémoire (les plus anciennes sont oubliées, la recherche porte toujours sur toute la sortie conservée), un marqueur « n octets non conservés » à la place du trou. Le défilement automatique s'arrête dès que l'utilisateur remonte (molette, flèche haut, `Page préc.`, `Début`, barre de défilement) ; bouton « Suivre la sortie » (`aria-pressed`) et touche `Fin` pour le reprendre. La recherche ouvre une page de 64 Kio à partir de la ligne trouvée (« Retour au direct » revient à la vue en direct) ; `Entrée`/`Maj+Entrée` (et `F3`) passent d'une occurrence à l'autre, `Ctrl+F` place le curseur dans le champ de recherche. Raccourci `N` (hors champ de saisie) : nouveau run (formulaire du prompt affiché, sinon liste des projets), ENF-ACC-002.

**Lancement (lot D)** : « Lancer » (sans raison de non-lancement) ouvre `#/launch/<projet>/<prompt>` : formulaire généré depuis le schéma (EXF-RUN-013 : texte, entier et nombre bornés, booléen, énuméré, fichiers du projet filtrés par extension et bornés en nombre ; valeurs par défaut ; aide tirée de `description` reliée par `aria-describedby`), choix du runtime parmi les runtimes admis (07 §4.2 n° 8), problèmes listés et reliés au bouton désactivé. Le bouton ouvre une fenêtre de confirmation modale (EXF-RUN-001) qui résume prompt, version, paramètres, fichiers envoyés, runtime et coût horaire estimé ; « Annuler » ou `Échap` ferme sans rien envoyer ; « Lancer » appelle `run_start`, dont l'erreur s'affiche telle quelle.

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-IPC-001 | DOIT | Toutes les entrées IPC sont validées côté Rust (types, bornes, identifiants existants) ; l'interface n'est pas une frontière de confiance. | [test] Tests : entrées hors bornes → `INVALID_INPUT`. | 2 |
| EXF-IPC-002 | DOIT | Aucun secret ne traverse l'IPC (ni jeton OAuth, ni jeton court, ni `connectionInfo.url`). | [test] Test : sérialisation de tous les types IPC → absence des champs ; revue des types générés. | 2 |
| EXF-IPC-003 | DOIT | Les types TS sont générés et vérifiés en CI. | [ci] Job CI. | 2 |
| EXF-IPC-004 | DOIT | Toutes les commandes `*_list` (projets, prompts, runs, runtimes, artefacts, `GuardEvent`) sont paginées par curseur (limite ≤ 100). | [test] Test : 250 éléments → 3 pages, sans doublon ni manque ; `limit = 101` → `INVALID_INPUT`. **Jalon 4** (décision du 2026-12-12, critère découpé par jalon) : `project_list` et `prompt_list`, chacun sur 250 éléments. **Runs, artefacts, runtimes et `GuardEvent` reportés au jalon 5** : runs et artefacts n'existent qu'au jalon 5 ; aucune commande ne liste encore les `GuardEvent` ; `runtime_list` n'est pas borné par construction (il rend tous les runtimes vus par Colab, y compris ceux d'autres installations, en plus de ceux du pilotage), donc il sera paginé au jalon 5 avec les listes d'historique. Critère complet exigé alors. **État au lot D (2026-12-12) : preuve partielle** (`partial_ipc_004_*`) : projets, prompts, runs et `GuardEvent` paginés par les services ; restent le volet des artefacts (lot C) et le service `runtime_list` sur faux Colab (seul le découpage en pages est testé). | 4 |
| EXF-IPC-005 | DOIT | Les actions système passent par des commandes Rust dédiées, et non par des permissions de plugin données à la webview (objection A-06) : `pick_directory` (sélecteur natif de dossier), `reveal_artifact_dir` (chemin confiné au dossier de sortie du projet), `open_external` avec un énuméré fermé `ExternalLink` ∈ {`google_authorize` (URL générée par `collabview-auth` ; `LOGIN_NOT_STARTED` sans connexion en cours), `google_permissions` (`https://myaccount.google.com/permissions`), `cloud_console_guide` (`https://console.cloud.google.com/`)} (valeurs sur le fil en snake_case). Le lien vers la documentation du projet est retiré tant qu'aucune documentation publique n'existe (décision du 2026-12-11 : le dépôt est privé). | [test] Test : chaque valeur de l'énuméré → URL attendue ; une URL libre ne peut pas être transmise (le type ne le permet pas) ; `reveal_artifact_dir` d'un run d'un autre dossier → refus. | 2 |
| EXF-IPC-006 | DOIT | `run_output_unsubscribe` ferme le canal ; un canal dont la fenêtre est fermée est détecté et libéré côté Rust. | [test] Test : abonnement, désabonnement → plus aucun lot émis ; fermeture de fenêtre → abonnement libéré. | 5 |

## 5. Sécurité de l'interface

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-UIS-001 | DOIT | CSP : `default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src ipc: http://ipc.localhost; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`. | [test] Test : la configuration Tauri contient exactement cette politique ; un script en ligne injecté en test n'est pas exécuté. | 2 |
| ENF-UIS-002 | DOIT | Capabilities de la webview (texte révisé en passe 2, objection A-06) : uniquement les commandes du §4 et `core:event` (écoute). Au lot 2a : `open_external`, `pick_directory`, `reveal_artifact_dir`, `notice_list`, `core:event:allow-listen`, `core:event:allow-unlisten`. **Aucune** permission de plugin côté webview : `dialog` et `opener` sont utilisés seulement depuis Rust, par les commandes de EXF-IPC-005. Aucun plugin `fs`, `shell`, `http`. | [test] Test : le fichier de capabilities est comparé à une liste attendue exhaustive ; une permission supplémentaire fait échouer le test. | 2 |
| ENF-UIS-003 | DOIT | Interdits dans `ui/` : `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document.write`, `eval`, `new Function`. Texte affiché par `textContent`. | [ci] Lint CI (recherche statique) bloquant. | 2 |
| ENF-UIS-004 | DOIT | La fenêtre ne navigue jamais hors de l'application ; un lien externe s'ouvre dans le navigateur du système après vérification de la liste autorisée. | [test] Test e2e : tentative de navigation → bloquée. | 2 |
| ENF-UIS-005 | PEUT | Modèle d'isolation Tauri activé si compatible avec les budgets de performance. | [consigné] Mesure de l'impact sur ENF-PERF-001 et ENF-PERF-004 au jalon 1, décision consignée dans un ADR. | 2 |
