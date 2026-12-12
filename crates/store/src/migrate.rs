//! Migrations en avant, numérotées, embarquées dans le binaire, suivies par
//! `PRAGMA user_version` (EXF-DAT-010, EXF-DAT-027), et sauvegarde
//! `VACUUM INTO` avant migration (EXF-DAT-011).

use std::path::{Path, PathBuf};

use collabview_core::clock::UtcDateTime;
use collabview_core::repo::StoreError;
use rusqlite::{Connection, TransactionBehavior};

use crate::convert::{map_sqlite, ts_to_file_stamp};
use crate::recovery::{BackupKind, PART_SUFFIX};

/// Une migration : version atteinte et script SQL.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    /// Version atteinte (`user_version` après application), à partir de 1.
    pub version: i64,
    /// Nom du fichier source.
    pub name: &'static str,
    /// Script.
    pub sql: &'static str,
}

/// Migrations de `collabview.sqlite3`.
pub const MAIN: &[Migration] = &[
    Migration {
        version: 1,
        name: "0001_schema",
        sql: include_str!("../migrations/main/0001_schema.sql"),
    },
    // Jalon 5, lot A0 (décisions du 2026-12-12, 03 §4) : nature et
    // exécuteur du run, `run_input`, accord d'envoi, `remote_cleanup_failed`.
    Migration {
        version: 2,
        name: "0002_runs",
        sql: include_str!("../migrations/main/0002_runs.sql"),
    },
];

/// Migration 0001 seule, réservée aux tests (`cfg(test)`) : base en
/// version 1, point de départ des tests de la migration 0002 (EXF-DAT-011,
/// EXF-DAT-013).
#[cfg(test)]
pub const MAIN_V1: &[Migration] = &[MAIN[0]];

/// Migration 0001 suivie d'une migration 2 **lente et fictive** (réservée
/// aux tests, jamais dans le binaire livré) : elle écrit des millions de
/// lignes, le temps de tuer le processus au milieu.
#[cfg(test)]
pub const MAIN_WITH_TEST_SLOW_V2: &[Migration] = &[
    MAIN[0],
    Migration {
        version: 2,
        name: "test_only_slow_v2",
        sql: "CREATE TABLE test_only_slow_v2 (x INTEGER NOT NULL);
              WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 200000000)
              INSERT INTO test_only_slow_v2 SELECT x FROM c;",
    },
];

/// Migrations de `outputs.sqlite3`.
pub const OUTPUTS: &[Migration] = &[Migration {
    version: 1,
    name: "0001_run_output_chunk",
    sql: include_str!("../migrations/outputs/0001_run_output_chunk.sql"),
}];

/// Version de schéma de `collabview.sqlite3` connue de cette application.
pub const MAIN_SCHEMA_VERSION: i64 = 2;
/// Version de schéma de `outputs.sqlite3` connue de cette application.
pub const OUTPUTS_SCHEMA_VERSION: i64 = 1;

/// Dernière version d'une liste de migrations.
pub fn latest(migrations: &[Migration]) -> i64 {
    migrations.last().map_or(0, |m| m.version)
}

/// `PRAGMA user_version`.
///
/// # Errors
/// Erreur SQLite classée (`Corrupt` si le fichier n'est pas une base).
pub fn user_version(conn: &Connection, file: &'static str) -> Result<i64, StoreError> {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|e| map_sqlite(file, &e))
}

/// Refus d'une base plus récente que l'application (EXF-DAT-012).
///
/// # Errors
/// [`StoreError::TooNew`].
pub fn ensure_not_too_new(
    file: &'static str,
    found: i64,
    migrations: &[Migration],
) -> Result<(), StoreError> {
    let supported = latest(migrations);
    if found > supported {
        tracing::error!(target: "collabview_store", file, found, supported, "base plus récente que l'application : refusée sans écriture");
        return Err(StoreError::TooNew {
            file,
            found,
            supported,
        });
    }
    if found < 0 {
        return Err(StoreError::InvalidStoredValue {
            field: "user_version",
            value: found.to_string(),
        });
    }
    Ok(())
}

/// Applique les migrations manquantes, chacune dans sa propre transaction
/// `IMMEDIATE` avec la mise à jour de `user_version` : une migration
/// interrompue ne laisse rien (EXF-DAT-010). La version est relue sous le
/// verrou d'écriture : un second processus qui ouvre la base en même temps
/// n'applique pas deux fois la même migration.
///
/// Rend la liste des versions appliquées.
///
/// # Errors
/// Erreur SQLite classée ; [`StoreError::TooNew`] si la base a été montée
/// entre-temps ; [`StoreError::InvalidStoredValue`] si la liste n'est pas
/// contiguë.
pub fn apply(
    conn: &mut Connection,
    file: &'static str,
    migrations: &[Migration],
) -> Result<Vec<i64>, StoreError> {
    let mut applied = Vec::new();
    for (i, m) in migrations.iter().enumerate() {
        let expected = i64::try_from(i).map_err(|_| StoreError::InvalidStoredValue {
            field: "migration",
            value: m.name.to_owned(),
        })? + 1;
        if m.version != expected {
            return Err(StoreError::InvalidStoredValue {
                field: "migration",
                value: format!("{} : version {} au lieu de {expected}", m.name, m.version),
            });
        }
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sqlite(file, &e))?;
        let current = user_version(&tx, file)?;
        ensure_not_too_new(file, current, migrations)?;
        if current >= m.version {
            tx.commit().map_err(|e| map_sqlite(file, &e))?;
            continue;
        }
        tx.execute_batch(m.sql).map_err(|e| {
            let err = map_sqlite(file, &e);
            tracing::error!(target: "collabview_store", file, version = m.version, migration = m.name, error = %err, "migration en échec : annulée");
            err
        })?;
        tx.pragma_update(None, "user_version", m.version)
            .map_err(|e| map_sqlite(file, &e))?;
        tx.commit().map_err(|e| map_sqlite(file, &e))?;
        tracing::info!(target: "collabview_store", file, version = m.version, migration = m.name, "migration appliquée");
        applied.push(m.version);
    }
    Ok(applied)
}

/// Copie cohérente de la base par `VACUUM INTO` vers
/// `<backups>/collabview-<sorte>-<version>-<horodatage>.sqlite3`
/// (EXF-DAT-011, EXF-DAT-023). Le fichier cible ne doit pas exister.
///
/// # Errors
/// [`StoreError::Io`] (dossier, chemin non UTF-8, fichier déjà présent),
/// erreur SQLite classée.
pub fn vacuum_into(
    conn: &Connection,
    file: &'static str,
    backups: &Path,
    kind: BackupKind,
    version: i64,
    now: UtcDateTime,
) -> Result<PathBuf, StoreError> {
    std::fs::create_dir_all(backups).map_err(|e| StoreError::Io {
        context: "création du dossier des sauvegardes",
        detail: e.to_string(),
    })?;
    let target = backups.join(format!(
        "collabview-{}-{version}-{}.sqlite3",
        kind.as_str(),
        ts_to_file_stamp(now)?
    ));
    if target.exists() {
        return Err(StoreError::Io {
            context: "sauvegarde",
            detail: format!(
                "{} existe déjà",
                target
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            ),
        });
    }
    let Some(target_str) = target.to_str() else {
        return Err(StoreError::Io {
            context: "sauvegarde",
            detail: "chemin non UTF-8".to_owned(),
        });
    };
    // Écrite sous `<nom>.part`, renommée une fois complète : une sauvegarde
    // listée est toujours entière (03 §5). Échec → `.part` supprimé.
    let part_str = format!("{target_str}{PART_SUFFIX}");
    let part = PathBuf::from(&part_str);
    let written = conn
        .execute("VACUUM INTO ?1", [&part_str])
        .map_err(|e| map_sqlite(file, &e))
        .and_then(|_| {
            std::fs::rename(&part, &target).map_err(|e| StoreError::Io {
                context: "renommage de la sauvegarde",
                detail: e.to_string(),
            })
        });
    if let Err(e) = written {
        tracing::error!(target: "collabview_store", file, version, kind = kind.as_str(), error = %e, "sauvegarde VACUUM INTO en échec");
        if let Err(rm) = std::fs::remove_file(&part)
            && rm.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(target: "collabview_store", error = %rm, "sauvegarde partielle (.part) non supprimée : nettoyée à la prochaine ouverture");
        }
        return Err(e);
    }
    tracing::info!(target: "collabview_store", file, version, kind = kind.as_str(), "sauvegarde VACUUM INTO écrite");
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    #[test]
    fn partial_dat_010_constants_match_embedded_lists() {
        assert_eq!(latest(MAIN), MAIN_SCHEMA_VERSION);
        assert_eq!(latest(OUTPUTS), OUTPUTS_SCHEMA_VERSION);
    }

    #[test]
    fn partial_dat_010_interrupted_migration_leaves_previous_version_intact() {
        let mut conn = mem();
        let broken: &[Migration] = &[
            Migration {
                version: 1,
                name: "m1",
                sql: "CREATE TABLE a (x INTEGER);",
            },
            Migration {
                version: 2,
                name: "m2",
                sql: "CREATE TABLE b (x INTEGER); INSERT INTO absente VALUES (1);",
            },
        ];
        let err = apply(&mut conn, "test", broken).unwrap_err();
        assert!(matches!(err, StoreError::Sqlite { .. }), "{err:?}");
        assert_eq!(user_version(&conn, "test").unwrap(), 1);
        let b_exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(b_exists, 0, "la migration interrompue ne laisse rien");

        // Reprise avec la migration corrigée : appliquée une seule fois.
        let fixed: &[Migration] = &[
            broken[0],
            Migration {
                version: 2,
                name: "m2",
                sql: "CREATE TABLE b (x INTEGER);",
            },
        ];
        assert_eq!(apply(&mut conn, "test", fixed).unwrap(), vec![2]);
        assert!(apply(&mut conn, "test", fixed).unwrap().is_empty());
    }

    #[test]
    fn partial_dat_010_non_contiguous_list_is_refused() {
        let mut conn = mem();
        let gap: &[Migration] = &[Migration {
            version: 2,
            name: "m2",
            sql: "SELECT 1;",
        }];
        assert!(matches!(
            apply(&mut conn, "test", gap),
            Err(StoreError::InvalidStoredValue { .. })
        ));
        assert_eq!(user_version(&conn, "test").unwrap(), 0);
    }

    #[test]
    fn partial_dat_012_unknown_version_is_too_new() {
        let mut conn = mem();
        conn.pragma_update(None, "user_version", 999).unwrap();
        let err = apply(&mut conn, "test", MAIN).unwrap_err();
        assert_eq!(
            err,
            StoreError::TooNew {
                file: "test",
                found: 999,
                supported: MAIN_SCHEMA_VERSION
            }
        );
    }
}
