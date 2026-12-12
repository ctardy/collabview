//! Suppression complète des données locales (EXF-DAT-024) : plan puis
//! exécution, **bloquants**.
//!
//! Périmètre fermé (jamais de suppression récursive, jamais un fichier au
//! nom inconnu) :
//! - fichiers de la base, listés par `collabview-store` et transmis par la
//!   racine de composition (bases, `-wal`/`-shm`, fichiers mis de côté,
//!   sauvegardes) ;
//! - journaux `logs/collabview.AAAA-MM-JJ.log` du dossier de données ;
//! - verrou d'instance `instance.lock` ;
//! - dossier de configuration : `config.toml`, `config.toml.tmp`,
//!   `installation-id` (décision du 2026-12-12, 03 §7 : « aucun fichier
//!   dans les dossiers de l'application ») ;
//! - puis les dossiers `logs/`, `backups/`, le dossier de données et le
//!   dossier de configuration, **seulement s'ils sont vides**.
//!
//! Les entrées du coffre sont supprimées par la racine de composition
//! (adaptateur `collabview-auth`), qui les ajoute au compte rendu.
//!
//! Jamais de lien suivi : un lien symbolique ou une jonction NTFS (point
//! de réanalyse) n'est ni mesuré, ni parcouru, ni supprimé ; un dossier
//! `logs/` ou `backups/` qui en est un est laissé tel quel, signalé en
//! `WARN` (ses fichiers ne sont pas ceux de l'application).
//!
//! Refus de la suppression tant qu'un runtime `app` est actif : règle
//! commune à l'application et à la CLI, [`active_app_runtimes`].

use std::path::{Path, PathBuf};

use collabview_core::clock::UtcDateTime;
use collabview_core::repo::{RuntimeRepo, StoreError};

use crate::config::CONFIG_FILE_NAME;
use crate::installation::INSTALLATION_FILE;
use crate::instance::LOCK_FILE;

/// Dossier des journaux dans le dossier de données (10 §2).
pub const LOGS_DIR: &str = "logs";
/// Dossier des sauvegardes (03 §5).
pub const BACKUPS_DIR: &str = "backups";

/// Catégorie d'un élément supprimé (volumes de la confirmation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WipeKind {
    /// Bases SQLite et fichiers associés.
    Database,
    /// Sauvegardes.
    Backup,
    /// Journaux.
    Log,
    /// Configuration et identifiant d'installation.
    Config,
    /// Verrou d'instance.
    Lock,
}

impl WipeKind {
    /// Nom stable (journaux, interface).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Backup => "backup",
            Self::Log => "log",
            Self::Config => "config",
            Self::Lock => "lock",
        }
    }
}

/// Fichier à supprimer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WipeItem {
    /// Catégorie.
    pub kind: WipeKind,
    /// Fichier.
    pub path: PathBuf,
    /// Taille au moment du plan.
    pub bytes: u64,
}

/// Plan de suppression : volumes connus avant la confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WipePlan {
    /// Fichiers, dans l'ordre de suppression.
    pub items: Vec<WipeItem>,
    /// Dossiers retirés s'ils sont vides, du plus profond au moins profond.
    pub dirs: Vec<PathBuf>,
}

impl WipePlan {
    /// Nombre de fichiers et octets d'une catégorie.
    #[must_use]
    pub fn volume(&self, kind: WipeKind) -> (u64, u64) {
        self.items
            .iter()
            .filter(|i| i.kind == kind)
            .fold((0, 0), |(n, b), i| (n + 1, b + i.bytes))
    }
}

/// Compte rendu : éléments retirés et échecs (jamais ignorés).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WipeReport {
    /// Fichiers supprimés.
    pub removed: Vec<WipeItem>,
    /// Dossiers vides retirés.
    pub removed_dirs: Vec<PathBuf>,
    /// Fichiers non supprimés et la raison.
    pub failed: Vec<(WipeItem, String)>,
    /// Dossiers laissés (non vides, ou erreur) et la raison.
    pub kept_dirs: Vec<(PathBuf, String)>,
}

impl WipeReport {
    /// Vrai si tous les fichiers du plan ont été supprimés.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.failed.is_empty()
    }
}

/// Erreur de préparation du plan.
#[derive(Debug, thiserror::Error)]
#[error("plan de suppression : {context} : {source}")]
pub struct WipeError {
    /// Étape.
    pub context: &'static str,
    /// Erreur d'entrée-sortie.
    #[source]
    pub source: std::io::Error,
}

impl WipeError {
    /// Code stable (02 §4).
    #[must_use]
    pub fn code(&self) -> &'static str {
        "DATA_DELETE_FAILED"
    }
}

/// Runtimes d'origine `app` non terminés enregistrés en base
/// (EXF-DAT-024, 03 §7) : règle du refus `RUNTIMES_ACTIVE` quand le
/// pilotage ne tourne pas (CLI, ou application avant son démarrage). Les
/// runtimes `discovered` (autre installation, Colab direct) ne comptent
/// pas : ils ne dépendent pas des données locales.
///
/// # Errors
/// Erreur de la base.
pub async fn active_app_runtimes<R: RuntimeRepo + ?Sized>(
    repo: &R,
    now: UtcDateTime,
) -> Result<usize, StoreError> {
    Ok(repo
        .list_for_pilot(now)
        .await?
        .iter()
        .filter(|r| r.counts_toward_max())
        .count())
}

/// Vrai si `path` est un lien symbolique ou un point de réanalyse
/// (jonction NTFS comprise), sans jamais le suivre.
fn is_link(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        /// `FILE_ATTRIBUTE_REPARSE_POINT` (API Windows).
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Dossier réel (ni lien ni jonction) ; absent → `false`. Un lien ou une
/// jonction est signalé en `WARN` et jamais parcouru.
fn real_dir(path: &Path, what: &'static str) -> Result<bool, WipeError> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if is_link(&m) => {
            tracing::warn!(
                op = "data_delete_all",
                dir = what,
                "dossier qui est un lien ou une jonction : jamais suivi, laissé tel quel"
            );
            Ok(false)
        }
        Ok(m) => Ok(m.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(WipeError {
            context: "nature d'un dossier",
            source,
        }),
    }
}

/// Taille d'un fichier ordinaire ; lien, jonction, dossier ou absent →
/// `None` (jamais suivi, jamais supprimé).
fn size(path: &Path) -> Result<Option<u64>, WipeError> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if is_link(&m) => {
            tracing::warn!(
                op = "data_delete_all",
                "fichier qui est un lien : jamais suivi, laissé tel quel"
            );
            Ok(None)
        }
        Ok(m) if m.is_file() => Ok(Some(m.len())),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(WipeError {
            context: "taille d'un fichier",
            source,
        }),
    }
}

fn is_log_name(name: &str) -> bool {
    let Some(day) = name
        .strip_prefix("collabview.")
        .and_then(|r| r.strip_suffix(".log"))
    else {
        return false;
    };
    let b = day.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Prépare le plan. `store_files` : fichiers de la base (`true` =
/// sauvegarde), listés par `collabview-store`.
///
/// # Errors
/// [`WipeError`] si un dossier ou une taille ne peut pas être lu.
pub fn plan(
    config_dir: &Path,
    data_dir: &Path,
    store_files: &[(bool, PathBuf)],
) -> Result<WipePlan, WipeError> {
    let mut items = Vec::new();
    let backups_real = real_dir(&data_dir.join(BACKUPS_DIR), "backups")?;
    for (backup, path) in store_files {
        // Sauvegardes vues à travers un lien ou une jonction : hors du
        // périmètre, jamais supprimées.
        if *backup && !backups_real {
            continue;
        }
        if let Some(bytes) = size(path)? {
            items.push(WipeItem {
                kind: if *backup {
                    WipeKind::Backup
                } else {
                    WipeKind::Database
                },
                path: path.clone(),
                bytes,
            });
        }
    }
    let logs = data_dir.join(LOGS_DIR);
    let logs_entries = if real_dir(&logs, "logs")? {
        std::fs::read_dir(&logs)
    } else {
        Err(std::io::Error::from(std::io::ErrorKind::NotFound))
    };
    match logs_entries {
        Ok(entries) => {
            let mut found = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|source| WipeError {
                    context: "lecture du dossier des journaux",
                    source,
                })?;
                if entry.file_name().to_str().is_some_and(is_log_name)
                    && let Some(bytes) = size(&entry.path())?
                {
                    found.push(WipeItem {
                        kind: WipeKind::Log,
                        path: entry.path(),
                        bytes,
                    });
                }
            }
            found.sort_by(|a, b| a.path.cmp(&b.path));
            items.extend(found);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(WipeError {
                context: "lecture du dossier des journaux",
                source,
            });
        }
    }
    let tmp = format!("{CONFIG_FILE_NAME}.tmp");
    for (kind, path) in [
        (WipeKind::Config, config_dir.join(CONFIG_FILE_NAME)),
        (WipeKind::Config, config_dir.join(&tmp)),
        (WipeKind::Config, config_dir.join(INSTALLATION_FILE)),
        (WipeKind::Lock, data_dir.join(LOCK_FILE)),
    ] {
        if let Some(bytes) = size(&path)? {
            items.push(WipeItem { kind, path, bytes });
        }
    }
    let mut dirs = Vec::new();
    // Un lien ou une jonction n'est jamais retiré : seuls les vrais
    // dossiers (ou absents) entrent dans le plan.
    for (dir, real) in [
        (data_dir.join(LOGS_DIR), real_dir(&logs, "logs")?),
        (data_dir.join(BACKUPS_DIR), backups_real),
    ] {
        if real {
            dirs.push(dir);
        }
    }
    dirs.push(data_dir.to_path_buf());
    if config_dir != data_dir {
        dirs.push(config_dir.to_path_buf());
    }
    Ok(WipePlan { items, dirs })
}

/// Exécute le plan : chaque fichier est supprimé (un fichier déjà absent
/// compte comme retiré), chaque échec est gardé avec sa raison et
/// journalisé (`ERROR`), puis les dossiers vides sont retirés.
#[must_use]
pub fn execute(plan: &WipePlan) -> WipeReport {
    let mut report = WipeReport::default();
    for item in &plan.items {
        match std::fs::remove_file(&item.path) {
            Ok(()) => report.removed.push(item.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                report.removed.push(item.clone());
            }
            Err(e) => {
                tracing::error!(op = "data_delete_all", kind = item.kind.as_str(), error = %e, "fichier non supprimé");
                report.failed.push((item.clone(), e.to_string()));
            }
        }
    }
    for dir in &plan.dirs {
        match std::fs::remove_dir(dir) {
            Ok(()) => report.removed_dirs.push(dir.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(op = "data_delete_all", error = %e, "dossier laissé (non vide ou inaccessible)");
                report.kept_dirs.push((dir.clone(), e.to_string()));
            }
        }
    }
    tracing::info!(
        op = "data_delete_all",
        removed = report.removed.len(),
        failed = report.failed.len(),
        dirs_removed = report.removed_dirs.len(),
        "suppression des données locales terminée"
    );
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_names_are_recognised_strictly() {
        assert!(is_log_name("collabview.2026-12-12.log"));
        for bad in [
            "collabview.2026-12-12.log.bak",
            "autre.2026-12-12.log",
            "collabview.2026-1a-12.log",
            "collabview..log",
        ] {
            assert!(!is_log_name(bad), "{bad}");
        }
    }
}
