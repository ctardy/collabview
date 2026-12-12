-- Migration 0002 : jalon 5 (runs, entrées, artefacts), décisions du 2026-12-12 (lot A0),
-- recopiée dans colab-dashboard/specs/03-domaine-donnees.md §4. Appliquée dans une seule
-- transaction avec PRAGMA user_version = 2 (EXF-DAT-010) : un échec ne laisse rien.
-- Ne jamais modifier une fois publiée : toute évolution est une migration suivante.

-- Accord donné au premier envoi des fichiers d'un projet sensitive (ENF-PRIV-004).
ALTER TABLE project ADD COLUMN upload_consent_at TEXT;

-- Nature du run : main (prompt code ou text) ou setup (prompt setup, EXF-RUN-002).
ALTER TABLE run ADD COLUMN kind TEXT NOT NULL DEFAULT 'main' CHECK (kind IN ('main','setup'));
-- Exécuteur figé d'un run de prompt text (EXF-DAT-002 appliqué à l'exécuteur) : les deux
-- colonnes ensemble, ou aucune. La paire est contrôlée par le déclencheur
-- run_executor_version_exists (une clé étrangère composée ne s'ajoute pas par ALTER TABLE).
ALTER TABLE run ADD COLUMN executor_prompt_id TEXT REFERENCES prompt(id);
ALTER TABLE run ADD COLUMN executor_version INTEGER
  CHECK ((executor_prompt_id IS NULL) = (executor_version IS NULL))
  CHECK (executor_version IS NULL OR executor_version >= 1);
CREATE TRIGGER run_executor_version_exists BEFORE INSERT ON run
WHEN NEW.executor_prompt_id IS NOT NULL AND NEW.executor_version IS NOT NULL AND NOT EXISTS (
  SELECT 1 FROM prompt_version WHERE prompt_id = NEW.executor_prompt_id AND version = NEW.executor_version)
BEGIN
  SELECT RAISE(ABORT, 'version de l''exécuteur inexistante (EXF-DAT-002)');
END;
-- Nature et exécuteur d'un run sont figés à sa création.
CREATE TRIGGER run_kind_executor_frozen BEFORE UPDATE OF kind, executor_prompt_id, executor_version ON run
BEGIN
  SELECT RAISE(ABORT, 'nature et exécuteur d''un run figés (EXF-DAT-002)');
END;

-- Fichiers d'entrée envoyés dans in/ (décisions n° 6 et 13 du 2026-12-12) : de quoi
-- recontrôler puis renvoyer les entrées après un plantage pendant l'envoi (ENF-RES-004).
CREATE TABLE run_input (
  run_id TEXT NOT NULL REFERENCES run(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL CHECK (seq >= 0),        -- rang d'envoi
  param TEXT NOT NULL,                          -- paramètre files qui l'a désigné (07 §2)
  project_file_id TEXT REFERENCES project_file(id) ON DELETE SET NULL,
  remote_name TEXT NOT NULL CHECK (length(remote_name) BETWEEN 1 AND 255),  -- nom dans in/
  local_path TEXT NOT NULL,                     -- chemin au lancement (journal : DEBUG seulement, ENF-PRIV-005)
  size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
  sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
  PRIMARY KEY (run_id, seq),
  UNIQUE (run_id, remote_name)
);

-- Runs non terminés (reprise au démarrage, places par runtime) et historique d'une version.
CREATE INDEX run_unfinished ON run(state)
  WHERE state IN ('pending','uploading','running','collecting','cancelling');
CREATE INDEX run_by_prompt_version ON run(prompt_id, prompt_version, created_at DESC);

-- Nouvelle nature de GuardEvent remote_cleanup_failed (ENF-PRIV-003) : le CHECK d'une
-- colonne ne se modifie pas en SQLite, la table est reconstruite. Le rowid est recopié :
-- l'ordre de relecture est l'ordre d'écriture (rowid croissant, 03 §4). Aucune clé
-- étrangère ne vise guard_event ni n'en part.
CREATE TABLE guard_event_0002 (          -- liste fermée des natures et des clés de détail : 06 §4
  id TEXT PRIMARY KEY, at TEXT NOT NULL,
  runtime_id TEXT,                       -- sans clé étrangère : un événement survit à son runtime
  kind TEXT NOT NULL CHECK (kind IN ('idle_stop','session_cap_alert','session_cap_stop',
    'session_cap_raised','daily_cap_stop','preventive_stop','emergency','countdown_started',
    'countdown_cancelled','cap_not_applicable','guards_blind','stop_failed','reclassified',
    'remote_cleanup_failed')),
  detail_json TEXT NOT NULL              -- objet JSON de valeurs texte ; remote_cleanup_failed : run_id, error
);
INSERT INTO guard_event_0002 (rowid, id, at, runtime_id, kind, detail_json)
  SELECT rowid, id, at, runtime_id, kind, detail_json FROM guard_event ORDER BY rowid;
DROP TABLE guard_event;
ALTER TABLE guard_event_0002 RENAME TO guard_event;
