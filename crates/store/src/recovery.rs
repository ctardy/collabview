//! Sauvegardes et récupération d'une base corrompue (ENF-RES-006,
//! EXF-DAT-023). Aucune suppression automatique : les deux voies proposées
//! à l'utilisateur (restaurer la dernière sauvegarde, ou repartir d'une
//! base vide en gardant le fichier corrompu renommé) sont des fonctions
//! explicites, appelées base fermée. Toutes sont **bloquantes**.

use std::path::{Path, PathBuf};

use collabview_core::clock::UtcDateTime;
use collabview_core::repo::StoreError;
use rusqlite::{Connection, OpenFlags};

use crate::convert::{map_sqlite, ts_from_file_stamp, ts_to_file_stamp};
use crate::migrate::MAIN_SCHEMA_VERSION;
use crate::{BACKUP_DIR, MAIN_FILE};

/// Sorte de sauvegarde (03 §5 et §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackupKind {
    /// Avant migration (EXF-DAT-011) : toutes conservées.
    PreMigration,
    /// Quotidienne (EXF-DAT-023) : les 7 plus récentes conservées.
    Daily,
}

impl BackupKind {
    /// Segment du nom de fichier.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PreMigration => "pre-migration",
            Self::Daily => "daily",
        }
    }
}

/// Une sauvegarde `collabview-<sorte>-<version>-<horodatage>.sqlite3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInfo {
    /// Fichier.
    pub path: PathBuf,
    /// Sorte.
    pub kind: BackupKind,
    /// Version de schéma sauvegardée.
    pub version: i64,
    /// Date de la sauvegarde (UTC, depuis le nom).
    pub taken_at: UtcDateTime,
}

fn io(context: &'static str, e: &std::io::Error) -> StoreError {
    StoreError::Io {
        context,
        detail: e.to_string(),
    }
}

fn parse_backup_name(name: &str) -> Option<(BackupKind, i64, UtcDateTime)> {
    let rest = name.strip_prefix("collabview-")?.strip_suffix(".sqlite3")?;
    let (kind, rest) = [BackupKind::PreMigration, BackupKind::Daily]
        .into_iter()
        .find_map(|k| Some((k, rest.strip_prefix(k.as_str())?.strip_prefix('-')?)))?;
    let (version, stamp) = rest.split_once('-')?;
    Some((kind, version.parse().ok()?, ts_from_file_stamp(stamp)?))
}

/// Sauvegardes d'un dossier `backups/`, de la plus récente à la plus
/// ancienne ; dossier absent → liste vide. Un fichier au nom non reconnu
/// est ignoré et journalisé (`WARN`).
pub(crate) fn list_backups_in(dir: &Path) -> Result<Vec<BackupInfo>, StoreError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io("lecture du dossier des sauvegardes", &e)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| io("lecture du dossier des sauvegardes", &e))?;
        let name = entry.file_name();
        if is_part(&name) {
            // Sauvegarde en cours ou interrompue : jamais listée ni comptée
            // dans la rotation.
            continue;
        }
        let parsed = name.to_str().and_then(parse_backup_name);
        match parsed {
            Some((kind, version, taken_at)) => out.push(BackupInfo {
                path: entry.path(),
                kind,
                version,
                taken_at,
            }),
            None => {
                tracing::warn!(target: "collabview_store", "fichier inattendu dans le dossier des sauvegardes : ignoré");
            }
        }
    }
    out.sort_by(|a, b| b.taken_at.cmp(&a.taken_at).then(b.path.cmp(&a.path)));
    Ok(out)
}

/// Suffixe d'une sauvegarde en cours d'écriture : `VACUUM INTO` écrit
/// `<nom>.part`, renommé en `<nom>` une fois complet (03 §5).
pub(crate) const PART_SUFFIX: &str = ".part";

fn is_part(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.ends_with(PART_SUFFIX))
}

/// Supprime les sauvegardes `.part` laissées par un processus tué pendant
/// `VACUUM INTO` (appelé à l'ouverture). Un `.part` qui ne peut pas être
/// supprimé (encore ouvert par un autre processus) est laissé, signalé en
/// `WARN` : il n'est jamais listé ni restauré.
///
/// # Errors
/// [`StoreError::Io`] si le dossier ne peut pas être lu.
pub(crate) fn clean_orphan_parts(dir: &Path) -> Result<u64, StoreError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(io("lecture du dossier des sauvegardes", &e)),
    };
    let mut removed = 0;
    for entry in entries {
        let entry = entry.map_err(|e| io("lecture du dossier des sauvegardes", &e))?;
        if !is_part(&entry.file_name()) {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(e) => {
                tracing::warn!(target: "collabview_store", error = %e, "sauvegarde interrompue (.part) non supprimée : ignorée");
            }
        }
    }
    if removed > 0 {
        tracing::warn!(target: "collabview_store", removed, "sauvegardes interrompues (.part) supprimées");
    }
    Ok(removed)
}

/// Sauvegardes du dossier de données, de la plus récente à la plus ancienne.
///
/// # Errors
/// [`StoreError::Io`].
pub fn list_backups(data_dir: &Path) -> Result<Vec<BackupInfo>, StoreError> {
    list_backups_in(&data_dir.join(BACKUP_DIR))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Fichiers renommés par une mise de côté, dans l'ordre des renommages
/// (`-wal`, `-shm`, puis la base) : de quoi tout remettre en place.
#[derive(Debug)]
pub(crate) struct SetAside {
    /// Base mise de côté (`<nom>.corrupt-<horodatage>`).
    pub(crate) target: PathBuf,
    /// `(nom d'origine, nom mis de côté)` des fichiers renommés.
    moved: Vec<(PathBuf, PathBuf)>,
}

impl SetAside {
    /// Remet en place les fichiers renommés, en ordre inverse : la base
    /// d'abord, puis ses `-shm` et `-wal` (un `-wal` n'est jamais remis à
    /// côté d'une base absente). Un échec est journalisé (`ERROR`) : le
    /// fichier reste sous son nom mis de côté, jamais supprimé.
    pub(crate) fn put_back(self) {
        for (from, to) in self.moved.iter().rev() {
            match std::fs::rename(to, from) {
                Ok(()) => {}
                Err(e) => {
                    tracing::error!(target: "collabview_store", error = %e, file = %file_label(from), "fichier mis de côté non remis en place : il reste sous son nom mis de côté");
                    // La base n'a pas pu revenir : ses `-wal`/`-shm` restent
                    // de côté (jamais rejoués sur une autre base).
                    if !is_companion(from) {
                        return;
                    }
                }
            }
        }
        tracing::warn!(target: "collabview_store", "mise de côté annulée : fichiers remis en place");
    }
}

/// Nom de fichier, pour les journaux (jamais le chemin complet).
fn file_label(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// `-wal` ou `-shm` d'une base.
fn is_companion(path: &Path) -> bool {
    let name = file_label(path);
    name.ends_with("-wal") || name.ends_with("-shm")
}

/// Met de côté `path` et ses `-wal`/`-shm` (renommés en
/// `<nom>.corrupt-<horodatage>`), **tout ou rien** : toutes les cibles sont
/// vérifiées libres avant le premier renommage (jamais d'écrasement) ; le
/// `-wal` et le `-shm` sont renommés **avant** la base, de sorte qu'un
/// `-wal` ne reste jamais seul sous le nom actif (il serait rejoué sur la
/// base neuve suivante) ; un renommage en échec remet en place ceux déjà
/// faits ([`SetAside::put_back`]) et rend l'erreur.
pub(crate) fn set_aside_all(path: &Path, now: UtcDateTime) -> Result<SetAside, StoreError> {
    let suffix = format!(".corrupt-{}", ts_to_file_stamp(now)?);
    let target = with_suffix(path, &suffix);
    let pairs: Vec<(PathBuf, PathBuf)> = [
        (
            with_suffix(path, "-wal"),
            with_suffix(path, &format!("-wal{suffix}")),
        ),
        (
            with_suffix(path, "-shm"),
            with_suffix(path, &format!("-shm{suffix}")),
        ),
        (path.to_path_buf(), target.clone()),
    ]
    .into_iter()
    .filter(|(from, _)| from.exists())
    .collect();
    if let Some((_, taken)) = pairs.iter().find(|(_, to)| to.exists()) {
        return Err(StoreError::Io {
            context: "mise de côté d'une base corrompue",
            detail: format!("{} existe déjà", file_label(taken)),
        });
    }
    let mut done = SetAside {
        target,
        moved: Vec::with_capacity(pairs.len()),
    };
    for (from, to) in pairs {
        if let Err(e) = std::fs::rename(&from, &to) {
            tracing::error!(target: "collabview_store", error = %e, file = %file_label(&from), "mise de côté interrompue : fichiers déjà renommés remis en place");
            done.put_back();
            return Err(io("mise de côté d'une base corrompue", &e));
        }
        done.moved.push((from, to));
    }
    tracing::warn!(target: "collabview_store", "base corrompue mise de côté (renommée, conservée)");
    Ok(done)
}

/// [`set_aside_all`] ; rend la base mise de côté.
pub(crate) fn set_aside_file(path: &Path, now: UtcDateTime) -> Result<PathBuf, StoreError> {
    set_aside_all(path, now).map(|s| s.target)
}

/// « Repartir d'une base vide en conservant le fichier corrompu renommé »
/// (ENF-RES-006) : renomme `collabview.sqlite3` ; la prochaine ouverture
/// crée une base vide. Base fermée.
///
/// # Errors
/// [`StoreError::Io`] (fichier absent, cible déjà présente, renommage).
pub fn set_aside_corrupt(data_dir: &Path, now: UtcDateTime) -> Result<PathBuf, StoreError> {
    let main = data_dir.join(MAIN_FILE);
    if !main.exists() {
        return Err(StoreError::Io {
            context: "mise de côté d'une base corrompue",
            detail: format!("{MAIN_FILE} absent"),
        });
    }
    set_aside_file(&main, now)
}

/// Vérifie qu'une sauvegarde est utilisable avant toute restauration
/// (ENF-RES-006) : ouverture en lecture seule, `quick_check`, version de
/// schéma connue (une sauvegarde d'un schéma **plus récent** est refusée),
/// schéma présent : `user_version` d'au moins 1 et toutes les tables de ce
/// schéma (un fichier de 0 octet ou une base sans schéma est refusé).
///
/// # Errors
/// [`StoreError::Corrupt`] (fichier illisible, `quick_check` en échec,
/// schéma absent ou incomplet), [`StoreError::TooNew`] (schéma plus récent
/// que celui de l'application).
pub fn verify_backup(backup: &Path) -> Result<(), StoreError> {
    let conn = Connection::open_with_flags(
        backup,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    if check != "ok" {
        return Err(StoreError::Corrupt {
            file: MAIN_FILE,
            detail: format!("sauvegarde inutilisable : {check}"),
        });
    }
    let version = crate::migrate::user_version(&conn, MAIN_FILE)?;
    if version > MAIN_SCHEMA_VERSION {
        return Err(StoreError::TooNew {
            file: MAIN_FILE,
            found: version,
            supported: MAIN_SCHEMA_VERSION,
        });
    }
    if version < 1 {
        tracing::warn!(target: "collabview_store", version, "sauvegarde refusée : aucun schéma (user_version < 1)");
        return Err(StoreError::Corrupt {
            file: MAIN_FILE,
            detail: format!("sauvegarde inutilisable : aucun schéma (user_version {version})"),
        });
    }
    let missing = missing_tables(&conn, version)?;
    if !missing.is_empty() {
        tracing::warn!(target: "collabview_store", version, missing = ?missing, "sauvegarde refusée : tables du schéma absentes");
        return Err(StoreError::Corrupt {
            file: MAIN_FILE,
            detail: format!(
                "sauvegarde inutilisable : tables absentes du schéma {version} : {}",
                missing.join(", ")
            ),
        });
    }
    Ok(())
}

/// Tables que les migrations de `collabview.sqlite3` jusqu'à `version`
/// créent (rejouées sur une base en mémoire, référence exacte) et qui
/// manquent dans `conn`.
fn missing_tables(conn: &Connection, version: i64) -> Result<Vec<String>, StoreError> {
    let reference = Connection::open_in_memory().map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    for m in crate::migrate::MAIN.iter().filter(|m| m.version <= version) {
        reference
            .execute_batch(m.sql)
            .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    }
    let tables = |c: &Connection| -> Result<Vec<String>, StoreError> {
        let mut stmt = c
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sqlite(MAIN_FILE, &e))
    };
    let present = tables(conn)?;
    Ok(tables(&reference)?
        .into_iter()
        .filter(|t| !present.contains(t))
        .collect())
}

/// « Restaurer la dernière sauvegarde » (ENF-RES-006) : la sauvegarde est
/// vérifiée ([`verify_backup`]) puis copiée à la place de
/// `collabview.sqlite3`, qui doit avoir été mis de côté avant ([`set_aside_corrupt`]).
/// La sauvegarde reste en place. Base fermée.
///
/// # Errors
/// [`StoreError::Io`] (base encore présente, copie), [`StoreError::Corrupt`]
/// ou [`StoreError::TooNew`] (sauvegarde inutilisable).
pub fn restore_backup(data_dir: &Path, backup: &Path) -> Result<(), StoreError> {
    let main = data_dir.join(MAIN_FILE);
    for p in [
        main.clone(),
        with_suffix(&main, "-wal"),
        with_suffix(&main, "-shm"),
    ] {
        if p.exists() {
            return Err(StoreError::Io {
                context: "restauration",
                detail: format!(
                    "{MAIN_FILE} (ou son -wal/-shm) existe encore :                      mettre la base de côté avant de restaurer"
                ),
            });
        }
    }
    verify_backup(backup)?;
    let staging = with_suffix(&main, ".restoring");
    std::fs::copy(backup, &staging).map_err(|e| io("restauration (copie)", &e))?;
    std::fs::rename(&staging, &main).map_err(|e| io("restauration (renommage)", &e))?;
    tracing::info!(target: "collabview_store", "base restaurée depuis une sauvegarde");
    Ok(())
}

/// Restauration d'une base corrompue (ENF-RES-006), sans jamais perdre la
/// base en place sur un échec : la sauvegarde est **d'abord** vérifiée
/// ([`verify_backup`]) puis copiée sous `collabview.sqlite3.restoring` ;
/// seulement ensuite la base corrompue est mise de côté (renommée,
/// [`set_aside_corrupt`]) et la copie prend sa place. Sauvegarde
/// inutilisable ou copie impossible : la base corrompue reste en place,
/// intacte, et l'erreur est rendue. Mise de côté tout ou rien
/// ([`set_aside_all`]). Échec du dernier renommage : la base mise de côté
/// et ses `-wal`/`-shm` sont remis en place (`ERROR` si même cela échoue).
/// Rend le fichier mis de côté. Base fermée. **Bloquant.**
///
/// # Errors
/// [`StoreError::Corrupt`] ou [`StoreError::TooNew`] (sauvegarde
/// inutilisable), [`StoreError::Io`] (copie, mise de côté, renommage).
pub fn restore_backup_over_corrupt(
    data_dir: &Path,
    backup: &Path,
    now: UtcDateTime,
) -> Result<PathBuf, StoreError> {
    let main = data_dir.join(MAIN_FILE);
    if !main.exists() {
        return Err(StoreError::Io {
            context: "restauration",
            detail: format!("{MAIN_FILE} absent"),
        });
    }
    if let Err(e) = verify_backup(backup) {
        tracing::warn!(target: "collabview_store", error = %e, "sauvegarde inutilisable : base corrompue laissée en place");
        return Err(e);
    }
    let staging = with_suffix(&main, ".restoring");
    if let Err(e) = std::fs::copy(backup, &staging) {
        remove_staging(&staging);
        tracing::warn!(target: "collabview_store", error = %e, "copie de la sauvegarde impossible : base corrompue laissée en place");
        return Err(io("restauration (copie)", &e));
    }
    // Tout ou rien : un échec partiel a déjà tout remis en place.
    let aside = match set_aside_all(&main, now) {
        Ok(a) => a,
        Err(e) => {
            remove_staging(&staging);
            return Err(e);
        }
    };
    if let Err(e) = std::fs::rename(&staging, &main) {
        tracing::error!(target: "collabview_store", error = %e, "copie restaurée non mise en place : base corrompue et ses -wal/-shm remis en place");
        aside.put_back();
        remove_staging(&staging);
        return Err(io("restauration (renommage)", &e));
    }
    tracing::info!(target: "collabview_store", "base restaurée depuis une sauvegarde ; base corrompue mise de côté");
    Ok(aside.target)
}

/// Retire la copie de travail d'une restauration abandonnée (fichier créé
/// par la restauration elle-même) ; un échec est journalisé (`WARN`) : le
/// fichier `.restoring` est connu de la suppression complète.
fn remove_staging(staging: &Path) {
    match std::fs::remove_file(staging) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(target: "collabview_store", error = %e, "copie de restauration abandonnée non supprimée");
        }
    }
}

/// Fichier de la base dans le dossier de données, pour la suppression
/// complète (EXF-DAT-024) : rôle et chemin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreFile {
    /// `true` : sauvegarde (dossier `backups/`) ; `false` : base.
    pub backup: bool,
    /// Fichier.
    pub path: PathBuf,
}

/// Fichiers que la base a créés dans `data_dir` et qui existent : les deux
/// bases et leurs `-wal`/`-shm`/`-journal`, les fichiers mis de côté
/// (`.corrupt-<horodatage>`, `.restoring`), et dans `backups/` les
/// sauvegardes et leurs `.part`. Un fichier au nom inconnu n'est jamais
/// listé : il n'est donc jamais supprimé (EXF-DAT-024, aucun fichier hors
/// du périmètre de l'application). **Bloquant.**
///
/// # Errors
/// [`StoreError::Io`] si un dossier ne peut pas être lu.
pub fn store_files(data_dir: &Path) -> Result<Vec<StoreFile>, StoreError> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(data_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(io("lecture du dossier de données", &e)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| io("lecture du dossier de données", &e))?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_base_file(&name) && entry.path().is_file() {
            out.push(StoreFile {
                backup: false,
                path: entry.path(),
            });
        }
    }
    let backups = data_dir.join(BACKUP_DIR);
    let entries = match std::fs::read_dir(&backups) {
        Ok(e) => Some(e),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(io("lecture du dossier des sauvegardes", &e)),
    };
    for entry in entries.into_iter().flatten() {
        let entry = entry.map_err(|e| io("lecture du dossier des sauvegardes", &e))?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let base = name.strip_suffix(PART_SUFFIX).unwrap_or(&name);
        if parse_backup_name(base).is_some() && entry.path().is_file() {
            out.push(StoreFile {
                backup: true,
                path: entry.path(),
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Nom d'un fichier de base créé par `collabview-store`.
fn is_base_file(name: &str) -> bool {
    [crate::MAIN_FILE, crate::OUTPUTS_FILE].iter().any(|base| {
        let Some(rest) = name.strip_prefix(base) else {
            return false;
        };
        let rest = ["-wal", "-shm", "-journal"]
            .iter()
            .find_map(|s| rest.strip_prefix(s))
            .unwrap_or(rest);
        rest.is_empty()
            || rest == ".restoring"
            || rest
                .strip_prefix(".corrupt-")
                .is_some_and(|stamp| ts_from_file_stamp(stamp).is_some())
    })
}
