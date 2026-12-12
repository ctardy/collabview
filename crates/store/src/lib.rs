//! Persistance SQLite, migrations et dépôts de collabview (spécification :
//! `colab-dashboard/specs/03-domaine-donnees.md` §4 à §6, ADR-006).
//!
//! - Deux fichiers dans le dossier de données : `collabview.sqlite3`
//!   (métadonnées, sauvegardé) et `outputs.sqlite3` (morceaux de sortie,
//!   jamais sauvegardé, EXF-DAT-026), chacun avec ses migrations en avant
//!   suivies par `PRAGMA user_version` (EXF-DAT-010, EXF-DAT-027).
//! - Une connexion d'écriture par fichier sur un thread dédié et deux
//!   connexions de lecture (02 §3, ADR-006) : aucune requête SQLite sur un
//!   thread de l'exécuteur `tokio` (ENF-CNC-005). Les files de commandes
//!   sont bornées ; une file pleine rend [`StoreError::Busy`] (ENF-CNC-004).
//! - [`Storage::open`] est **bloquant** : l'appelant l'exécute hors de
//!   l'exécuteur (`spawn_blocking`).
//! - Le dossier de données est créé par l'appelant avec des droits réservés
//!   à l'utilisateur (`collabview_engine::fs::create_private_dir_all`,
//!   ENF-SEC-005) ; les fichiers et le dossier `backups/` créés ici en
//!   héritent.
//! - Fail-fast : base trop récente → [`StoreError::TooNew`] sans écriture ;
//!   base principale corrompue → [`StoreError::Corrupt`], jamais de
//!   recréation silencieuse (ENF-RES-006). Seul `outputs.sqlite3` est
//!   recréé, de façon explicite et signalée (EXF-DAT-027).

#![forbid(unsafe_code)]

mod convert;
mod db;
mod export;
mod history;
mod migrate;
mod output;
mod recovery;
mod repos;
mod worker;

pub use db::{
    FileSizes, MaintenanceReport, OpenReport, OutputChunk, OutputsOpening, OutputsRecreated,
    ReadOnlyOpening, Storage, file_sizes_in,
};
pub use export::{
    EXPORT_FORMAT, EXPORT_FORMAT_VERSION, EXPORT_JSON, EXPORT_PROMPTS_DIR, EXPORTED_TABLES,
    ExportReport, INTERNAL_TABLES,
};
pub use history::{RunFilter, StoredGuardEvent};
pub use migrate::{MAIN_SCHEMA_VERSION, OUTPUTS_SCHEMA_VERSION};
pub use output::{
    AppendOutcome, OUTPUT_CHUNK_MAX, OUTPUT_HEAD_BYTES, OUTPUT_PAGE_MAX, OutputCap, OutputGap,
    OutputSlice, OutputState, SEARCH_PAGE_MAX, SearchHit, SearchPage,
};
pub use recovery::{
    BackupInfo, BackupKind, StoreFile, list_backups, restore_backup, restore_backup_over_corrupt,
    set_aside_corrupt, store_files, verify_backup,
};

/// Fichier de la base principale (03 §4).
pub const MAIN_FILE: &str = "collabview.sqlite3";
/// Fichier des morceaux de sortie (03 §4, EXF-DAT-026).
pub const OUTPUTS_FILE: &str = "outputs.sqlite3";
/// Dossier des sauvegardes, dans le dossier de données (EXF-DAT-011).
pub const BACKUP_DIR: &str = "backups";
/// Sauvegardes quotidiennes conservées (EXF-DAT-023).
pub const BACKUPS_KEPT: usize = 7;
