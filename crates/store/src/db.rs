//! Ouverture des deux bases, threads dédiés, sorties et maintenance
//! (03 §4 à §6, ENF-RES-006).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use collabview_core::clock::UtcDateTime;
use collabview_core::ports::Clock;
use collabview_core::repo::{RunId, StoreError};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

use crate::convert::{map_sqlite, ts_to_sql, u64_from_sql, u64_to_sql};
use crate::migrate::{self, MAIN, Migration, OUTPUTS};
use crate::recovery::{
    BackupInfo, BackupKind, clean_orphan_parts, list_backups_in, set_aside_file,
};
use crate::worker::Worker;
use crate::{BACKUP_DIR, BACKUPS_KEPT, MAIN_FILE, OUTPUTS_FILE};

/// `busy_timeout=5000` (03 §4).
const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);
/// Connexions de lecture de `collabview.sqlite3` (02 §3 : « en pool »).
const MAIN_READERS: usize = 2;
/// Délai entre deux sauvegardes quotidiennes (EXF-DAT-023).
const DAILY: time::Duration = time::Duration::hours(24);

/// Ouverture de `outputs.sqlite3` (EXF-DAT-026, EXF-DAT-027).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputsOpening {
    /// Fichier existant ouvert.
    Existing,
    /// Fichier absent : créé vide. Si des runs avaient une sortie, elle est
    /// perdue (EXF-DAT-026) : voir [`OpenReport::runs_marked_output_lost`].
    Created,
    /// Fichier corrompu mis de côté (renommé, jamais supprimé) et fichier
    /// vide recréé (EXF-DAT-027). À signaler par un bandeau.
    RecreatedAfterCorruption {
        /// Fichier corrompu renommé.
        set_aside: PathBuf,
    },
}

/// Compte rendu d'ouverture, à présenter par l'appelant (bandeaux).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenReport {
    /// Versions appliquées à `collabview.sqlite3`.
    pub main_migrations: Vec<i64>,
    /// Sauvegarde `VACUUM INTO` faite avant migration (EXF-DAT-011).
    pub backup: Option<PathBuf>,
    /// Ouverture de `outputs.sqlite3`.
    pub outputs: OutputsOpening,
    /// Versions appliquées à `outputs.sqlite3`.
    pub outputs_migrations: Vec<i64>,
    /// Runs passés `output_lost` parce que `outputs.sqlite3` a été recréé
    /// (EXF-DAT-026, EXF-DAT-027).
    pub runs_marked_output_lost: u64,
    /// Base ouverte en mode **lecture seule explicite** (ENF-RES-005) :
    /// toute écriture rend [`StoreError::ReadOnly`]. À signaler par un
    /// bandeau rouge.
    pub read_only: bool,
}

/// Tailles des fichiers (EXF-DAT-025 : Paramètres et `doctor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileSizes {
    /// `collabview.sqlite3` et son journal WAL.
    pub main_bytes: u64,
    /// `outputs.sqlite3` et son journal WAL.
    pub outputs_bytes: u64,
    /// Total du dossier `backups/`.
    pub backups_bytes: u64,
}

/// Morceau de sortie conservé (03 §4, `run_output_chunk`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputChunk {
    /// Numéro d'ordre.
    pub seq: u64,
    /// Position dans la sortie.
    pub byte_offset: u64,
    /// Octets.
    pub data: Vec<u8>,
}

/// Recréation de `outputs.sqlite3` corrompu, base ouverte (EXF-DAT-027).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputsRecreated {
    /// Fichier corrompu renommé (jamais supprimé).
    pub set_aside: PathBuf,
    /// Runs passés `output_lost`.
    pub runs_marked_output_lost: u64,
}

/// Compte rendu de la maintenance de démarrage (EXF-DAT-028).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaintenanceReport {
    /// Runs dont les sorties ont été purgées depuis la file.
    pub purged_from_queue: u64,
    /// Runs inconnus de `collabview.sqlite3` dont les morceaux ont été supprimés.
    pub orphans_swept: u64,
}

/// Base locale : `collabview.sqlite3` et `outputs.sqlite3`, chacun avec une
/// connexion d'écriture et des connexions de lecture sur des threads
/// dédiés. Implémente les dépôts de `collabview_core::repo`.
pub struct Storage {
    data_dir: PathBuf,
    clock: Arc<dyn Clock>,
    main_w: Worker,
    main_r: Worker,
    /// Connexions de `outputs.sqlite3` ; `None` seulement en lecture seule
    /// explicite sans `outputs.sqlite3` utilisable
    /// ([`Storage::open_read_only`]) : toute opération sur les sorties rend
    /// alors une erreur, jamais un résultat vide.
    out_w: Option<Worker>,
    out_r: Option<Worker>,
    /// Ouverte en lecture seule explicite (ENF-RES-005) : écritures refusées.
    read_only: bool,
    /// Une opération sur `collabview.sqlite3` a rendu `Corrupt`
    /// (`SQLITE_CORRUPT` à tout moment, ou `quick_check`, ENF-RES-006).
    main_corrupt: Arc<AtomicBool>,
}

/// Issue de [`Storage::open_read_only`].
pub enum ReadOnlyOpening {
    /// Base ouverte en lecture seule explicite.
    Opened(Box<Storage>),
    /// Base sans schéma (`user_version` 0, aucune table) : aucune donnée,
    /// aucun runtime enregistré.
    NoSchema,
    /// Base lisible d'un schéma plus ancien que l'application : à migrer
    /// (par l'application), jamais lue ici.
    NeedsMigration {
        /// `user_version` lue.
        found: i64,
        /// Version de l'application.
        supported: i64,
    },
}

impl ReadOnlyOpening {
    /// Description courte (journaux, messages de test).
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Opened(_) => "base ouverte".to_owned(),
            Self::NoSchema => "base sans schéma".to_owned(),
            Self::NeedsMigration { found, supported } => {
                format!("base en version {found}, à migrer vers {supported}")
            }
        }
    }
}

/// `outputs.sqlite3` non ouvert (lecture seule explicite sans fichier
/// utilisable).
fn outputs_unavailable() -> StoreError {
    StoreError::Io {
        context: "sorties (outputs.sqlite3)",
        detail: "non ouvert : lecture seule explicite sans outputs.sqlite3 utilisable".to_owned(),
    }
}

/// Ouvre une connexion avec `busy_timeout`.
fn connect(path: &Path, file: &'static str, flags: OpenFlags) -> Result<Connection, StoreError> {
    let conn = Connection::open_with_flags(path, flags).map_err(|e| map_sqlite(file, &e))?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| map_sqlite(file, &e))?;
    Ok(conn)
}

/// Résultat de [`prepare`].
struct Prepared {
    conn: Connection,
    /// Versions appliquées.
    applied: Vec<i64>,
    /// Sauvegarde `pre-migration` (EXF-DAT-011).
    backup: Option<PathBuf>,
    /// Base **neuve** : vide à l'ouverture (`page_count == 0`), que le
    /// fichier soit absent ou de 0 octet (processus tué à la création).
    fresh: bool,
    /// Fichier en lecture seule : `conn` est une connexion en lecture seule
    /// (ENF-RES-005).
    read_only: bool,
}

/// Connexion d'écriture prête : version vérifiée avant toute écriture
/// (EXF-DAT-012), réglages de 03 §4, sauvegarde puis migrations. Fichier
/// en lecture seule et base à jour : connexion en lecture seule explicite
/// (ENF-RES-005).
fn prepare(
    path: &Path,
    file: &'static str,
    migrations: &[Migration],
    backups: Option<&Path>,
    now: UtcDateTime,
) -> Result<Prepared, StoreError> {
    if path.exists() {
        // Refus avant toute écriture (EXF-DAT-012), par une connexion en
        // lecture seule : fermer une connexion en écriture ferait le point
        // de contrôle d'un `-wal` présent et réécrirait le fichier.
        let ro = connect(
            path,
            file,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let version = migrate::user_version(&ro, file)?;
        migrate::ensure_not_too_new(file, version, migrations)?;
    }
    let mut conn = connect(
        path,
        file,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    // Relue sur la connexion d'écriture (le fichier a pu changer entre-temps).
    let version = migrate::user_version(&conn, file)?;
    migrate::ensure_not_too_new(file, version, migrations)?;
    let page_count: i64 = conn
        .pragma_query_value(None, "page_count", |r| r.get(0))
        .map_err(|e| map_sqlite(file, &e))?;
    let fresh = page_count == 0;
    // SQLite ouvre en lecture seule, sans erreur, un fichier non inscriptible
    // demandé en lecture-écriture : vérifié ici plutôt que découvert à la
    // première écriture.
    if conn
        .is_readonly(rusqlite::MAIN_DB)
        .map_err(|e| map_sqlite(file, &e))?
    {
        if version < migrate::latest(migrations) {
            tracing::error!(target: "collabview_store", file, version, "base en lecture seule : migration impossible (ENF-RES-005)");
            return Err(StoreError::ReadOnly { file });
        }
        drop(conn);
        let conn = connect(
            path,
            file,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        tracing::warn!(target: "collabview_store", file, "base en lecture seule : ouverture en lecture seule explicite (ENF-RES-005)");
        return Ok(Prepared {
            conn,
            applied: Vec::new(),
            backup: None,
            fresh,
            read_only: true,
        });
    }
    if fresh {
        // Doit précéder la création des tables.
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
            .map_err(|e| map_sqlite(file, &e))?;
    }
    let mode = switch_to_wal(&conn, file)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Sqlite {
            code: -1,
            detail: format!("{file} : journal_mode WAL refusé (mode {mode})"),
        });
    }
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| map_sqlite(file, &e))?;
    // Sauvegarde avant migration d'une base existante (EXF-DAT-011) ; une
    // base neuve est vide : rien à sauvegarder (03 §5).
    let backup =
        match backups {
            Some(dir) if !fresh && version < migrate::latest(migrations) => Some(
                migrate::vacuum_into(&conn, file, dir, BackupKind::PreMigration, version, now)?,
            ),
            _ => None,
        };
    let applied = migrate::apply(&mut conn, file, migrations)?;
    Ok(Prepared {
        conn,
        applied,
        backup,
        fresh,
        read_only: false,
    })
}

/// Passage en `journal_mode=WAL`. Sur une base encore en mode rollback,
/// deux processus qui ouvrent la base au même instant peuvent s'interbloquer
/// sur ce changement ; SQLite rend alors `SQLITE_BUSY` **sans** attendre
/// `busy_timeout` (constaté par `concurrent_first_open_applies_migrations_once`).
/// Relance bornée et documentée (02 §4) : nouvel essai toutes les 50 ms,
/// au plus pendant `busy_timeout` (5 s), puis [`StoreError::Locked`].
fn switch_to_wal(conn: &Connection, file: &'static str) -> Result<String, StoreError> {
    const STEP: Duration = Duration::from_millis(50);
    let started = std::time::Instant::now();
    loop {
        match conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0)) {
            Ok(mode) => return Ok(mode),
            Err(e) => {
                let err = map_sqlite(file, &e);
                if err != StoreError::Locked || started.elapsed() >= BUSY_TIMEOUT {
                    return Err(err);
                }
                tracing::debug!(target: "collabview_store", file, "passage en WAL bloqué par une autre connexion : nouvel essai");
                std::thread::sleep(STEP);
            }
        }
    }
}

fn readers(path: &Path, file: &'static str, n: usize) -> Result<Vec<Connection>, StoreError> {
    (0..n)
        .map(|_| {
            connect(
                path,
                file,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
        })
        .collect()
}

/// `outputs.sqlite3` quand la base principale est en lecture seule
/// (ENF-RES-005) : connexion en lecture seule sur un fichier existant et à
/// jour. Absent, vide ou à migrer : [`StoreError::ReadOnly`], car le
/// marquage `output_lost` (EXF-DAT-026) exigerait d'écrire la base principale.
fn open_outputs_read_only(path: &Path) -> Result<Connection, StoreError> {
    if !path.exists() {
        tracing::error!(target: "collabview_store", file = OUTPUTS_FILE, "base principale en lecture seule et outputs.sqlite3 absent : ouverture impossible (ENF-RES-005)");
        return Err(StoreError::ReadOnly { file: MAIN_FILE });
    }
    let conn = connect(
        path,
        OUTPUTS_FILE,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let version = migrate::user_version(&conn, OUTPUTS_FILE)?;
    migrate::ensure_not_too_new(OUTPUTS_FILE, version, OUTPUTS)?;
    if version < migrate::latest(OUTPUTS) {
        tracing::error!(target: "collabview_store", file = OUTPUTS_FILE, version, "base principale en lecture seule et outputs.sqlite3 à migrer : ouverture impossible (ENF-RES-005)");
        return Err(StoreError::ReadOnly { file: MAIN_FILE });
    }
    Ok(conn)
}

/// Ferme la connexion `c` en la remplaçant par une base en mémoire, vide
/// (EXF-DAT-027) ; un échec de fermeture est journalisé (`WARN`), la
/// connexion est alors libérée par `drop`.
fn detach(c: &mut Connection, role: &'static str) -> Result<(), StoreError> {
    let placeholder = Connection::open_in_memory().map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
    let old = std::mem::replace(c, placeholder);
    if let Err((conn, e)) = old.close() {
        tracing::warn!(target: "collabview_store", file = OUTPUTS_FILE, role, error = %e, "fermeture d'une connexion de outputs.sqlite3 en échec : libérée");
        drop(conn);
    }
    Ok(())
}

/// `PRAGMA quick_check` : `Corrupt` si le résultat n'est pas `ok`.
fn quick_check(conn: &Connection, file: &'static str) -> Result<(), StoreError> {
    let mut stmt = conn
        .prepare("PRAGMA quick_check")
        .map_err(|e| map_sqlite(file, &e))?;
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .map_err(|e| map_sqlite(file, &e))?
        .collect::<Result<_, _>>()
        .map_err(|e| map_sqlite(file, &e))?;
    if rows.len() == 1 && rows[0] == "ok" {
        return Ok(());
    }
    let detail = rows.into_iter().take(5).collect::<Vec<_>>().join(" ; ");
    tracing::error!(target: "collabview_store", file, detail = %detail, "quick_check en échec : base corrompue");
    Err(StoreError::Corrupt { file, detail })
}

fn file_len(path: &Path) -> Result<u64, StoreError> {
    match std::fs::metadata(path) {
        Ok(m) => Ok(m.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(StoreError::Io {
            context: "taille d'un fichier",
            detail: e.to_string(),
        }),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Met les runs en file de purge et les marque `output_purged`, dans une
/// seule transaction (EXF-DAT-028).
fn queue_purge(conn: &mut Connection, ids: &[String], queued_at: &str) -> Result<(), StoreError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    for id in ids {
        tx.execute("UPDATE run SET output_purged = 1 WHERE id = ?1", [id])
            .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
        tx.execute(
            "INSERT OR IGNORE INTO pending_output_purge (run_id, queued_at) VALUES (?1, ?2)",
            params![id, queued_at],
        )
        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    }
    tx.commit().map_err(|e| map_sqlite(MAIN_FILE, &e))
}

impl Storage {
    /// Ouvre (et crée au besoin) les deux bases du dossier de données.
    /// **Bloquant** : à appeler hors de l'exécuteur `tokio`.
    ///
    /// Ordre : `collabview.sqlite3` (refus `DB_TOO_NEW` sans écriture,
    /// `Corrupt` sans recréation, sauvegarde puis migrations), puis
    /// `outputs.sqlite3` (recréé de façon signalée s'il est corrompu ;
    /// absent ou recréé → runs `output_lost`).
    ///
    /// # Errors
    /// [`StoreError::TooNew`], [`StoreError::Corrupt`] (base principale),
    /// [`StoreError::Locked`], [`StoreError::Io`], autre erreur SQLite.
    pub fn open(data_dir: &Path, clock: Arc<dyn Clock>) -> Result<(Self, OpenReport), StoreError> {
        Self::open_with(data_dir, clock, MAIN)
    }

    /// [`Storage::open`] avec une liste de migrations de la base
    /// principale : seuls les tests en passent une autre
    /// (`migrate::MAIN_V1`, `cfg(test)`).
    fn open_with(
        data_dir: &Path,
        clock: Arc<dyn Clock>,
        main_migrations: &[Migration],
    ) -> Result<(Self, OpenReport), StoreError> {
        if !data_dir.is_dir() {
            return Err(StoreError::Io {
                context: "dossier de données",
                detail: "absent : il est créé par l'appelant (ENF-SEC-005)".to_owned(),
            });
        }
        let now = clock.now();
        let main_path = data_dir.join(MAIN_FILE);
        let backups = data_dir.join(BACKUP_DIR);
        // Sauvegardes interrompues (`.part`) : jamais restaurables, retirées.
        clean_orphan_parts(&backups)?;
        let Prepared {
            conn: main_conn,
            applied: main_migrations,
            backup,
            read_only,
            ..
        } = prepare(&main_path, MAIN_FILE, main_migrations, Some(&backups), now)?;

        let out_path = data_dir.join(OUTPUTS_FILE);
        let (out_conn, outputs_migrations, outputs) = if read_only {
            (
                open_outputs_read_only(&out_path)?,
                Vec::new(),
                OutputsOpening::Existing,
            )
        } else {
            match prepare(&out_path, OUTPUTS_FILE, OUTPUTS, None, now) {
                Ok(p) if p.read_only => {
                    tracing::error!(target: "collabview_store", file = OUTPUTS_FILE, "outputs.sqlite3 en lecture seule alors que la base principale est inscriptible (ENF-RES-005)");
                    return Err(StoreError::ReadOnly { file: OUTPUTS_FILE });
                }
                Ok(p) => {
                    // Fichier absent ou vide : les sorties éventuelles sont perdues.
                    let opening = if p.fresh {
                        OutputsOpening::Created
                    } else {
                        OutputsOpening::Existing
                    };
                    (p.conn, p.applied, opening)
                }
                Err(StoreError::Corrupt { detail, .. }) => {
                    let set_aside = set_aside_file(&out_path, now)?;
                    tracing::warn!(target: "collabview_store", file = OUTPUTS_FILE, detail = %detail, "outputs.sqlite3 corrompu : mis de côté et recréé vide (EXF-DAT-027)");
                    let p = prepare(&out_path, OUTPUTS_FILE, OUTPUTS, None, now)?;
                    (
                        p.conn,
                        p.applied,
                        OutputsOpening::RecreatedAfterCorruption { set_aside },
                    )
                }
                Err(e) => return Err(e),
            }
        };

        let runs_marked_output_lost = if outputs == OutputsOpening::Existing {
            0
        } else {
            let n = main_conn
                .execute(
                    "UPDATE run SET output_lost = 1
                     WHERE output_bytes_seen > 0 AND output_purged = 0 AND output_lost = 0",
                    [],
                )
                .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
            let n = as_u64(n);
            if n > 0 {
                tracing::warn!(target: "collabview_store", runs = n, "sorties perdues : runs marqués output_lost (EXF-DAT-026)");
            }
            n
        };
        // Invariant : chaque migration est validée par `commit` ; aucune
        // transaction ne reste ouverte. Vérifié plutôt que supposé.
        if !main_conn.is_autocommit() {
            return Err(StoreError::Sqlite {
                code: -1,
                detail: "transaction restée ouverte après l'ouverture".to_owned(),
            });
        }

        let main_r = Worker::spawn(
            "sqlite-main-r",
            readers(&main_path, MAIN_FILE, MAIN_READERS)?,
        )?;
        let out_r = Worker::spawn("sqlite-out-r", readers(&out_path, OUTPUTS_FILE, 1)?)?;
        let main_w = Worker::spawn("sqlite-main-w", vec![main_conn])?;
        let out_w = Worker::spawn("sqlite-out-w", vec![out_conn])?;
        tracing::info!(target: "collabview_store", main_migrations = ?main_migrations, outputs = ?outputs, "base locale ouverte");
        Ok((
            Self {
                data_dir: data_dir.to_path_buf(),
                clock,
                main_w,
                main_r,
                out_w: Some(out_w),
                out_r: Some(out_r),
                read_only,
                main_corrupt: Arc::new(AtomicBool::new(false)),
            },
            OpenReport {
                main_migrations,
                backup,
                outputs,
                outputs_migrations,
                runs_marked_output_lost,
                read_only,
            },
        ))
    }

    /// Ouverture en **lecture seule** explicite, pour inspecter la base sans
    /// jamais l'écrire (CLI `delete-all`, avant toute suppression) : ni
    /// migration, ni sauvegarde, ni passage en WAL, ni nettoyage des
    /// `.part`, ni marquage `output_lost`, ni `outputs.sqlite3` recréé.
    /// Toute écriture rend [`StoreError::ReadOnly`] (ENF-RES-005).
    /// **Bloquant.**
    ///
    /// Issues ([`ReadOnlyOpening`]) : base ouverte ; base **sans schéma**
    /// (`user_version` 0 et aucune table : fichier de 0 octet laissé par un
    /// processus tué à la création) ; base lisible d'un schéma **plus
    /// ancien** (à migrer : ses tables ne sont jamais lues avec les
    /// requêtes du schéma courant). `outputs.sqlite3` absent ou
    /// inutilisable : la base principale reste lisible (`WARN`), et toute
    /// opération sur les sorties échoue explicitement.
    ///
    /// # Errors
    /// [`StoreError::Io`] (base absente), [`StoreError::TooNew`],
    /// [`StoreError::Corrupt`], autre erreur SQLite.
    pub fn open_read_only(
        data_dir: &Path,
        clock: Arc<dyn Clock>,
    ) -> Result<ReadOnlyOpening, StoreError> {
        let main_path = data_dir.join(MAIN_FILE);
        if !main_path.is_file() {
            return Err(StoreError::Io {
                context: "ouverture en lecture seule",
                detail: format!("{MAIN_FILE} absent"),
            });
        }
        let main_conn = connect(
            &main_path,
            MAIN_FILE,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let version = migrate::user_version(&main_conn, MAIN_FILE)?;
        migrate::ensure_not_too_new(MAIN_FILE, version, MAIN)?;
        let supported = migrate::latest(MAIN);
        if version < supported {
            let objects: i64 = main_conn
                .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
                .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
            if version == 0 && objects == 0 {
                tracing::info!(target: "collabview_store", file = MAIN_FILE, "base sans schéma (vide) : aucune donnée à lire");
                return Ok(ReadOnlyOpening::NoSchema);
            }
            tracing::warn!(target: "collabview_store", file = MAIN_FILE, found = version, supported, "base d'un schéma plus ancien : jamais lue en lecture seule (aucune migration ici)");
            return Ok(ReadOnlyOpening::NeedsMigration {
                found: version,
                supported,
            });
        }
        let out_path = data_dir.join(OUTPUTS_FILE);
        let outputs = open_outputs_read_only(&out_path).and_then(|conn| {
            let out_r = Worker::spawn("sqlite-out-r", readers(&out_path, OUTPUTS_FILE, 1)?)?;
            let out_w = Worker::spawn("sqlite-out-w", vec![conn])?;
            Ok((out_w, out_r))
        });
        let (out_w, out_r) = match outputs {
            Ok((w, r)) => (Some(w), Some(r)),
            Err(e) => {
                tracing::warn!(target: "collabview_store", file = OUTPUTS_FILE, error = %e, "outputs.sqlite3 absent ou inutilisable : lecture seule de la base principale seule, sorties indisponibles");
                (None, None)
            }
        };
        let main_r = Worker::spawn(
            "sqlite-main-r",
            readers(&main_path, MAIN_FILE, MAIN_READERS)?,
        )?;
        let main_w = Worker::spawn("sqlite-main-w", vec![main_conn])?;
        tracing::info!(target: "collabview_store", outputs = out_r.is_some(), "base locale ouverte en lecture seule explicite");
        Ok(ReadOnlyOpening::Opened(Box::new(Self {
            data_dir: data_dir.to_path_buf(),
            clock,
            main_w,
            main_r,
            out_w,
            out_r,
            read_only: true,
            main_corrupt: Arc::new(AtomicBool::new(false)),
        })))
    }

    /// Ferme les connexions et attend la fin des threads. **Bloquant.**
    ///
    /// # Errors
    /// [`StoreError::Closed`] si un thread a paniqué.
    pub fn close(mut self) -> Result<(), StoreError> {
        // Lecteurs d'abord : la dernière connexion fermée fait le point de
        // contrôle WAL et supprime le `-wal` ; une connexion en lecture
        // seule ne le peut pas.
        let results = [
            Some(self.main_r.close()),
            self.out_r.as_mut().map(Worker::close),
            Some(self.main_w.close()),
            self.out_w.as_mut().map(Worker::close),
        ];
        results
            .into_iter()
            .flatten()
            .collect::<Result<Vec<()>, _>>()
            .map(|_| ())
    }

    pub(crate) fn now(&self) -> UtcDateTime {
        self.clock.now()
    }

    pub(crate) async fn write<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let r = self.writer(&self.main_w, MAIN_FILE)?.call(f).await;
        self.note_main(r)
    }

    /// Retient une corruption de `collabview.sqlite3` vue par une opération
    /// (ENF-RES-006 : `SQLITE_CORRUPT` à tout moment) ; le résultat est
    /// rendu tel quel.
    fn note_main<T>(&self, r: Result<T, StoreError>) -> Result<T, StoreError> {
        if let Err(StoreError::Corrupt {
            file: MAIN_FILE, ..
        }) = &r
            && !self.main_corrupt.swap(true, Ordering::SeqCst)
        {
            tracing::error!(target: "collabview_store", file = MAIN_FILE, "base principale corrompue : fonctions de la base à désactiver (ENF-RES-006)");
        }
        r
    }

    /// Vrai si une opération sur `collabview.sqlite3` a rendu `Corrupt`
    /// depuis l'ouverture (`quick_check` compris, ENF-RES-006).
    #[must_use]
    pub fn main_corruption_seen(&self) -> bool {
        self.main_corrupt.load(Ordering::SeqCst)
    }

    /// Fil d'écriture, ou [`StoreError::ReadOnly`] en lecture seule
    /// explicite (ENF-RES-005) : aucune écriture n'est tentée.
    /// Fil d'écriture de `outputs.sqlite3` : [`StoreError::ReadOnly`] en
    /// lecture seule explicite.
    pub(crate) fn out_writer(&self) -> Result<&Worker, StoreError> {
        if self.read_only {
            return Err(StoreError::ReadOnly { file: OUTPUTS_FILE });
        }
        self.out_w.as_ref().ok_or_else(outputs_unavailable)
    }

    /// Lecteur de `outputs.sqlite3`, ou erreur s'il n'a pas été ouvert
    /// (lecture seule explicite sans `outputs.sqlite3` utilisable).
    pub(crate) fn out_reader(&self) -> Result<&Worker, StoreError> {
        self.out_r.as_ref().ok_or_else(outputs_unavailable)
    }

    fn writer<'a>(&self, w: &'a Worker, file: &'static str) -> Result<&'a Worker, StoreError> {
        if self.read_only {
            return Err(StoreError::ReadOnly { file });
        }
        Ok(w)
    }

    pub(crate) async fn read<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let r = self.main_r.call(f).await;
        self.note_main(r)
    }

    /// `PRAGMA quick_check` de `collabview.sqlite3` (ENF-RES-006), à lancer
    /// en tâche de fond après le premier rendu.
    ///
    /// # Errors
    /// [`StoreError::Corrupt`] si la base est abîmée.
    pub async fn quick_check(&self) -> Result<(), StoreError> {
        self.read(|c| quick_check(c, MAIN_FILE)).await
    }

    /// `PRAGMA quick_check` de `outputs.sqlite3` (EXF-DAT-027).
    ///
    /// # Errors
    /// [`StoreError::Corrupt`] si la base est abîmée.
    pub async fn quick_check_outputs(&self) -> Result<(), StoreError> {
        self.out_reader()?
            .call(|c| quick_check(c, OUTPUTS_FILE))
            .await
    }

    /// `outputs.sqlite3` reconnu corrompu par [`Storage::quick_check_outputs`]
    /// pendant que la base est ouverte (EXF-DAT-027) : les deux connexions
    /// du fichier sont fermées sur leurs threads, le fichier est renommé
    /// (jamais supprimé), un fichier vide est recréé et migré, puis les runs
    /// qui avaient une sortie passent `output_lost`. Seules des sorties sont
    /// perdues : aucun écran bloquant, l'appelant affiche un bandeau.
    ///
    /// # Errors
    /// [`StoreError::ReadOnly`] (lecture seule explicite : rien n'est
    /// tenté), [`StoreError::Io`] (renommage), erreur SQLite classée.
    pub async fn recreate_outputs(&self) -> Result<OutputsRecreated, StoreError> {
        let out_w = self.out_writer()?;
        let now = self.now();
        let path = self.data_dir.join(OUTPUTS_FILE);
        // 1. Lecteur fermé d'abord : Windows refuse de renommer un fichier
        //    encore ouvert.
        self.out_reader()?.call(|c| detach(c, "lecteur")).await?;
        // 2. Écrivain fermé, fichier mis de côté, fichier neuf migré.
        let for_writer = path.clone();
        let recreated = out_w
            .call(move |c| {
                detach(c, "écrivain")?;
                let set_aside = set_aside_file(&for_writer, now)?;
                let p = prepare(&for_writer, OUTPUTS_FILE, OUTPUTS, None, now)?;
                *c = p.conn;
                Ok(set_aside)
            })
            .await;
        // 3. Lecteur rouvert sur le fichier présent, même après un échec de
        //    l'étape 2 (l'erreur de 2 reste celle rendue).
        let for_reader = path;
        let reopened = self
            .out_reader()?
            .call(move |c| {
                *c = connect(
                    &for_reader,
                    OUTPUTS_FILE,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                Ok(())
            })
            .await;
        let set_aside = recreated?;
        reopened?;
        let n = self
            .write(|c| {
                c.execute(
                    "UPDATE run SET output_lost = 1
                     WHERE output_bytes_seen > 0 AND output_purged = 0 AND output_lost = 0",
                    [],
                )
                .map_err(|e| map_sqlite(MAIN_FILE, &e))
            })
            .await?;
        let runs_marked_output_lost = as_u64(n);
        tracing::warn!(target: "collabview_store", file = OUTPUTS_FILE, runs = runs_marked_output_lost, "outputs.sqlite3 corrompu : mis de côté et recréé vide, base ouverte (EXF-DAT-027)");
        Ok(OutputsRecreated {
            set_aside,
            runs_marked_output_lost,
        })
    }

    /// Sauvegarde quotidienne `VACUUM INTO` de `collabview.sqlite3`
    /// seulement, si la dernière sauvegarde a 24 h ou plus ; garde les 7
    /// plus récentes (EXF-DAT-023). L'appelant la lance en tâche de fond
    /// après le premier rendu.
    ///
    /// # Errors
    /// [`StoreError::Io`], erreur SQLite classée.
    pub async fn backup_if_due(&self) -> Result<Option<PathBuf>, StoreError> {
        let now = self.now();
        let dir = self.data_dir.join(BACKUP_DIR);
        self.main_r
            .call(move |c| {
                let daily = |dir: &Path| -> Result<Vec<BackupInfo>, StoreError> {
                    Ok(list_backups_in(dir)?
                        .into_iter()
                        .filter(|b| b.kind == BackupKind::Daily)
                        .collect())
                };
                if let Some(newest) = daily(&dir)?.first() {
                    if newest.taken_at > now {
                        tracing::warn!(target: "collabview_store", "sauvegarde la plus récente datée du futur (heure murale reculée) : pas de nouvelle sauvegarde");
                        return Ok(None);
                    }
                    if now - newest.taken_at < DAILY {
                        return Ok(None);
                    }
                }
                let version = migrate::user_version(c, MAIN_FILE)?;
                let path =
                    migrate::vacuum_into(c, MAIN_FILE, &dir, BackupKind::Daily, version, now)?;
                // Rotation des seules sauvegardes quotidiennes ; les
                // sauvegardes `pre-migration` sont toutes conservées (03 §5).
                for old in daily(&dir)?.into_iter().skip(BACKUPS_KEPT) {
                    std::fs::remove_file(&old.path).map_err(|e| StoreError::Io {
                        context: "rotation des sauvegardes",
                        detail: e.to_string(),
                    })?;
                    tracing::info!(target: "collabview_store", version = old.version, "ancienne sauvegarde supprimée (rotation)");
                }
                Ok(Some(path))
            })
            .await
    }

    /// Ajoute un morceau de sortie (`outputs.sqlite3`).
    ///
    /// # Errors
    /// `Constraint` (morceau déjà présent), `DiskFull`, erreur SQLite.
    pub async fn append_output(
        &self,
        run: &RunId,
        seq: u64,
        byte_offset: u64,
        data: Vec<u8>,
    ) -> Result<(), StoreError> {
        let run = run.as_str().to_owned();
        let seq = u64_to_sql("seq", seq)?;
        let offset = u64_to_sql("byte_offset", byte_offset)?;
        self.out_writer()?
            .call(move |c| {
                c.execute(
                    "INSERT INTO run_output_chunk (run_id, seq, byte_offset, data) VALUES (?1, ?2, ?3, ?4)",
                    params![run, seq, offset, data],
                )
                .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
                Ok(())
            })
            .await
    }

    /// Morceaux de sortie d'un run, dans l'ordre.
    ///
    /// # Errors
    /// Erreur SQLite classée.
    pub async fn output_chunks(&self, run: &RunId) -> Result<Vec<OutputChunk>, StoreError> {
        let run = run.as_str().to_owned();
        self.out_reader()?
            .call(move |c| {
                let mut stmt = c
                    .prepare("SELECT seq, byte_offset, data FROM run_output_chunk WHERE run_id = ?1 ORDER BY seq")
                    .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
                let rows = stmt
                    .query_map([run], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get(2)?)))
                    .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
                let mut out = Vec::new();
                for row in rows {
                    let (seq, offset, data) = row.map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
                    out.push(OutputChunk {
                        seq: u64_from_sql("seq", seq)?,
                        byte_offset: u64_from_sql("byte_offset", offset)?,
                        data,
                    });
                }
                Ok(out)
            })
            .await
    }

    /// Maintenance de démarrage (EXF-DAT-028) : reprise de la file de purge
    /// puis balayage des morceaux orphelins.
    ///
    /// # Errors
    /// Erreur SQLite classée.
    pub async fn startup_maintenance(&self) -> Result<MaintenanceReport, StoreError> {
        let purged_from_queue = self.process_purge_queue().await?;
        let orphans_swept = self.sweep_orphan_outputs().await?;
        Ok(MaintenanceReport {
            purged_from_queue,
            orphans_swept,
        })
    }

    /// Traite la file `pending_output_purge` : supprime les morceaux dans
    /// `outputs.sqlite3`, **puis** les lignes de file (EXF-DAT-028). Un
    /// arrêt entre les deux laisse la file, reprise au démarrage suivant.
    ///
    /// # Errors
    /// Erreur SQLite classée.
    pub async fn process_purge_queue(&self) -> Result<u64, StoreError> {
        let ids: Vec<String> = self
            .read(|c| {
                let mut stmt = c
                    .prepare("SELECT run_id FROM pending_output_purge ORDER BY queued_at, run_id")
                    .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
                let rows = stmt
                    .query_map([], |r| r.get(0))
                    .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
                rows.collect::<Result<_, _>>()
                    .map_err(|e| map_sqlite(MAIN_FILE, &e))
            })
            .await?;
        if ids.is_empty() {
            return Ok(0);
        }
        let for_outputs = ids.clone();
        self.out_writer()?
            .call(move |c| delete_chunks(c, &for_outputs))
            .await?;
        let n = ids.len();
        self.write(move |c| {
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
            for id in &ids {
                tx.execute("DELETE FROM pending_output_purge WHERE run_id = ?1", [id])
                    .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
            }
            tx.commit().map_err(|e| map_sqlite(MAIN_FILE, &e))
        })
        .await?;
        tracing::info!(target: "collabview_store", runs = n, "sorties purgées depuis la file");
        Ok(as_u64(n))
    }

    /// Supprime les morceaux dont le `run_id` n'existe plus dans
    /// `collabview.sqlite3` (EXF-DAT-028).
    ///
    /// # Errors
    /// Erreur SQLite classée.
    pub async fn sweep_orphan_outputs(&self) -> Result<u64, StoreError> {
        let in_outputs: Vec<String> = self
            .out_reader()?
            .call(|c| {
                let mut stmt = c
                    .prepare("SELECT DISTINCT run_id FROM run_output_chunk")
                    .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
                let rows = stmt
                    .query_map([], |r| r.get(0))
                    .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
                rows.collect::<Result<_, _>>()
                    .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))
            })
            .await?;
        if in_outputs.is_empty() {
            return Ok(0);
        }
        let orphans: Vec<String> = self
            .read(move |c| {
                let mut stmt = c
                    .prepare("SELECT EXISTS (SELECT 1 FROM run WHERE id = ?1)")
                    .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
                let mut orphans = Vec::new();
                for id in in_outputs {
                    let exists: bool = stmt
                        .query_row([&id], |r| r.get(0))
                        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
                    if !exists {
                        orphans.push(id);
                    }
                }
                Ok(orphans)
            })
            .await?;
        let n = orphans.len();
        if n > 0 {
            self.out_writer()?
                .call(move |c| delete_chunks(c, &orphans))
                .await?;
            tracing::warn!(target: "collabview_store", runs = n, "morceaux de sortie orphelins supprimés");
        }
        Ok(as_u64(n))
    }

    /// Purge les sorties des runs créés il y a plus de `retention_days`
    /// jours (EXF-DAT-021) ; les lignes `run` et les artefacts restent, le
    /// run garde `output_purged`. Rend le nombre de runs purgés.
    ///
    /// # Errors
    /// Erreur SQLite classée.
    pub async fn purge_expired_outputs(&self, retention_days: u32) -> Result<u64, StoreError> {
        let now = self.now();
        let cutoff = now
            .checked_sub(time::Duration::days(i64::from(retention_days)))
            .ok_or_else(|| StoreError::InvalidInput {
                field: "retention_days",
                reason: format!("hors limites : {retention_days}"),
            })?;
        let cutoff = ts_to_sql(cutoff)?;
        let queued_at = ts_to_sql(now)?;
        let n = self
            .write(move |c| {
                let ids: Vec<String> = {
                    let mut stmt = c
                        .prepare("SELECT id FROM run WHERE created_at < ?1 AND output_purged = 0")
                        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
                    let rows = stmt
                        .query_map([&cutoff], |r| r.get(0))
                        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
                    rows.collect::<Result<_, _>>()
                        .map_err(|e| map_sqlite(MAIN_FILE, &e))?
                };
                queue_purge(c, &ids, &queued_at)?;
                Ok(ids.len())
            })
            .await?;
        if n > 0 {
            tracing::info!(target: "collabview_store", runs = n, retention_days, "sorties expirées mises en purge (rétention)");
        }
        self.process_purge_queue().await?;
        Ok(as_u64(n))
    }

    /// Plafond global de sortie conservée (EXF-DAT-025) : purge les sorties
    /// des runs les plus anciens jusqu'à repasser sous `cap_bytes`. Seules
    /// les sorties de runs existants comptent (EXF-DAT-028). Rend le nombre
    /// de runs purgés.
    ///
    /// # Errors
    /// Erreur SQLite classée.
    pub async fn enforce_output_cap(&self, cap_bytes: u64) -> Result<u64, StoreError> {
        let sizes: Vec<(String, i64)> = self
            .out_reader()?
            .call(|c| {
                let mut stmt = c
                    .prepare(
                        "SELECT run_id, sum(length(data)) FROM run_output_chunk GROUP BY run_id",
                    )
                    .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
                rows.collect::<Result<_, _>>()
                    .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))
            })
            .await?;
        let mut runs: Vec<(String, String, u64)> = self
            .read(move |c| {
                let mut stmt = c
                    .prepare("SELECT created_at FROM run WHERE id = ?1 AND output_purged = 0")
                    .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
                let mut runs = Vec::new();
                for (id, size) in sizes {
                    let created: Option<String> = match stmt.query_row([&id], |r| r.get(0)) {
                        Ok(v) => Some(v),
                        Err(rusqlite::Error::QueryReturnedNoRows) => None,
                        Err(e) => return Err(map_sqlite(MAIN_FILE, &e)),
                    };
                    if let Some(created) = created {
                        runs.push((created, id, u64_from_sql("output_size", size)?));
                    }
                }
                Ok(runs)
            })
            .await?;
        runs.sort();
        let mut total: u64 = runs.iter().map(|r| r.2).sum();
        let mut victims = Vec::new();
        for (_, id, size) in runs {
            if total <= cap_bytes {
                break;
            }
            victims.push(id);
            total = total.saturating_sub(size);
        }
        if victims.is_empty() {
            return Ok(0);
        }
        let n = victims.len();
        let queued_at = ts_to_sql(self.now())?;
        self.write(move |c| queue_purge(c, &victims, &queued_at))
            .await?;
        tracing::info!(target: "collabview_store", runs = n, cap_bytes, "plafond global de sortie atteint : sorties les plus anciennes purgées");
        self.process_purge_queue().await?;
        Ok(as_u64(n))
    }

    /// Export complet dans un nouveau dossier de `parent` (EXF-DAT-024,
    /// format de 03 §7), lu dans une transaction sur un thread de lecture.
    /// `parent` vient d'un sélecteur natif (application) ou de la ligne de
    /// commande (CLI), jamais de l'IPC.
    ///
    /// # Errors
    /// [`StoreError::Io`] (destination absente, dossier déjà présent,
    /// écriture), table sans règle d'export, erreur SQLite classée.
    pub async fn export_to(
        &self,
        parent: &Path,
        app_version: &str,
    ) -> Result<crate::export::ExportReport, StoreError> {
        let parent = parent.to_path_buf();
        let app_version = app_version.to_owned();
        let now = self.now();
        self.read(move |c| crate::export::export(c, &parent, &app_version, now))
            .await
    }

    /// Tailles des fichiers (EXF-DAT-025), lues sur un thread dédié.
    ///
    /// # Errors
    /// [`StoreError::Io`].
    pub async fn file_sizes(&self) -> Result<FileSizes, StoreError> {
        let dir = self.data_dir.clone();
        self.main_r.call(move |_| file_sizes_in(&dir)).await
    }
}

/// Tailles des fichiers de la base dans `data_dir`, sans l'ouvrir
/// (EXF-DAT-025 : `doctor` de la CLI). **Bloquant.**
///
/// # Errors
/// [`StoreError::Io`].
pub fn file_sizes_in(dir: &Path) -> Result<FileSizes, StoreError> {
    let main = dir.join(MAIN_FILE);
    let outputs = dir.join(OUTPUTS_FILE);
    let mut backups_bytes = 0;
    for b in list_backups_in(&dir.join(BACKUP_DIR))? {
        backups_bytes += file_len(&b.path)?;
    }
    Ok(FileSizes {
        main_bytes: file_len(&main)? + file_len(&with_suffix(&main, "-wal"))?,
        outputs_bytes: file_len(&outputs)? + file_len(&with_suffix(&outputs, "-wal"))?,
        backups_bytes,
    })
}

/// Nombre de lignes en `u64` : `usize` tient sur 64 bits sur la cible
/// (Windows x86_64 seul, 00-index §9).
pub(crate) fn as_u64(n: usize) -> u64 {
    n as u64
}

fn delete_chunks(c: &mut Connection, ids: &[String]) -> Result<(), StoreError> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
    for id in ids {
        tx.execute("DELETE FROM run_output_chunk WHERE run_id = ?1", [id])
            .map_err(|e| map_sqlite(OUTPUTS_FILE, &e))?;
    }
    tx.commit().map_err(|e| map_sqlite(OUTPUTS_FILE, &e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::MAIN_V1;
    use collabview_testkit::clock::SimClock;

    fn clock() -> SimClock {
        // 2026-12-11T10:00:00Z.
        SimClock::new(UtcDateTime::from_unix_timestamp(1_796_983_200).unwrap())
    }

    /// Base en version 1 (migration 0001 réelle), remplie de données de test
    /// dans toutes les tables reliées.
    fn base_v1_with_data(dir: &Path, clock: &SimClock) {
        let c: Arc<dyn Clock> = Arc::new(clock.clone());
        let (store, report) = Storage::open_with(dir, c, MAIN_V1).unwrap();
        assert_eq!(report.main_migrations, vec![1]);
        store.close().unwrap();
        let c = Connection::open(dir.join(MAIN_FILE)).unwrap();
        c.execute_batch(
            "INSERT INTO project (id, name, created_at, updated_at)
               VALUES ('01kc0000000000000000000000', 'Figurine', '2026-12-10T08:00:00.000Z', '2026-12-10T08:00:00.000Z');
             INSERT INTO prompt (id, project_id, title, kind, current_version, created_at)
               VALUES ('01kc0000000000000000000001', '01kc0000000000000000000000', 'Maillage', 'code', 1, '2026-12-10T08:00:00.000Z');
             INSERT INTO prompt_version (prompt_id, version, body, params_schema, created_at)
               VALUES ('01kc0000000000000000000001', 1, 'print(1)', '{}', '2026-12-10T08:00:00.000Z');
             INSERT INTO runtime_session (id, origin, variant, accelerator, shape, state, requested_at, first_seen_at, last_activity_at, stopped_at)
               VALUES ('cv-abcdefgh-01kc0000000000000000000000', 'app', 'VARIANT_GPU', 'T4', 'SHAPE_STANDARD', 'stopped', '2026-12-10T08:00:00.000Z', '2026-12-10T08:00:00.000Z', '2026-12-10T09:00:00.000Z', '2026-12-10T09:00:00.000Z');
             INSERT INTO run (id, project_id, prompt_id, prompt_version, runtime_id, params_json, state, created_at)
               VALUES ('01kc0000000000000000000002', '01kc0000000000000000000000', '01kc0000000000000000000001', 1, 'cv-abcdefgh-01kc0000000000000000000000', '{}', 'succeeded', '2026-12-10T08:30:00.000Z');",
        )
        .unwrap();
    }

    /// Ouverture par l'application : migration 0002 réelle.
    fn open_v2(dir: &Path, clock: &SimClock) -> (Storage, OpenReport) {
        let c: Arc<dyn Clock> = Arc::new(clock.clone());
        Storage::open(dir, c).unwrap()
    }

    fn count(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// EXF-DAT-011, critère complet (03 §5) : migration → sauvegarde
    /// `pre-migration` présente et lisible ; base neuve (y compris un fichier
    /// de 0 octet) → aucune sauvegarde ; 8 sauvegardes quotidiennes → la
    /// sauvegarde `pre-migration` est toujours là.
    #[tokio::test(flavor = "multi_thread")]
    async fn exf_dat_011_pre_migration_backup_full_criterion() {
        let clock = clock();

        // Base neuve : fichier absent, puis fichier de 0 octet.
        for zero_byte in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            if zero_byte {
                std::fs::write(dir.path().join(MAIN_FILE), b"").unwrap();
            }
            let c: Arc<dyn Clock> = Arc::new(clock.clone());
            let (store, report) = Storage::open(dir.path(), c).unwrap();
            assert_eq!(report.main_migrations, vec![1, 2]);
            assert!(report.backup.is_none(), "base neuve : aucune sauvegarde");
            store.close().unwrap();
            assert!(!dir.path().join(BACKUP_DIR).exists());
            let c = Connection::open(dir.path().join(MAIN_FILE)).unwrap();
            let auto_vacuum: i64 = c
                .pragma_query_value(None, "auto_vacuum", |r| r.get(0))
                .unwrap();
            assert_eq!(auto_vacuum, 2, "base neuve : auto_vacuum=INCREMENTAL");
        }

        // Migration 1 → 2 d'une base remplie.
        let dir = tempfile::tempdir().unwrap();
        base_v1_with_data(dir.path(), &clock);
        let (store, report) = open_v2(dir.path(), &clock);
        assert_eq!(report.main_migrations, vec![2]);
        let pre = report.backup.expect("sauvegarde avant migration");
        assert_eq!(pre.parent().unwrap(), dir.path().join(BACKUP_DIR));
        assert_eq!(
            pre.file_name().unwrap().to_str().unwrap(),
            "collabview-pre-migration-1-20261211T100000000Z.sqlite3"
        );
        {
            let c = Connection::open(&pre).unwrap();
            assert_eq!(migrate::user_version(&c, MAIN_FILE).unwrap(), 1);
            assert_eq!(count(&c, "SELECT count(*) FROM run"), 1);
            let check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
            assert_eq!(check, "ok");
        }

        // 8 sauvegardes quotidiennes : rotation à 7, `pre-migration` gardée.
        for _ in 0..=BACKUPS_KEPT {
            clock.advance(Duration::from_secs(86_400));
            store
                .backup_if_due()
                .await
                .unwrap()
                .expect("sauvegarde due");
        }
        store.close().unwrap();
        let all = crate::list_backups(dir.path()).unwrap();
        let daily = all.iter().filter(|b| b.kind == BackupKind::Daily).count();
        assert_eq!(daily, BACKUPS_KEPT, "rotation des quotidiennes à 7");
        assert!(pre.exists(), "la sauvegarde pre-migration est conservée");
        assert_eq!(all.len(), BACKUPS_KEPT + 1);
    }

    #[test]
    fn vacuum_into_failure_leaves_no_final_file_and_refuses_migration() {
        let dir = tempfile::tempdir().unwrap();
        let clock = clock();
        base_v1_with_data(dir.path(), &clock);
        let backups = dir.path().join(BACKUP_DIR);
        std::fs::create_dir_all(&backups).unwrap();
        let name = "collabview-pre-migration-1-20261211T100000000Z.sqlite3";
        // `VACUUM INTO` refuse une cible non vide : échec simulé.
        std::fs::write(backups.join(format!("{name}.part")), b"pas vide").unwrap();

        let err = prepare(
            &dir.path().join(MAIN_FILE),
            MAIN_FILE,
            MAIN,
            Some(&backups),
            clock.now(),
        )
        .err()
        .expect("migration refusée");
        tracing::debug!(error = %err, "échec attendu");
        assert!(!backups.join(name).exists(), "aucun fichier final");
        assert!(
            !backups.join(format!("{name}.part")).exists(),
            ".part supprimé"
        );
        let c = Connection::open(dir.path().join(MAIN_FILE)).unwrap();
        assert_eq!(migrate::user_version(&c, MAIN_FILE).unwrap(), 1);
    }

    #[test]
    fn uncreatable_backups_dir_refuses_migration() {
        let dir = tempfile::tempdir().unwrap();
        let clock = clock();
        base_v1_with_data(dir.path(), &clock);
        // Un fichier occupe le nom du dossier : création impossible.
        std::fs::write(dir.path().join(BACKUP_DIR), b"fichier").unwrap();
        let c: Arc<dyn Clock> = Arc::new(clock.clone());
        let err = Storage::open(dir.path(), c)
            .err()
            .expect("migration refusée");
        assert!(matches!(err, StoreError::Io { .. }), "{err:?}");
        let c = Connection::open(dir.path().join(MAIN_FILE)).unwrap();
        assert_eq!(migrate::user_version(&c, MAIN_FILE).unwrap(), 1);
    }

    /// Rôle enfant de [`migration_killed_in_subprocess_keeps_previous_version`] :
    /// argument `<préfixe><dossier>` passé par le parent. Pour le harnais de
    /// test, c'est un filtre de plus qui ne désigne aucun test (`--exact`) ;
    /// le dossier est ainsi injecté par paramètre (ENF-TST-004), sans lire
    /// l'environnement.
    const CHILD_ARG: &str = "collabview-store-kill-child=";

    /// Processus réellement tué (TerminateProcess) pendant une migration
    /// lente : la version précédente reste intacte.
    #[test]
    fn migration_killed_in_subprocess_keeps_previous_version() {
        if let Some(dir) =
            std::env::args().find_map(|a| a.strip_prefix(CHILD_ARG).map(str::to_owned))
        {
            // Enfant : migration lente, jamais terminée (tué par le parent).
            use std::io::Write as _;
            println!("CHILD_MIGRATING");
            std::io::stdout().flush().unwrap();
            let c: Arc<dyn Clock> = Arc::new(clock());
            let r = Storage::open_with(Path::new(&dir), c, crate::migrate::MAIN_WITH_TEST_SLOW_V2);
            println!("CHILD_FINISHED {}", r.is_ok());
            return;
        }
        use std::io::BufRead as _;
        let dir = tempfile::tempdir().unwrap();
        base_v1_with_data(dir.path(), &clock());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "db::tests::migration_killed_in_subprocess_keeps_previous_version",
                "--nocapture",
                "--test-threads=1",
            ])
            .arg(format!("{CHILD_ARG}{}", dir.path().to_str().unwrap()))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        loop {
            let line = lines.next().expect("sortie de l'enfant").unwrap();
            if line.contains("CHILD_MIGRATING") {
                break;
            }
        }
        // Migration en cours : le journal WAL grossit.
        let wal = dir.path().join(format!("{MAIN_FILE}-wal"));
        let started = std::time::Instant::now();
        loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "l'enfant a fini avant d'être tué"
            );
            if std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0) > 8 * 1024 * 1024 {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "migration jamais vue"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        child.kill().unwrap();
        child.wait().unwrap();

        let c = Connection::open(dir.path().join(MAIN_FILE)).unwrap();
        assert_eq!(migrate::user_version(&c, MAIN_FILE).unwrap(), 1);
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM sqlite_master WHERE name = 'test_only_slow_v2'"
            ),
            0
        );
        assert_eq!(count(&c, "SELECT count(*) FROM run"), 1);
        let check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
        assert_eq!(check, "ok");
        drop(c);
        // L'application rouvre normalement la base restée en version 1 et
        // applique la migration 0002 réelle. Relance une seconde plus tard :
        // la sauvegarde `pre-migration` laissée par l'enfant tué porte
        // l'horodatage de l'enfant, et une sauvegarde existante n'est
        // jamais écrasée (EXF-DAT-011).
        let later = clock();
        later.advance(Duration::from_secs(1));
        let c: Arc<dyn Clock> = Arc::new(later);
        let (store, report) = Storage::open(dir.path(), c).unwrap();
        assert_eq!(report.main_migrations, vec![2]);
        store.close().unwrap();
    }

    #[test]
    fn orphan_part_backup_is_ignored_then_cleaned_at_open() {
        let dir = tempfile::tempdir().unwrap();
        let clock = clock();
        base_v1_with_data(dir.path(), &clock);
        let backups = dir.path().join(BACKUP_DIR);
        std::fs::create_dir_all(&backups).unwrap();
        let orphan = backups.join("collabview-daily-1-20261210T100000000Z.sqlite3.part");
        std::fs::write(&orphan, b"interrompu").unwrap();
        assert!(
            crate::list_backups(dir.path()).unwrap().is_empty(),
            "ignoré"
        );
        let c: Arc<dyn Clock> = Arc::new(clock.clone());
        let (store, _) = Storage::open(dir.path(), c).unwrap();
        store.close().unwrap();
        assert!(!orphan.exists(), "nettoyé à l'ouverture");
    }

    /// Lignes de la base v1 remplie, au-delà de [`base_v1_with_data`] :
    /// une ligne dans chaque table de 0001, et trois `GuardEvent` dont
    /// l'ordre d'écriture (rowid) diffère de l'ordre des identifiants.
    fn fill_rest_of_v1(dir: &Path) {
        let c = Connection::open(dir.join(MAIN_FILE)).unwrap();
        c.execute_batch(
            "INSERT INTO project_file (id, project_id, local_path, size_bytes, sha256, added_at)
               VALUES ('01kc0000000000000000000003', '01kc0000000000000000000000', 'entree.jpg', 3,
                       'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad', '2026-12-10T08:00:00.000Z');
             INSERT INTO setup_status (runtime_id, prompt_id, prompt_version, params_sha256, run_id, state)
               VALUES ('cv-abcdefgh-01kc0000000000000000000000', '01kc0000000000000000000001', 1, 'e3b0', '01kc0000000000000000000002', 'succeeded');
             INSERT INTO artifact (id, run_id, remote_path, local_path, size_bytes, sha256, remote_sha256, state)
               VALUES ('01kc0000000000000000000004', '01kc0000000000000000000002', 'out/a.stl', 'a.stl', 3, NULL, NULL, 'listed');
             INSERT INTO usage_sample (id, taken_at, balance_cu, source)
               VALUES ('01kc0000000000000000000005', '2026-12-10T08:00:00.000Z', 100.0, 'manual');
             INSERT INTO pending_output_purge (run_id, queued_at)
               VALUES ('01kc0000000000000000000009', '2026-12-10T08:00:00.000Z');
             INSERT INTO guard_event (id, at, runtime_id, kind, detail_json)
               VALUES ('01kc000000000000000000000z', '2026-12-10T08:00:00.000Z', NULL, 'stop_failed', '{\"error\":\"e\"}');
             INSERT INTO guard_event (id, at, runtime_id, kind, detail_json)
               VALUES ('01kc0000000000000000000001', '2026-12-10T08:00:01.000Z', NULL, 'emergency', '{}');
             INSERT INTO guard_event (id, at, runtime_id, kind, detail_json)
               VALUES ('01kc000000000000000000000m', '2026-12-10T08:00:02.000Z', NULL, 'reclassified', '{\"origin\":\"app\"}');
             UPDATE app_state SET closed_at = '2026-12-10T09:00:00.000Z' WHERE id = 1;",
        )
        .unwrap();
    }

    /// Contenu de toutes les tables de 0001, ligne à ligne, en texte.
    fn dump_v1_tables(c: &Connection) -> Vec<String> {
        let mut out = Vec::new();
        for (table, cols) in [
            (
                "project",
                "id, name, description, sensitive, executor_prompt_id, output_dir, max_run_minutes, setup_params_json, created_at, updated_at, archived_at",
            ),
            (
                "prompt",
                "id, project_id, title, kind, current_version, created_at, archived_at",
            ),
            (
                "prompt_version",
                "prompt_id, version, body, params_schema, created_at",
            ),
            (
                "project_file",
                "id, project_id, local_path, size_bytes, sha256, added_at",
            ),
            (
                "runtime_session",
                "id, origin, state, stop_reason, requested_at, stopped_at",
            ),
            (
                "setup_status",
                "runtime_id, prompt_id, prompt_version, params_sha256, run_id, state",
            ),
            ("pending_output_purge", "run_id, queued_at"),
            (
                "run",
                "id, project_id, prompt_id, prompt_version, runtime_id, params_json, state, failure_reason, exit_code, created_at, output_bytes_seen",
            ),
            (
                "artifact",
                "id, run_id, remote_path, local_path, size_bytes, sha256, remote_sha256, state",
            ),
            ("usage_sample", "id, taken_at, balance_cu, source"),
            (
                "guard_event",
                "rowid, id, at, runtime_id, kind, detail_json",
            ),
            ("app_state", "id, closed_at"),
        ] {
            let mut stmt = c
                .prepare(&format!("SELECT {cols} FROM {table} ORDER BY rowid"))
                .unwrap();
            let n = stmt.column_count();
            let rows = stmt
                .query_map([], |r| {
                    let mut line = format!("{table}:");
                    for i in 0..n {
                        let v: rusqlite::types::Value = r.get(i)?;
                        line.push_str(&format!(" {v:?}"));
                    }
                    Ok(line)
                })
                .unwrap();
            out.extend(rows.map(Result::unwrap));
        }
        out
    }

    /// EXF-DAT-013 : migration 0002 sur une base remplie par 0001 → aucune
    /// perte (chaque ligne de chaque table identique, ordre des
    /// `GuardEvent` conservé), sauvegarde `pre-migration`, colonnes et
    /// tables de 0002 présentes, nouvelle nature admise, ancienne liste
    /// toujours fermée, déclencheurs actifs.
    #[test]
    fn exf_dat_013_migration_0002_on_base_filled_by_0001_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let clock = clock();
        base_v1_with_data(dir.path(), &clock);
        fill_rest_of_v1(dir.path());
        let before = dump_v1_tables(&Connection::open(dir.path().join(MAIN_FILE)).unwrap());
        assert_eq!(before.len(), 14, "{before:#?}");

        let (store, report) = open_v2(dir.path(), &clock);
        assert_eq!(report.main_migrations, vec![2]);
        assert!(report.backup.is_some(), "sauvegarde pre-migration");
        store.close().unwrap();

        let c = Connection::open(dir.path().join(MAIN_FILE)).unwrap();
        c.pragma_update(None, "foreign_keys", "ON").unwrap();
        assert_eq!(migrate::user_version(&c, MAIN_FILE).unwrap(), 2);
        assert_eq!(dump_v1_tables(&c), before, "aucune perte, ordre conservé");
        // Valeurs par défaut des colonnes ajoutées.
        let kind: String = c
            .query_row("SELECT kind FROM run", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kind, "main");
        let consent: Option<String> = c
            .query_row("SELECT upload_consent_at FROM project", [], |r| r.get(0))
            .unwrap();
        assert_eq!(consent, None);
        assert_eq!(count(&c, "SELECT count(*) FROM run_input"), 0);
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM sqlite_master WHERE name = 'guard_event_0002'"
            ),
            0
        );
        let check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
        assert_eq!(check, "ok");
        let fk: i64 = c
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fk, 0, "aucune clé étrangère orpheline");
        // Nouvelle nature admise, liste toujours fermée.
        c.execute(
            "INSERT INTO guard_event (id, at, kind, detail_json)
             VALUES ('01kc0000000000000000000010', '2026-12-12T08:00:00.000Z', 'remote_cleanup_failed', '{}')",
            [],
        )
        .unwrap();
        let err = c
            .execute(
                "INSERT INTO guard_event (id, at, kind, detail_json)
                 VALUES ('01kc0000000000000000000011', '2026-12-12T08:00:00.000Z', 'inconnue', '{}')",
                [],
            )
            .unwrap_err();
        assert!(err.to_string().contains("CHECK"), "{err}");
        let last: i64 = c
            .query_row("SELECT max(rowid) FROM guard_event", [], |r| r.get(0))
            .unwrap();
        assert_eq!(last, 4, "le rowid continue après les événements recopiés");
        // Déclencheurs : 0001 toujours actif, 0002 actifs.
        let err = c
            .execute("UPDATE prompt_version SET body = 'x'", [])
            .unwrap_err();
        assert!(err.to_string().contains("immuable"), "{err}");
        let err = c.execute("UPDATE run SET kind = 'setup'", []).unwrap_err();
        assert!(err.to_string().contains("figés"), "{err}");
        let err = c
            .execute(
                "INSERT INTO run (id, project_id, prompt_id, prompt_version, runtime_id, params_json, state, created_at, executor_prompt_id, executor_version)
                 VALUES ('01kc0000000000000000000012', '01kc0000000000000000000000', '01kc0000000000000000000001', 1,
                         'cv-abcdefgh-01kc0000000000000000000000', '{}', 'pending', '2026-12-12T08:00:00.000Z',
                         '01kc0000000000000000000001', 7)",
                [],
            )
            .unwrap_err();
        assert!(err.to_string().contains("exécuteur inexistante"), "{err}");
        let err = c
            .execute(
                "INSERT INTO run (id, project_id, prompt_id, prompt_version, runtime_id, params_json, state, created_at, executor_prompt_id)
                 VALUES ('01kc0000000000000000000013', '01kc0000000000000000000000', '01kc0000000000000000000001', 1,
                         'cv-abcdefgh-01kc0000000000000000000000', '{}', 'pending', '2026-12-12T08:00:00.000Z',
                         '01kc0000000000000000000001')",
                [],
            )
            .unwrap_err();
        assert!(err.to_string().contains("CHECK"), "{err}");
    }

    /// EXF-DAT-010, EXF-DAT-013 : une migration 0002 qui échoue au milieu
    /// (table `run_input` déjà présente) est annulée en entier : version 1,
    /// aucune colonne ni table de 0002, `guard_event` intacte, base
    /// rouvrable en version 1 ; l'erreur est rendue, jamais avalée.
    #[test]
    fn exf_dat_013_failed_migration_0002_rolls_back_entirely() {
        let dir = tempfile::tempdir().unwrap();
        let clock = clock();
        base_v1_with_data(dir.path(), &clock);
        fill_rest_of_v1(dir.path());
        {
            let c = Connection::open(dir.path().join(MAIN_FILE)).unwrap();
            c.execute_batch("CREATE TABLE run_input (x INTEGER);")
                .unwrap();
        }
        let before = dump_v1_tables(&Connection::open(dir.path().join(MAIN_FILE)).unwrap());

        let c: Arc<dyn Clock> = Arc::new(clock.clone());
        let err = Storage::open(dir.path(), c)
            .err()
            .expect("migration refusée");
        assert!(matches!(err, StoreError::Sqlite { .. }), "{err:?}");

        let c = Connection::open(dir.path().join(MAIN_FILE)).unwrap();
        assert_eq!(migrate::user_version(&c, MAIN_FILE).unwrap(), 1);
        assert_eq!(dump_v1_tables(&c), before, "rien n'a changé");
        let cols: i64 = c
            .query_row(
                "SELECT count(*) FROM pragma_table_info('project') WHERE name = 'upload_consent_at'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cols, 0, "colonne de 0002 annulée");
        let cols: i64 = c
            .query_row(
                "SELECT count(*) FROM pragma_table_info('run') WHERE name = 'kind'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cols, 0, "colonne de 0002 annulée");
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM sqlite_master WHERE name IN ('guard_event_0002', 'run_unfinished', 'run_executor_version_exists')"
            ),
            0
        );
        drop(c);
        // La base reste lisible par la version précédente du schéma.
        let c: Arc<dyn Clock> = Arc::new(clock);
        let (store, report) = Storage::open_with(dir.path(), c, MAIN_V1).unwrap();
        assert!(report.main_migrations.is_empty());
        store.close().unwrap();
    }
}
