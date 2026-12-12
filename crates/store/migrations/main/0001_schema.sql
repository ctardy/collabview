-- Migration 0001 : schéma de colab-dashboard/specs/03-domaine-donnees.md §4,
-- recopié tel quel. Modifiée sur place tant qu'aucune base n'existe chez un utilisateur
-- (décisions du 2026-12-11 et du 2026-12-12) ; ensuite, toute évolution est une migration suivante.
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
