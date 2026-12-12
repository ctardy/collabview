//! Instance unique (ENF-CNC-006) : verrou de fichier exclusif
//! `instance.lock` dans le dossier de données, tenu par l'application et
//! par toute commande de la CLI qui écrit. Verrou de l'OS (`File::try_lock`),
//! libéré à la fermeture du fichier, donc à la mort du processus.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use collabview_core::ErrorKind;

/// Nom du fichier de verrou (ENF-CNC-006).
pub const LOCK_FILE: &str = "instance.lock";

/// Code de sortie d'une commande CLI refusée parce que l'application
/// tourne (ENF-CNC-006).
pub const APP_RUNNING_EXIT_CODE: u8 = 3;

/// Verrou d'instance tenu ; libéré à la libération de la valeur.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
    path: PathBuf,
}

impl InstanceLock {
    /// Chemin du fichier de verrou.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Échec de la prise du verrou.
#[derive(Debug, thiserror::Error)]
pub enum InstanceLockError {
    /// Une autre instance tient le verrou (`APP_RUNNING`).
    #[error("APP_RUNNING : une autre instance de collabview tient le verrou {0}")]
    AppRunning(PathBuf),
    /// Fichier de verrou inaccessible.
    #[error("verrou d'instance {path} : {source}")]
    Io {
        /// Chemin du verrou.
        path: PathBuf,
        /// Erreur du système.
        #[source]
        source: std::io::Error,
    },
}

impl InstanceLockError {
    /// Code stable (`APP_RUNNING` vient de ENF-CNC-006 ; `INSTANCE_LOCK_IO`
    /// est **proposé**, la spécification ne nomme pas cette erreur).
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::AppRunning(_) => "APP_RUNNING",
            Self::Io { .. } => "INSTANCE_LOCK_IO",
        }
    }

    /// Classement (02 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::AppRunning(_) => ErrorKind::UserAction,
            Self::Io { .. } => ErrorKind::Fatal,
        }
    }
}

/// Prend le verrou d'instance dans `data_dir` (qui doit exister), sans
/// attendre.
///
/// # Errors
/// [`InstanceLockError::AppRunning`] si une autre instance le tient.
pub fn acquire(data_dir: &Path) -> Result<InstanceLock, InstanceLockError> {
    let path = data_dir.join(LOCK_FILE);
    let io_err = |source| InstanceLockError::Io {
        path: path.clone(),
        source,
    };
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(io_err)?;
    match file.try_lock() {
        Ok(()) => {
            tracing::debug!(op = "instance_lock", "verrou d'instance pris");
            Ok(InstanceLock { _file: file, path })
        }
        Err(TryLockError::WouldBlock) => Err(InstanceLockError::AppRunning(path)),
        Err(TryLockError::Error(e)) => Err(io_err(e)),
    }
}
