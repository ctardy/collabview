//! Appels bloquants de la racine de composition (fichiers, SQLite),
//! exécutés **seulement** dans `spawn_blocking`, ou avant l'exécuteur
//! (ENF-CNC-005 : jamais sur un fil de l'exécuteur tokio). Chaque fonction
//! porte l'exception du lint `disallowed_methods` (`clippy.toml` du paquet)
//! et sa raison ; un appel direct aux API bloquantes ailleurs dans le
//! paquet est refusé par la CI.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use collabview_core::ports::Clock;
use collabview_core::repo::StoreError;
use collabview_engine::installation::{Installation, InstallationError};
use collabview_engine::wipe::{WipePlan, WipeReport};
use collabview_store::{BackupInfo, OpenReport, Storage};

/// Identifiant d'installation puis base (ouverture du pilotage).
#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub(crate) fn open_base(
    config_dir: &Path,
    data_dir: &Path,
    clock: Arc<dyn Clock>,
) -> (
    Result<Installation, InstallationError>,
    Result<(Storage, OpenReport), StoreError>,
) {
    let data_exists = data_dir.join(collabview_store::MAIN_FILE).exists();
    let installation = collabview_engine::installation::load_or_create(config_dir, data_exists);
    (installation, Storage::open(data_dir, clock))
}

#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub(crate) fn close_store(store: Storage) -> Result<(), StoreError> {
    store.close()
}

#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub(crate) fn list_backups(data_dir: &Path) -> Result<Vec<BackupInfo>, StoreError> {
    collabview_store::list_backups(data_dir)
}

/// Récupération (ENF-RES-006). `restore` : la sauvegarde est vérifiée et
/// copiée **avant** que la base corrompue soit mise de côté
/// (`restore_backup_over_corrupt`) : une sauvegarde inutilisable laisse la
/// base en place et rend l'erreur. Sans `restore` : base corrompue mise de
/// côté (renommée), la prochaine ouverture crée une base vide. Rend le
/// fichier mis de côté.
#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub(crate) fn set_aside_and_restore(
    data_dir: &Path,
    now: collabview_core::clock::UtcDateTime,
    restore: Option<&Path>,
) -> Result<PathBuf, StoreError> {
    match restore {
        Some(b) => collabview_store::restore_backup_over_corrupt(data_dir, b, now),
        None => collabview_store::set_aside_corrupt(data_dir, now),
    }
}

/// Plan de la suppression complète (EXF-DAT-024).
#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub(crate) fn wipe_plan(config_dir: &Path, data_dir: &Path) -> Result<WipePlan, String> {
    let files = collabview_store::store_files(data_dir).map_err(|e| e.to_string())?;
    let files: Vec<(bool, PathBuf)> = files.into_iter().map(|f| (f.backup, f.path)).collect();
    collabview_engine::wipe::plan(config_dir, data_dir, &files).map_err(|e| e.to_string())
}

#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub(crate) fn wipe(plan: &WipePlan) -> WipeReport {
    collabview_engine::wipe::execute(plan)
}

#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub(crate) fn fingerprint(path: &Path) -> std::io::Result<collabview_engine::inputs::Fingerprint> {
    collabview_engine::inputs::fingerprint(path)
}

#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub(crate) fn verify(
    path: &Path,
    expected: &collabview_engine::inputs::Fingerprint,
    max_bytes: u64,
) -> Result<(), collabview_engine::inputs::InputCheckError> {
    collabview_engine::inputs::verify(path, expected, max_bytes)
}

/// Renommage atomique de la configuration (`ServicesInit::config_rename`,
/// appelé dans `spawn_blocking` par l'enregistrement des paramètres).
#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

/// Verrou d'instance (ENF-CNC-006), pris dans le `setup` de Tauri, sur le
/// fil principal, hors de l'exécuteur.
#[expect(
    clippy::disallowed_methods,
    reason = "setup de Tauri : fil principal, hors de l'exécuteur tokio"
)]
pub(crate) fn acquire_instance_lock(
    data_dir: &Path,
) -> Result<collabview_engine::instance::InstanceLock, collabview_engine::instance::InstanceLockError>
{
    collabview_engine::instance::acquire(data_dir)
}
