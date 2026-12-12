# 03 — Domaine et données

## 1. Entités

Noms de code (anglais) utilisés partout dans la spécification, le code et l'IPC.

| Entité | Rôle | Persistée |
|---|---|---|
| `AuthState` | État de la connexion Google | non (dérivé du coffre et du dernier échange) |
| `Subscription` | Niveau d'abonnement Colab (`free`, `pro`, `pro_plus`, `unspecified`) | non (cache mémoire, 10 min) |
| `RuntimeSpec` | Type de runtime : `variant`, `accelerator`, `shape`, `eligible` | non (cache mémoire, 10 min) |
| `RuntimeSession` | Un runtime Colab connu de l'application (type Rust `RuntimeRecord`, table `runtime_session` ; le nom `RuntimeSession` est pris par le port Jupyter, 02 §2) | oui |
| `CostRate` | Coût estimé en CU/h par couple (accélérateur, forme) | configuration |
| `UsageSample` | Solde de CU saisi ou lu, horodaté | oui |
| `GuardEvent` | Action ou alerte d'un garde-fou (arrêt, confirmation, dépassement) | oui |
| `Project` | Regroupe prompts, fichiers, exécutions | oui |
| `Prompt` / `PromptVersion` | Modèle paramétrable versionné | oui |
| `ProjectFile` | Référence à un fichier local d'entrée | oui |
| `Run` | Une exécution sur un runtime | oui |
| `RunOutputChunk` | Morceau de sortie conservé | oui |
| `Artifact` | Fichier produit récupéré, avec empreinte | oui |

Correspondance avec l'API (fait sourcé, document de découverte v1beta, révision 20261210) : `RuntimeSpec.key` = `{variant: VARIANT_CPU|VARIANT_GPU|VARIANT_TPU, accelerator: string ("NONE" pour CPU), shape: SHAPE_STANDARD|SHAPE_HIGHMEM}` ; `Subscription.tier` = `SUBSCRIPTION_TIER_FREE|PRO|PRO_PLUS|UNSPECIFIED`. Une valeur d'énumération inconnue est conservée sous la forme `unknown(<valeur brute>)` et signalée en `WARN` (pas d'échec, pas de valeur inventée).

## 2. Invariants

| ID | Niv. | Invariant | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-DAT-001 | DOIT | Un `RuntimeSession` a un `runtime_id` conforme à la règle de l'API (1 à 63 caractères, minuscules, chiffres, tirets, commence par une lettre, finit par une lettre ou un chiffre). Les identifiants générés par l'application ont la forme `cv-<installation>-<ulid en minuscules>` : 3 + 8 + 1 + 26 = 38 caractères (sous la limite de 63), commence par la lettre `c`, finit par un caractère de l'ULID (lettre ou chiffre), uniquement des minuscules, chiffres et tirets ; où `<installation>` est l'identifiant d'installation de EXF-DAT-008. | [test] Test de propriétés : tout identifiant généré respecte la règle ; tout identifiant non conforme est refusé par le constructeur. | 1 |
| EXF-DAT-002 | DOIT | Un `Run` référence un `RuntimeSession` et une `PromptVersion` existants ; la version est figée (jamais modifiée après création du run). | [test] Contrainte SQL + test : modification d'une `PromptVersion` utilisée → refus. | 4 |
| EXF-DAT-003 | DOIT | Une `PromptVersion` est immuable ; modifier un prompt crée la version `n+1`. | [test] Test : `update` → nouvelle ligne, ancienne inchangée. | 4 |
| EXF-DAT-004 | DOIT | Un `Artifact` porte sa taille et son SHA-256 calculés localement ; s'il existe une empreinte côté runtime, elles concordent, sinon l'artefact est marqué `corrupt`. | [test] Test : empreinte distante falsifiée → état `corrupt`, erreur visible. | 5 |
| EXF-DAT-005 | DOIT | Les transitions d'état ne suivent que les arcs des machines §3 ; toute autre transition est une `DomainError::IllegalTransition` journalisée en `ERROR`. | [test] Tests de propriétés : séquences aléatoires d'événements → jamais d'état hors graphe ; les arcs de rattachement `requested → starting` et `failed → starting` sont acceptés, et `stopped → starting` est refusé (`IllegalTransition`). | 1 |
| EXF-DAT-008 | DOIT | **Identifiant d'installation** (passe 2, R-4) : 8 caractères `[a-z0-9]` tirés au hasard au premier lancement, stockés dans le fichier `installation-id` du dossier de configuration, **hors des bases et des sauvegardes**, si bien qu'une restauration ne le change pas. `data_delete_all` le conserve. Fichier absent alors que des données existent → nouvel identifiant, avec un `WARN` et un bandeau qui annonce que les anciens runtimes `cv-` seront traités comme `discovered`. | [test] Restauration d'une sauvegarde → identifiant inchangé ; deux installations → identifiants différents ; suppression du fichier → nouvel identifiant + bandeau. | 3 |
| EXF-DAT-006 | DOIT | Les horodatages sont stockés en UTC (RFC 3339, millisecondes) et affichés dans le fuseau local. | [test] Test : aller-retour stockage/affichage sur deux fuseaux. | 4 |
| EXF-DAT-007 | DOIT | Les durées en cours (comptes à rebours, inactivité, délais, coût du runtime pendant la session) sont mesurées avec l'horloge **monotone** du port `Clock`. L'heure murale ne sert qu'à la persistance et au « jour local ». Une durée calculée à partir d'heures murales persistées (après redémarrage) qui serait négative est ramenée à 0, avec un `WARN`. | [test] Test avec horloge simulée : saut de l'heure murale de −10 min pendant une session → aucune durée négative, compte à rebours inchangé. | 1 |

## 3. Machines à états

### 3.1 Connexion (`AuthState`)

**Amendé le 2026-12-11 (lot 1d)** pour décrire les transitions réelles du service du lot 1c (`crates/auth/src/service.rs`), validé contre Google le 2026-12-11. Code : `collabview_core::state` ; tout changement passe par `collabview_auth::transition`, qui journalise un refus en `ERROR` (EXF-DAT-005).

```mermaid
stateDiagram-v2
  [*] --> vault_unavailable : sonde du coffre en échec
  [*] --> not_configured : coffre disponible, oauth.client_id vide
  [*] --> connected : jeton de rafraîchissement au coffre
  [*] --> disconnected : aucun jeton au coffre
  not_configured --> vault_unavailable : coffre absent ou verrouillé
  disconnected --> connected : connexion réussie (ou rafraîchissement réussi d'un jeton écrit par un autre processus)
  disconnected --> vault_unavailable : coffre absent ou verrouillé
  connected --> disconnected : « Se déconnecter », ou début d'une reconnexion (ancien jeton révoqué, EXF-AUTH-014)
  connected --> reauth_required : invalid_grant au rafraîchissement
  connected --> vault_unavailable : coffre absent ou verrouillé
  reauth_required --> connected : « Se reconnecter » réussi (ou jeton plus récent au coffre)
  reauth_required --> disconnected : « Se déconnecter », ou début d'une reconnexion (ancien jeton révoqué, EXF-AUTH-014)
  reauth_required --> vault_unavailable : coffre absent ou verrouillé
  vault_unavailable --> not_configured : nouvelle sonde réussie (« Se connecter »), client non configuré ; ou « Se déconnecter » réussi
  vault_unavailable --> disconnected : nouvelle sonde réussie, aucun jeton ; ou « Se déconnecter » réussi
  vault_unavailable --> connected : nouvelle sonde réussie avec jeton, connexion ou rafraîchissement réussis
  vault_unavailable --> reauth_required : invalid_grant au rafraîchissement
```

Règles et différences avec la version précédente :

- **Pas d'état `authorizing`** : une connexion en cours est une opération (`PendingLogin` : écoute de bouclage, attente de 5 min), pas un état. Annulation, délai, `state` invalide ou scope refusé ne changent pas l'état ; seule une connexion réussie le change (vers `connected`).
- **Reconnexion** (amendement du 2026-12-11, EXF-AUTH-014) : s'il y a un jeton au coffre, le début de la connexion le révoque et supprime l'entrée **avant** l'autorisation, car chez Google une révocation détruit aussi les jetons émis après elle (constaté le 2026-12-11, CONNAISSANCES). L'état passe alors à `disconnected` par les arcs existants `connected → disconnected` et `reauth_required → disconnected` ; une reconnexion annulée, expirée ou refusée laisse donc l'application `disconnected`. Aucun arc nouveau.
- **État initial** : le résultat de la sonde du coffre au démarrage, sans transition.
- **Pas d'arc `not_configured → disconnected`** (« client OAuth saisi ») : le service est construit avec sa configuration ; un nouveau client OAuth donne un nouveau service, dont l'état initial vient de la sonde. « Se déconnecter » sans client configuré laisse l'état `not_configured`.
- **`vault_unavailable`** est un seul état ; un changement de sa cause (absent, verrouillé, erreur) n'est pas une transition.
- **Arc refusé, par exemple `disconnected → reauth_required`** : un jeton écrit par un autre processus et refusé par Google (`invalid_grant`) est supprimé du coffre, et l'état reste `disconnected` (erreur `IllegalTransition` rendue à l'appelant, `ERROR` au journal).

### 3.2 Runtime (`RuntimeSession.state`)

**Fait sourcé** : la ressource `Runtime` de l'API n'a **aucun champ d'état** (seulement `name`, `runtimeSpec`, `version`, `connectionInfo`). Les états ci-dessous sont donc **dérivés localement** (choix de conception) à partir de : l'opération de création, la présence dans `runtimes.list`, et la réponse du serveur Jupyter.

```mermaid
stateDiagram-v2
  [*] --> requested : enregistré AVANT l'appel create
  requested --> starting : Operation.done sans erreur, ou rattachement (rejeu, list/get)
  requested --> failed : Operation.error / refus
  starting --> ready : GET /api/status répond 200 (voir note)
  starting --> failed : délai de démarrage dépassé (puis delete)
  ready --> busy : un Run démarre
  busy --> ready : plus aucun Run actif
  ready --> unreachable : Jupyter injoignable après rafraîchissement du jeton
  busy --> unreachable
  unreachable --> ready : Jupyter de nouveau joignable
  ready --> stopping : arrêt (utilisateur, garde-fou)
  busy --> stopping
  unreachable --> stopping
  stopping --> stopped : delete confirmé
  ready --> lost : absent de runtimes.list sans delete de notre part
  busy --> lost
  unreachable --> lost
  lost --> ready : de nouveau présent dans runtimes.list (réapparition, 06 §5)
  stopped --> [*]
  failed --> starting : rattachement par la réconciliation (runtime trouvé dans runtimes.list)
```

**Reporté du jalon 3 (décisions du 2026-12-11, branchement de la base au 2026-12-12)** :
- **Seul `stopped` est final.** Un `lost` de nouveau présent repasse `ready` (06 §5 : `stop_reason` et `stopped_at` effacés, `GuardEvent` `reclassified` avec `from = lost`) ; un `failed` peut être rattaché (`failed → starting`). `lost` et `failed` ne comptent pas comme actifs (index `runtime_active`, plafond de EXF-RTM-007) tant que la réconciliation ne les a pas fait revenir.
- **`stopped_at` est renseigné à l'entrée en `failed`** (fin de la période comptée, 06 §3) ; une suppression confirmée ensuite le reporte à l'heure de la suppression.
- **Opération enregistrée inconnue de Colab** (404 sur `operations.wait`) **et runtime absent de `runtimes.list`** : fenêtre de création close (`maintenant − requested_at ≥ creation_timeout_min`), le `requested` passe `failed` avec `stop_reason = creation_failed` et libère sa place (EXF-RTM-007) ; fenêtre ouverte, il reste `requested` et la réconciliation suivante le revoit. Aucun `POST` dans les deux cas (06 §2).
- **Écrit avant l'action** (06 §2) : l'enregistrement `requested` (`request_id`, `requested_at`) avant le `POST` ; `stop_reason` et `stopping` avant le `delete` ; `stop_reason` (et `operation_name`, écrit dès la réponse du `POST`) avant la réponse à un arrêt global ; chaque `GuardEvent` avant l'action distante ou la réponse qui le suit. Les lignes et les `GuardEvent` d'un même message du pilotage sont écrits **dans une seule transaction** (`PilotWriteRepo::commit_batch`, 02 §2 ; décision du 2026-12-12) : tout ou rien. Une écriture en échec est une erreur explicite : l'action distante n'est pas lancée. **Exception (décisions du 2026-12-12)** : l'arrêt d'urgence (EXF-CST-014) et la fermeture de l'application (`app_exit`) lancent leurs `delete` avant l'écriture et même si elle échoue ; l'exception tient à l'arrêt en cours, pas au motif enregistré. L'erreur est journalisée en `ERROR`, publiée et rendue dans le rapport de l'arrêt. Au redémarrage, une ligne restée `ready`/`busy` dont le runtime a disparu est classée `lost`/`external` et n'est jamais recréée (06 §2, §5).

**Critère de santé de Jupyter** (note ajoutée en v0.6, constaté le 2026-12-11 (CONNAISSANCES) ; [04](04-integration-colab.md) §3, §3.1 et §4) :
- `starting → ready` : `GET {url}/api/status` répond **200**, comme constaté sur un runtime neuf. Un **500** de `/api/status` n'est **pas** un échec à lui seul : il a été constaté après des coupures de WebSocket, avec l'ancien comme avec un nouveau jeton, alors qu'une exécution a réussi juste après. La sonde continue donc jusqu'au délai de démarrage (06 §2).
- `ready`/`busy → unreachable` : décidé par les requêtes que l'application fait réellement (04 §4) : second 404 à corps vide après rafraîchissement du jeton, ou erreur réseau ou 5xx persistante après les relances d'ENF-COL-001 ; **jamais** par un 500 de `/api/status` seul, ni par un 500 de `GET /api/kernels/{id}` juste après la fermeture d'une WebSocket.
- **Précisions du 2026-12-12 (ENF-RES-012, choix signalés)** : la règle est pure (`collabview_core::runtime::after_jupyter_failure` et `after_jupyter_answer`). Un délai dépassé (`Timeout`, ENF-COL-004) après les relances **est** compté comme échec persistant : c'est en pratique une erreur réseau (décision du 2026-12-12). `unreachable → ready` dès que Jupyter répond à une requête de l'application (un 404 HTML « fichier absent » est une réponse). Au jalon 3, la seule requête de l'application à un runtime `ready` est la lecture unique d'EXF-RTM-010 ; elle passe par le `RuntimeSupervisor` (rafraîchissement du jeton court puis un seul rejeu sur un 404 à corps vide, EXF-COL-006). Aucune sonde périodique ne vérifie le retour de Jupyter (EXF-RTM-022) : un runtime `unreachable` le reste jusqu'à la prochaine requête qui aboutit (runs, jalon 5). **Décidé le 2026-12-12** : une lecture unique d'EXF-RTM-010 en échec n'est pas relancée ; statu quo jusqu'au jalon 5. **Décidé le 2026-12-12** : un runtime `unreachable` n'a pas son arrêt à l'inactivité suspendu par l'échec de cette lecture (06 §5). Un échec du **rafraîchissement** du jeton court (`runtimes.get` en erreur, donc Colab et non Jupyter) ne change pas l'état du runtime : la réconciliation tranche (`lost` si le runtime a disparu). Le passage en `unreachable` est un `WARN` et lève le bandeau `RUNTIME_UNREACHABLE` ; la ligne `doctor` de ce cas n'est pas encore livrée (ligne « runtimes actifs et garde-fous », jalon 4).
- **À VÉRIFIER** : critère de remplacement quand `/api/status` répond 500 alors que le runtime reste utilisable. Durée de ce 500 non relevée. Piste **non vérifiée** : une lecture par l'API `contents`. D'ici là, un runtime **rattaché** (`requested → starting` ou `failed → starting`) dont `/api/status` resterait à 500 atteindrait le délai de démarrage.

`origin` ∈ {`app`, `discovered`} : un runtime présent dans `runtimes.list` mais inconnu de la base est enregistré `discovered`, sauf s'il porte le préfixe réservé `cv-<installation>-` de cette installation, auquel cas il est classé `app` (EXF-RTM-009, voir [06](06-runtimes-couts.md) §5).
`stop_reason` ∈ {`user`, `idle`, `session_cap`, `daily_cap`, `emergency`, `app_exit`, `external`, `creation_failed`, `preventive`} (liste fermée, 06 §2 ; `preventive` : arrêt préventif avant perte d'autorisation, EXF-CST-018).

### 3.3 Exécution (`Run.state`)

```mermaid
stateDiagram-v2
  [*] --> pending
  pending --> uploading : runtime ready ou busy, et place libre (EXF-RUN-007)
  uploading --> running : processus lancé (pid reçu)
  running --> collecting : status.json contient exit_code
  collecting --> succeeded : exit_code = 0 et artefacts vérifiés
  collecting --> failed : exit_code ≠ 0 ou artefact corrompu
  pending --> cancelled
  uploading --> cancelling
  running --> cancelling : « Annuler »
  cancelling --> cancelled : processus terminé
  uploading --> failed : erreur de transfert non relançable
  running --> interrupted : runtime lost / stopped
  pending --> interrupted
  uploading --> interrupted
  collecting --> interrupted
  pending --> failed : launch_error (décision du 2026-12-12)
  cancelling --> collecting : processus fini de lui-même avant le signal (décision du 2026-12-12)
  cancelling --> interrupted : runtime lost / stopped (décision du 2026-12-12)
```

**Arcs ajoutés le 2026-12-12 (jalon 5, lot A0, décisions du porteur du projet ; `collabview_core::state::RunState`, tests `exf_dat_005_*`)** :
- `pending → failed` (`failure_reason = launch_error`) : lancement impossible avant tout envoi (par exemple `setup` en échec, EXF-RUN-002 (e)).
- `cancelling → collecting` : `status.json` porte une issue autre que `cancelled` (le processus a fini avant le signal) ; la collecte se déroule normalement ([07](07-projets-prompts-execution.md) §4.2).
- `cancelling → interrupted` : runtime perdu pendant l'annulation.
- Une annulation pendant `collecting` est **refusée** : aucun arc `collecting → cancelling` ni `collecting → cancelled`.
- Écriture en base : `RunRepo::transition` vérifie l'arc, puis l'applique seulement si l'état en base est encore l'état attendu (comparaison et écriture dans une transaction ; sinon `Constraint`, rien d'écrit). `failure_reason` est obligatoire vers `failed` et interdite ailleurs.
- **Raison d'échec propre à l'arc** (décision D2 de la relecture du 2026-12-12, jalon 5, lot C ; `FailureReason::admitted_from`, test `exf_dat_005_failure_reason_must_match_the_arc`) : `pending → failed` n'admet que `launch_error` ; `uploading → failed` : `upload_error` (transfert non relançable) ou `launch_error` (pid jamais reçu, EXF-RUN-012, EXF-RUN-015) ; `collecting → failed` : `exit_code`, `timeout`, `upload_error` (entrée refusée par le lanceur, EXF-RUN-011), `download_error`, `artifact_corrupt`. Toute autre paire → `InvalidInput` (champ `failure_reason`), rien d'écrit.

`failure_reason` ∈ {`exit_code`, `timeout`, `upload_error`, `download_error`, `artifact_corrupt`, `launch_error`}. Au redémarrage de l'application, un run `running` dont le runtime est toujours `ready`/`busy` **reprend son suivi** (lecture du journal distant à partir du dernier octet conservé) ; sinon il passe `interrupted`.

## 4. Schéma SQLite (migration 0001 ; migration 0002 en §4.1)

Fichiers : `<dossier de données de l'OS>/collabview/collabview.sqlite3` (métadonnées, sauvegardé) et `outputs.sqlite3` (morceaux de sortie, non sauvegardé, EXF-DAT-026). `PRAGMA journal_mode=WAL; foreign_keys=ON; busy_timeout=5000; auto_vacuum=INCREMENTAL`.

```sql
CREATE TABLE project (
  id TEXT PRIMARY KEY,                   -- ULID
  name TEXT NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 120),
  description TEXT NOT NULL DEFAULT '',
  sensitive INTEGER NOT NULL DEFAULT 0,  -- données personnelles (voir 09 §5)
  executor_prompt_id TEXT REFERENCES prompt(id),
  output_dir TEXT,                       -- dossier local des artefacts
  max_run_minutes INTEGER NOT NULL DEFAULT 360,
  setup_params_json TEXT NOT NULL DEFAULT '{}',  -- valeurs des paramètres du prompt setup (EXF-RUN-002)
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT
);
CREATE TABLE prompt (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
  title TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('code','text','setup')),
  current_version INTEGER NOT NULL,
  created_at TEXT NOT NULL, archived_at TEXT,
  UNIQUE (project_id, title)
);
CREATE TABLE prompt_version (
  prompt_id TEXT NOT NULL REFERENCES prompt(id) ON DELETE CASCADE,
  version INTEGER NOT NULL CHECK (version >= 1),
  body TEXT NOT NULL CHECK (length(body) <= 1048576),
  params_schema TEXT NOT NULL,           -- JSON, voir 07 §2
  created_at TEXT NOT NULL,
  PRIMARY KEY (prompt_id, version)
);
CREATE TABLE project_file (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
  local_path TEXT NOT NULL, size_bytes INTEGER NOT NULL, sha256 TEXT NOT NULL,
  added_at TEXT NOT NULL, UNIQUE (project_id, local_path)
);
CREATE TABLE runtime_session (
  id TEXT PRIMARY KEY,                   -- = runtime_id Colab
  origin TEXT NOT NULL CHECK (origin IN ('app','discovered')),
  variant TEXT NOT NULL, accelerator TEXT NOT NULL, shape TEXT NOT NULL,
  request_id TEXT,                       -- UUID4 envoyé à create (idempotence)
  operation_name TEXT,
  state TEXT NOT NULL CHECK (state IN ('requested','starting','ready','busy','unreachable',
                                       'stopping','stopped','lost','failed')),
  stop_reason TEXT CHECK (stop_reason IN ('user','idle','session_cap','daily_cap','emergency',
                                          'app_exit','external','creation_failed','preventive')),
  requested_at TEXT,                     -- NULL pour un runtime discovered (date inconnue)
  first_seen_at TEXT NOT NULL,           -- première observation (= requested_at pour origin app)
  ready_at TEXT,
  stopped_at TEXT,                       -- delete confirmé, fin constatée, ou entrée en failed
  last_activity_at TEXT NOT NULL,
  rate_cu_per_hour REAL,                 -- figé à la création ; NULL = coût inconnu (06 §3)
  confirmed_expensive INTEGER NOT NULL DEFAULT 0,
  session_cap_cu REAL,                   -- plafond de session relevé pour ce runtime, en CU (EXF-CST-012) ; NULL = configuration
  stopping_since TEXT,                   -- passage en stopping ; NULL si jamais passé en stopping
  CHECK (origin = 'discovered' OR requested_at IS NOT NULL),
  -- un arrêt confirmé est daté (décision du 2026-12-12) : sans stopped_at, le
  -- coût compterait jusqu'à maintenant, à chaque redémarrage
  CHECK (state <> 'stopped' OR stopped_at IS NOT NULL)
);
CREATE TABLE setup_status (              -- succès du prompt setup par runtime (07 §2)
  runtime_id TEXT NOT NULL REFERENCES runtime_session(id) ON DELETE CASCADE,
  prompt_id TEXT NOT NULL, prompt_version INTEGER NOT NULL,
  params_sha256 TEXT NOT NULL,           -- empreinte des valeurs de paramètres (JSON canonique)
  run_id TEXT NOT NULL REFERENCES run(id) ON DELETE CASCADE,
  state TEXT NOT NULL CHECK (state IN ('running','succeeded','failed')),
  PRIMARY KEY (runtime_id, prompt_id, prompt_version, params_sha256)
);
CREATE TABLE pending_output_purge (      -- sorties à supprimer dans outputs.sqlite3 (EXF-DAT-028)
  run_id TEXT PRIMARY KEY, queued_at TEXT NOT NULL
);
CREATE TABLE run (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES project(id),
  prompt_id TEXT NOT NULL, prompt_version INTEGER NOT NULL,
  runtime_id TEXT NOT NULL REFERENCES runtime_session(id),
  params_json TEXT NOT NULL,
  state TEXT NOT NULL, failure_reason TEXT, exit_code INTEGER,
  created_at TEXT NOT NULL, started_at TEXT, ended_at TEXT,
  output_bytes_seen INTEGER NOT NULL DEFAULT 0,
  output_truncated INTEGER NOT NULL DEFAULT 0,
  output_purged INTEGER NOT NULL DEFAULT 0,   -- EXF-DAT-025 (plafond global ou rétention)
  output_lost INTEGER NOT NULL DEFAULT 0,     -- EXF-DAT-026 (outputs.sqlite3 perdu)
  estimated_cu REAL,
  FOREIGN KEY (prompt_id, prompt_version) REFERENCES prompt_version(prompt_id, version)
);
-- run_output_chunk est dans un fichier séparé, outputs.sqlite3 (EXF-DAT-026) :
-- CREATE TABLE run_output_chunk (
--   run_id TEXT NOT NULL,                -- pas de clé étrangère entre fichiers ; purge par la tâche de rétention
--   seq INTEGER NOT NULL, byte_offset INTEGER NOT NULL, data BLOB NOT NULL,
--   PRIMARY KEY (run_id, seq)
-- );
CREATE TABLE artifact (
  id TEXT PRIMARY KEY,
  run_id TEXT NOT NULL REFERENCES run(id) ON DELETE CASCADE,
  remote_path TEXT NOT NULL, local_path TEXT,
  size_bytes INTEGER NOT NULL, sha256 TEXT, remote_sha256 TEXT,
  state TEXT NOT NULL CHECK (state IN ('listed','downloading','verified','corrupt','failed')),
  UNIQUE (run_id, remote_path)
);
CREATE TABLE usage_sample (
  id TEXT PRIMARY KEY, taken_at TEXT NOT NULL,
  balance_cu REAL, source TEXT NOT NULL CHECK (source IN ('manual','api'))
);
CREATE TABLE guard_event (               -- liste fermée des natures et des clés de détail : 06 §4
  id TEXT PRIMARY KEY, at TEXT NOT NULL,
  runtime_id TEXT,                       -- sans clé étrangère : un événement survit à son runtime
  kind TEXT NOT NULL CHECK (kind IN ('idle_stop','session_cap_alert','session_cap_stop',
    'session_cap_raised','daily_cap_stop','preventive_stop','emergency','countdown_started',
    'countdown_cancelled','cap_not_applicable','guards_blind','stop_failed','reclassified')),
  detail_json TEXT NOT NULL              -- objet JSON de valeurs texte ; reclassified : origin, et from = 'lost' à la réapparition
);
CREATE TABLE app_state (                 -- état de l'application, une seule ligne
  id INTEGER PRIMARY KEY CHECK (id = 1),
  closed_at TEXT                         -- fermeture de l'application (EXF-RTM-031) ; effacée à la lecture au démarrage
);
INSERT INTO app_state (id, closed_at) VALUES (1, NULL);
CREATE INDEX run_by_project ON run(project_id, created_at DESC);
CREATE INDEX runtime_active ON runtime_session(state) WHERE state NOT IN ('stopped','lost','failed');
-- Version de prompt figée (EXF-DAT-002, EXF-DAT-003), décidé le 2026-12-11 : toute modification
-- est refusée ; la suppression d'une version utilisée l'est déjà par la clé étrangère run -> prompt_version.
CREATE TRIGGER prompt_version_immutable BEFORE UPDATE ON prompt_version
BEGIN
  SELECT RAISE(ABORT, 'prompt_version immuable (EXF-DAT-002, EXF-DAT-003)');
END;
```

`usage_sample.source = 'api'` n'est utilisé que si une source officielle est trouvée (question ouverte Q2).

Accès (décidé le 2026-12-11, `collabview-store`) : chaque fichier a une connexion d'écriture sur un thread dédié et des connexions de lecture (02 §3) ; leur file de commandes est bornée à **256** commandes, et une file pleine rend `StoreError::Busy` (ENF-CNC-004). Dans le code, une ligne `runtime_session` est le type `RuntimeRecord` (`collabview_core::runtime`, réexporté par `collabview_core::repo`), car le nom `RuntimeSession` désigne le port Jupyter (02 §2). **Un seul type** sert au pilotage et au dépôt (décision du 2026-12-12) : l'adaptateur convertit chaque colonne vers le type du domaine (`variant`/`shape` en valeurs d'API, `request_id` en UUID, `stop_reason` et `origin` en listes fermées, taux en `CuRate`) et refuse toute valeur illisible (`StoreError::InvalidStoredValue`).

Colonnes et tables ajoutées au branchement du pilotage (2026-12-12, reportées du jalon 3) :
- `runtime_session.session_cap_cu` : plafond de session relevé pour ce runtime après confirmation (EXF-CST-012), en CU ; `NULL` = plafond de la configuration. Le relèvement est aussi tracé par le `GuardEvent` `session_cap_raised`.
- `runtime_session.stopping_since` : heure du passage en `stopping` ; `NULL` si le runtime n'y est jamais passé. Après un redémarrage, aucun `delete` n'est en vol : un `stopping` relu reçoit un nouveau `delete` dès la première réconciliation (06 §5), quelle que soit cette heure.
- `guard_event.kind` et les clés de `detail_json` suivent la liste fermée de 06 §4 ; `detail_json` est un objet JSON dont toutes les valeurs sont des textes. Ordre de relecture : ordre d'écriture. Au démarrage, le pilotage relit les 512 derniers événements (ENF-CNC-003 : un `stop_failed` de la fermeture précédente est visible).
- `app_state` (une seule ligne, `id = 1`) : `closed_at` est l'heure de la dernière fermeture propre de l'application, écrite à la fermeture et **lue puis effacée** au démarrage dans une même transaction ; elle sert au coût estimé pendant la fermeture (EXF-RTM-031). Après un arrêt brutal, elle est `NULL` : la période de fermeture est inconnue et aucun coût de fermeture n'est affiché (jamais une heure supposée). **Base en lecture seule** (décision du 2026-12-12) : `closed_at` est lu **sans être effacé** (l'effacement est une écriture) ; le coût de la fermeture est affiché, et le sera de nouveau à chaque démarrage tant que la base reste en lecture seule ; l'heure de la fermeture suivante n'est pas écrite (échec journalisé en `ERROR`). À la sortie, la base est fermée explicitement après l'écriture de `closed_at` (point de contrôle WAL).
- Rechargement au démarrage du pilotage (décision du 2026-12-12) : toutes les lignes `runtime_session` hors `stopped`, `lost` et `failed`, plus celles-là si elles ont été demandées ou arrêtées depuis la borne de relecture (somme du jour, EXF-CST-013 ; EXF-RTM-011 compte les créations d'avant un redémarrage par `requested_at`, `failed` compris). Les `lost` et `failed` plus anciens ne sont pas relus : le rechargement reste borné. Si un tel runtime réapparaissait chez Colab, il serait traité comme un distant inconnu (classé `app` par son préfixe, EXF-RTM-009). La borne de relecture est le plus ancien de deux instants : le début du jour local **précédent** et le début de la fenêtre des créations rapprochées. Le jour de plus couvre un changement d'heure entre minuit et le démarrage : le pilotage ne connaît que le décalage local en vigueur au démarrage. Les sommes restent bornées au jour local par le compteur du jour (06 §3).
- `stopped` exige `stopped_at` (CHECK, décision du 2026-12-12) : sans date d'arrêt, le coût d'un runtime arrêté compterait jusqu'à maintenant.
- `take_closed_at` est appelé en dernier par `Pilot::load`, après la relecture des runtimes et des événements : un échec de ces lectures laisse `closed_at` intact. Si le démarrage échoue **après** cette lecture (pilotage jamais lancé), l'heure de fermeture est perdue : le coût de la période d'arrêt est alors « inconnu » (06 §3), aucun chiffre n'est inventé.

### 4.1 Migration 0002 (jalon 5, lot A0 ; décisions du 2026-12-12)

Fichier `crates/store/migrations/main/0002_runs.sql`, appliqué dans une seule transaction (EXF-DAT-010) après la sauvegarde `pre-migration` (EXF-DAT-011). `run` et `project` sont **étendus** par `ALTER TABLE` (jamais reconstruits : des clés étrangères les visent) ; `guard_event` est **reconstruite** (le `CHECK` d'une colonne ne se modifie pas en SQLite), rowid recopié pour garder l'ordre d'écriture.

```sql
ALTER TABLE project ADD COLUMN upload_consent_at TEXT;          -- ENF-PRIV-004 (09 §5)
ALTER TABLE run ADD COLUMN kind TEXT NOT NULL DEFAULT 'main' CHECK (kind IN ('main','setup'));
ALTER TABLE run ADD COLUMN executor_prompt_id TEXT REFERENCES prompt(id);   -- prompt text : exécuteur figé
ALTER TABLE run ADD COLUMN executor_version INTEGER              -- les deux colonnes ensemble ou aucune
  CHECK ((executor_prompt_id IS NULL) = (executor_version IS NULL))
  CHECK (executor_version IS NULL OR executor_version >= 1);
-- déclencheurs : run_executor_version_exists (la paire existe dans prompt_version),
--                run_kind_executor_frozen (nature et exécuteur non modifiables)
CREATE TABLE run_input (
  run_id TEXT NOT NULL REFERENCES run(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL CHECK (seq >= 0),
  param TEXT NOT NULL,
  project_file_id TEXT REFERENCES project_file(id) ON DELETE SET NULL,
  remote_name TEXT NOT NULL CHECK (length(remote_name) BETWEEN 1 AND 255),
  local_path TEXT NOT NULL, size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
  sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
  PRIMARY KEY (run_id, seq), UNIQUE (run_id, remote_name)
);
CREATE INDEX run_unfinished ON run(state)
  WHERE state IN ('pending','uploading','running','collecting','cancelling');
CREATE INDEX run_by_prompt_version ON run(prompt_id, prompt_version, created_at DESC);
-- guard_event reconstruite : kind admet en plus 'remote_cleanup_failed' (06 §4)
```

- `run.kind` : `main` (prompt `code` ou `text`) ou `setup` (prompt `setup`, EXF-RUN-002). Vérifié au dépôt : nature cohérente avec le type du prompt ; un run `setup` n'a aucune entrée ([07](07-projets-prompts-execution.md) §4.2, n° 7).
- `run.executor_prompt_id` / `executor_version` : obligatoires pour un prompt `text` (prompt `code` du même projet, version existante), interdits sinon (EXF-PRM-004, EXF-DAT-002).
- `run.state` et `run.failure_reason` : listes fermées de §3.3, contrôlées **par le dépôt seulement** (`RunRepo::create`, `RunRepo::transition`, relecture en `InvalidStoredValue`) : les colonnes de 0001 n'ont pas de `CHECK` et `run` n'est pas reconstruite (clés étrangères qui la visent). **Accepté le 2026-12-12.**
- `run_input` : entrées envoyées dans `in/`, par rang d'envoi, pour les recontrôler puis les renvoyer après un plantage pendant l'envoi (ENF-RES-004, [10](10-resilience-observabilite.md) §1). `remote_name` est un seul composant (ni séparateur, ni `:`, ni `.`/`..`) ; le confinement complet d'EXF-ART-003 s'y ajoute au lancement. `local_path` n'est journalisé qu'en `DEBUG` (ENF-PRIV-005). Une référence retirée du projet laisse l'entrée, sans lien (`SET NULL`).
- `project.upload_consent_at` : heure du premier accord d'envoi d'un projet `sensitive` ; écrite une fois (`ProjectRepo::record_upload_consent` garde le premier accord), effacée à chaque passage de `sensitive` de faux à vrai (décision du 2026-12-12, [09](09-securite.md) §5).
- `run.output_bytes_seen` ne recule jamais (`RunRepo::record_output_progress`, [07](07-projets-prompts-execution.md) §4.2, n° 4).
- Tests : `exf_dat_013_migration_0002_on_base_filled_by_0001_loses_nothing` (toutes les tables de 0001 identiques ligne à ligne, ordre des `GuardEvent` conservé, sauvegarde faite) et `exf_dat_013_failed_migration_0002_rolls_back_entirely` (échec au milieu → version 1, rien de 0002, base rouvrable).

Lecture seule (ENF-RES-005, décidé le 2026-12-11) : un fichier `collabview.sqlite3` non inscriptible est détecté à l'ouverture. Si la base est à jour, elle est ouverte en **lecture seule explicite** : le compte rendu d'ouverture (`OpenReport.read_only`) le signale (bandeau rouge) et toute écriture, dans l'une ou l'autre base, rend `StoreError::ReadOnly` sans rien tenter. Si une migration est nécessaire, ou si `outputs.sqlite3` est absent ou à migrer (le marquage `output_lost` exigerait une écriture), l'ouverture échoue avec `StoreError::ReadOnly`. Une écriture refusée par SQLite (`SQLITE_READONLY`) rend aussi `StoreError::ReadOnly`. L'échec d'ouverture est voulu : ouvrir sans migrer ni marquer `output_lost` masquerait une perte. La sauvegarde quotidienne (EXF-DAT-023) reste permise en lecture seule, car elle écrit dans `backups/` sans modifier la base (décisions validées le 2026-12-11).

## 5. Migrations

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-DAT-010 | DOIT | Migrations versionnées, uniquement en avant, numérotées, embarquées dans le binaire, version suivie par `PRAGMA user_version`. | [test] Test : base vide → dernière version ; chaque migration appliquée une seule fois. | 4 |
| EXF-DAT-011 | DOIT | Avant toute migration d'une base existante, copie de la base par `VACUUM INTO` vers `backups/collabview-pre-migration-<version>-<horodatage>.sqlite3`, où `<version>` est la version d'avant la migration et `<horodatage>` l'heure UTC au format `AAAAMMJJTHHMMSSmmmZ` (sans `:`, interdit dans un nom de fichier Windows). Une base **neuve**, c'est-à-dire vide à l'ouverture (`PRAGMA page_count = 0` : fichier absent, ou fichier de 0 octet laissé par un processus tué à la création), n'est pas sauvegardée et reçoit `auto_vacuum = INCREMENTAL` (décidé le 2026-12-11). La copie est écrite sous `<nom>.part` puis renommée une fois complète ; en cas d'échec (y compris dossier `backups/` impossible à créer), le `.part` est supprimé et la migration refusée. Un `.part` n'est jamais listé, compté dans la rotation ni restauré ; ceux laissés par un processus tué sont supprimés à l'ouverture ; un `.part` impossible à supprimer (encore ouvert par un autre processus) est signalé en `WARN` et l'ouverture continue, puisqu'il n'est jamais lu (décidé le 2026-12-11, ENF-RES-005 : aucun fichier partiel sous un nom final). Les sauvegardes `pre-migration` sont **toutes conservées** : la rotation de EXF-DAT-023 ne les touche pas. | [test] Test : migration → sauvegarde présente et lisible ; base neuve (absente ou de 0 octet) → aucune sauvegarde ; 8 sauvegardes quotidiennes → la sauvegarde `pre-migration` est toujours présente. | 4 |
| EXF-DAT-012 | DOIT | Une base dont `user_version` est supérieure à celle connue (retour à une version plus ancienne de l'application) est refusée sans écriture, avec un message explicite. | [test] Test : `user_version = 999` → erreur `DB_TOO_NEW`, empreinte du fichier inchangée. | 4 |
| EXF-DAT-013 | DOIT | Chaque migration est testée sur une base remplie par la migration précédente (données de test). | [test] Test par migration en CI. | 4 |

## 6. Rétention et volume

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-DAT-020 | DOIT | La sortie conservée d'un run est plafonnée (défaut 10 Mio, configurable) ; au-delà, seuls le premier Mio et les 9 derniers Mio sont gardés et `output_truncated = 1` est affiché. | [test] Test : 50 Mio de sortie → 10 Mio stockés, indicateur visible. | 5 |
| EXF-DAT-021 | DOIT | Les morceaux de sortie des runs plus anciens que `retention.run_output_days` (défaut 180) sont purgés ; l'âge d'un run se mesure depuis `run.created_at` (décidé le 2026-12-11) ; les métadonnées du run et des artefacts restent. | [test] Horloge simulée : run de 181 jours → morceaux de sortie absents, ligne `run` et artefacts présents ; run de 179 jours → intact. | 4 |
| EXF-DAT-022 | DOIT | Les fichiers des artefacts ne sont jamais stockés dans la base ; elle ne garde que chemin, taille et empreinte. | [test] Téléchargement de 100 Mio → taille de `collabview.sqlite3` augmentée de moins de 1 Mio ; aucune colonne BLOB hors de `outputs.sqlite3`. | 5 |
| EXF-DAT-023 | DOIT | Une sauvegarde quotidienne `VACUUM INTO` de `collabview.sqlite3` seulement (sans les sorties) est faite **en tâche de fond après le premier rendu** si la dernière sauvegarde quotidienne a 24 h ou plus, vers `backups/collabview-daily-<version>-<horodatage>.sqlite3` (même format d'horodatage que EXF-DAT-011) ; les 7 sauvegardes quotidiennes les plus récentes sont conservées, et la rotation ne touche jamais les sauvegardes `pre-migration` (décidé le 2026-12-11). | [test] Test avec horloge simulée : sauvegarde créée après le premier rendu, jamais avant ; 8e sauvegarde → la plus ancienne supprimée. | 4 |
| EXF-DAT-025 | DOIT | Plafond global de sortie conservée, tous runs confondus (défaut 2 Gio, configurable) : au-delà, les sorties des runs les plus anciens sont purgées en premier, et le run garde l'indication `output_purged`. Les tailles de `collabview.sqlite3`, `outputs.sqlite3` et des sauvegardes sont affichées dans Paramètres et dans `doctor`. | [test] Test : plafond de 50 Mio, 10 runs de 10 Mio → les 5 plus anciens purgés ; tailles affichées. | 4 |
| EXF-DAT-027 | DOIT | `outputs.sqlite3` a son propre cycle de vie (passe 2, B-11) : version de schéma par `PRAGMA user_version`, migrations en avant embarquées, refus d'une base trop récente (`DB_TOO_NEW`, comme EXF-DAT-012) et `quick_check` en tâche de fond. En cas de corruption, le fichier est renommé et un fichier vide est recréé ; les runs concernés passent `output_lost`, sans écran bloquant, puisque seules des sorties sont perdues. | [test] (a) `user_version = 999` → refus, fichier inchangé ; (b) fichier corrompu → renommé, nouveau fichier, runs `output_lost`, bandeau ; (c) migration appliquée une seule fois. | 4 |
| EXF-DAT-028 | DOIT | **Suppression entre les deux fichiers** (passe 2, B-11) : toute suppression de runs (projet supprimé, rétention, plafond) insère d'abord leurs identifiants dans `pending_output_purge`, dans la **même transaction** que la suppression dans `collabview.sqlite3`. Une tâche de fond supprime ensuite les morceaux dans `outputs.sqlite3`, puis la ligne de file. Au démarrage, la file est reprise, et un balayage supprime les morceaux dont le `run_id` n'existe plus dans `collabview.sqlite3`. Le plafond global ne compte que les sorties de runs existants. | [test] Plantage simulé entre la suppression du projet et la purge → au redémarrage, morceaux supprimés, file vide ; morceau orphelin injecté → supprimé par le balayage. | 4 |
| EXF-DAT-026 | DOIT | Les morceaux de sortie sont stockés dans `outputs.sqlite3`, à part, pour que les sauvegardes et les contrôles d'intégrité de la base principale restent petits. La perte de `outputs.sqlite3` ne fait perdre que des sorties (signalé), jamais des métadonnées. | [test] Test : suppression de `outputs.sqlite3` → application fonctionnelle, runs marqués `output_lost`, bandeau. | 4 |
| EXF-DAT-024 | DOIT | Export complet (JSON + fichiers de prompts) et suppression complète des données locales (bases, sauvegardes, journaux, entrées du coffre) sont disponibles depuis Paramètres et la CLI (la CLI refuse si l'application tourne, ENF-CNC-006). La suppression est confirmée par une boîte de dialogue native (ENF-SEC-008). | [test] Test : après suppression, aucun fichier dans les dossiers de l'application et aucune entrée de coffre. | 4 |

## 7. Export et suppression des données locales (jalon 4, lot B ; décisions du 2026-12-12)

Règles de mise en œuvre d'EXF-DAT-024, ENF-RES-006 et des tâches de maintenance (EXF-DAT-021, 023, 025, 027, 028).

**Maintenance après le premier rendu.** À la fin du premier chargement de l'interface (jamais avant, une seule fois par lancement), une tâche de fond enchaîne : `quick_check` de `collabview.sqlite3` (budget 5 s ; au-delà, le contrôle continue et la ligne `doctor` « database » est en avertissement « en cours ») ; `quick_check` de `outputs.sqlite3`, recréé à chaud s'il est corrompu (fichier renommé `.corrupt-<horodatage>`, runs concernés `output_lost`, bandeau `OUTPUT_LOST`) ; reprise de la file `pending_output_purge` et balayage des orphelins ; rétention ; plafond global ; sauvegarde quotidienne. Une base corrompue arrête la maintenance (aucune sauvegarde d'une base abîmée) ; une base en lecture seule saute les purges mais garde la sauvegarde. Chaque tâche en échec : `WARN` et bandeau `MAINTENANCE_FAILED { task, error_code }`, les suivantes continuent. Après la suppression d'un projet, la file de purge est traitée en tâche de fond (EXF-DAT-028).

**Base corrompue (ENF-RES-006).** « Corrompue » = ouverture refusée (`DB_CORRUPT`), `quick_check` en échec, ou `SQLITE_CORRUPT` rendu par une opération. L'interface affiche l'écran de récupération sur tout `DB_CORRUPT` (erreur ou bandeau). `data_recover` (08 §4) : confirmation native, puis pilotage arrêté **sans** arrêter les runtimes, base fermée. Restauration : la sauvegarde la plus récente est **d'abord** vérifiée (ouverture en lecture seule, `quick_check`, version de schéma au plus celle de l'application : une sauvegarde d'un schéma plus récent est refusée, `DB_TOO_NEW`) et copiée sous `collabview.sqlite3.restoring` ; **ensuite seulement** le fichier corrompu est **renommé** (`collabview.sqlite3.corrupt-<horodatage>`, jamais supprimé) et la copie prend sa place. Sauvegarde inutilisable ou copie impossible : la base corrompue reste en place, intacte, l'erreur est rendue (`DB_CORRUPT`, `DB_TOO_NEW`, `DB_IO`, `WARN`) et la récupération reste proposée (décision du 2026-12-12, revue du lot B). « Repartir d'une base vide » : fichier corrompu renommé, base vide créée à la réouverture. Puis base rouverte, bandeau `DB_CORRUPT` retiré, pilotage relancé. Base saine → `RECOVERY_NOT_NEEDED` ; restauration sans sauvegarde → `NO_BACKUP`. Précisions de la revue du lot B, passe 2 (2026-12-12) : une sauvegarde **sans schéma** (`user_version` < 1, fichier de 0 octet compris, ou tables du schéma absentes) est refusée (`DB_CORRUPT`) ; la mise de côté est **tout ou rien** : toutes les cibles sont vérifiées libres avant le premier renommage, le `-wal` et le `-shm` sont renommés **avant** la base (un `-wal` ne reste jamais seul sous le nom actif, où il serait rejoué sur la base neuve suivante), et un renommage en échec remet en place ceux déjà faits ; si la copie restaurée ne peut pas prendre la place de la base (dernier renommage), la base corrompue et ses `-wal`/`-shm` sont remis en place. Les récupérations sont **sérialisées** : après la confirmation, `recovery_needed` est revérifié sous un verrou tenu jusqu'à la réouverture ; une récupération confirmée pendant qu'une autre aboutissait est refusée (`RECOVERY_NOT_NEEDED`), jamais appliquée à la base récupérée. Base encore tenue au moment de la libérer (export en cours, `DB_LOCKED`) : la base est remise en place, le pilotage relancé, l'application reste pleinement utilisable ; après une libération réussie, le pilotage est relancé quelle que soit l'issue de la récupération.

**Export (format `collabview-export`, version 1).** Destination : uniquement le sélecteur de dossier natif ouvert par Rust (application) ou `--out <DOSSIER>` (CLI) ; jamais un chemin venu de l'interface. Un **nouveau** dossier `collabview-export-<horodatage>` (format d'EXF-DAT-011) est créé dans la destination, écrit sous `.part` puis renommé ; un dossier existant n'est jamais écrasé. Le `.part` est créé de façon **exclusive** (un `.part` déjà présent, d'un autre export ou d'un tiers, fait échouer l'export sans être réutilisé ni supprimé), ses fichiers aussi (`create_new`) ; en cas d'échec, seuls les fichiers et dossiers créés par cet export sont retirés. Écriture **en flux** (décision du 2026-12-12) : chaque table est lue ligne à ligne et chaque ligne sérialisée dès sa lecture dans un tampon d'écriture ; jamais tout l'export en mémoire (seule la liste `prompt_files`, identifiant et version, l'est). Contenu :
- `collabview-export.json` : objet `{ format: "collabview-export", format_version: 1, app_version, exported_at (RFC 3339 UTC ms), schema_version, row_counts: { <table>: n }, prompt_files: [{ prompt_id, version, path }], tables: { <table>: [ { <colonne>: valeur } ] } }`, clés dans **cet ordre** ; tables exportées, dans cet ordre : `project`, `prompt`, `prompt_version`, `project_file`, `runtime_session`, `setup_status`, `run`, `run_input` (schéma 2, ajoutée le 2026-12-12), `artifact`, `usage_sample`, `guard_event` ; dans une ligne, colonnes par ordre alphabétique ; `row_counts` est compté dans la même transaction et vérifié égal au nombre de lignes écrites ; valeurs SQLite telles quelles (texte, entier, réel, `null`) ; une colonne `BLOB` ou un texte non UTF-8 fait échouer l'export. L'ordre des clés et la mise en page (une ligne de table par ligne de texte) ne changent pas le contenu JSON du format v1 (précisés le 2026-12-12, export en flux) ;
- `prompts/<prompt_id>/v<n>.txt` : le corps de chaque version de prompt ; un `prompt_id` lu en base vide ou non alphanumérique (séparateur, `..`) fait échouer l'export (jamais d'écriture hors du dossier de l'export).
Non exportés : les tables internes `pending_output_purge` et `app_state`, et les sorties des runs (`outputs.sqlite3`, volumineuses et purgeables). Une table présente dans la base mais absente de ces deux listes **fait échouer l'export** (jamais d'export incomplet en silence). Aucun secret : la base n'en contient pas (jetons au coffre, jeton court en mémoire) ; l'export contient en revanche les données de l'utilisateur, chemins des fichiers d'entrée et dossiers de sortie compris. Lecture dans une seule transaction (instantané cohérent).

**Suppression complète.** Refusée (`RUNTIMES_ACTIVE`, paramètre `count`) tant qu'un runtime d'origine `app` est actif, selon le pilotage, ou, pilotage non démarré, selon les lignes `runtime_session` d'origine `app` non terminées (règle commune à l'application et à la CLI, `collabview_engine::wipe::active_app_runtimes` ; base illisible : rien ne peut être su, la suppression reste possible, `WARN`). Les runtimes `discovered` ne comptent pas. Une création en cours (admise, pas encore validée : confirmation de la création ouverte) compte comme runtime actif. **Admission des créations** (décision A du 2026-12-12) : contrôle une première fois avant la confirmation ; après la confirmation, l'admission des créations est **fermée** puis les runtimes sont revérifiés sous le même verrou (un runtime créé pendant que la boîte était ouverte fait refuser la suppression, l'admission est alors rouverte) ; dès lors, et après la suppression, `runtime_create` est refusé avant toute confirmation (`DATA_DELETE_IN_PROGRESS`, 02 §4). Confirmation native qui donne les volumes : fichiers de base et octets, sauvegardes, journaux, fichiers de configuration, entrées du coffre. Périmètre **fermé**, jamais de suppression récursive, jamais un fichier au nom inconnu : fichiers de la base listés par `collabview-store` (deux bases, `-wal`/`-shm`/`-journal`, fichiers mis de côté, sauvegardes et leurs `.part`), journaux `logs/collabview.AAAA-MM-JJ.log`, `config.toml`, `config.toml.tmp`, `installation-id`, verrou `instance.lock`, puis les dossiers `logs/`, `backups/`, de données et de configuration **s'ils sont vides**. Jamais de lien suivi : un lien symbolique ou une jonction NTFS (point de réanalyse) n'est ni mesuré, ni parcouru, ni supprimé ; un dossier `logs/` ou `backups/` qui en est un est laissé tel quel (`WARN`), et le dossier de données, alors non vide, aussi. Ordre : base fermée (pilotage arrêté, runtimes laissés en l'état), plan recalculé base fermée, entrées du coffre (`oauth.refresh_token`, `oauth.client_secret`, et la sonde `vault.probe` si un arrêt brutal l'a laissée), puis fichiers. **Abandon avant la première suppression** (décision du 2026-12-12, revue du lot B, passe 2) : base encore tenue (`DB_LOCKED`, export en cours par exemple), erreur, annulation de la commande ou panique entre la fermeture de l'admission et la première suppression → rien n'est supprimé, l'admission est rouverte et la marque « données supprimées » levée (garde RAII), la base est remise en place (ou rouverte à la commande suivante) et le pilotage relancé : l'application reste pleinement utilisable. En particulier, un échec du plan recalculé (rien n'est encore supprimé) rouvre l'application et rend `DATA_DELETE_FAILED`. **Suppression des fichiers interrompue** (tâche de suppression interrompue : état des fichiers inconnu) : rien n'est rouvert ; compte rendu partiel où chaque fichier prévu est listé comme non confirmé supprimé, puis l'application se ferme comme après une suppression partielle. **Aucune révocation** chez Google (action réseau distincte : `logout`). Chaque élément retiré, et chaque échec, est listé (compte rendu dans une boîte native, puis l'application se ferme). Hors périmètre : fichiers d'entrée de l'utilisateur, exports, artefacts téléchargés, profil de la webview (point à trancher). CLI : `delete-all` sans `--yes` affiche le plan et ses volumes, ne supprime rien et sort en code 1 ; avec `--yes`, supprime ; refus `APP_RUNNING` (code 3) si l'application tourne (ENF-CNC-006) ; refus `RUNTIMES_ACTIVE` (code 2, message sur la sortie d'erreur, rien n'est supprimé) avec la même règle que l'application, avant le plan. Pour ce contrôle, la CLI ouvre la base en **lecture seule** explicite (`Storage::open_read_only` : ni migration, ni sauvegarde de pré-migration, ni `outputs.sqlite3` recréé). Selon l'état de la base (décision du 2026-12-12) : **corrompue ou illisible** → runtimes inconnus, `WARN`, la suppression reste possible (issue de secours) ; **sans schéma** (`user_version` 0 et aucune table, fichier vide laissé par un processus tué à la création) → aucun runtime n'a pu y être écrit, contrôle satisfait ; **lisible mais d'un schéma plus ancien** (à migrer) → **refus** `DB_MIGRATION_REQUIRED`, code 2, « lancez l'application une fois pour mettre la base à jour, puis recommencez », rien n'est supprimé ni migré (elle peut lister des runtimes payants encore actifs, que la CLI ne lit pas dans un ancien schéma : les effacer laisserait ces runtimes facturés sans trace) ; **`outputs.sqlite3` absent** (ou inutilisable), base principale lisible et à jour → contrôle `RUNTIMES_ACTIVE` normal, les sorties ne sont pas lues.

**Horodatages (EXF-DAT-006).** Preuve en deux parties (décision du 2026-12-12) : stockage UTC RFC 3339 à la milliseconde et passage à l'interface en millisecondes UTC, identiques sous deux fuseaux locaux simulés (test Rust `exf_dat_006_*`) ; affichage dans le fuseau local par `formatDateTime(ms, lang, timeZone?)` (test vitest `exf_dat_006_*` sur deux fuseaux).
