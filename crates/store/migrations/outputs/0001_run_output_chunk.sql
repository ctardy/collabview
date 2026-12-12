-- Migration 0001 de outputs.sqlite3 : table run_output_chunk de 03 §4
-- (EXF-DAT-026), recopiée telle quelle. Ne jamais modifier.
CREATE TABLE run_output_chunk (
  run_id TEXT NOT NULL,                -- pas de clé étrangère entre fichiers ; purge par la tâche de rétention
  seq INTEGER NOT NULL, byte_offset INTEGER NOT NULL, data BLOB NOT NULL,
  PRIMARY KEY (run_id, seq)
);
