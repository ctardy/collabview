//! Conversions aux frontières de SQLite : erreurs, horodatages, ULID.

use collabview_core::clock::UtcDateTime;
use collabview_core::repo::StoreError;
use rusqlite::ErrorCode;
use time::format_description::FormatItem;
use time::macros::format_description;

/// Horodatage stocké : UTC, RFC 3339 à la milliseconde, suffixe `Z`
/// (EXF-DAT-006). Exemple : `2026-12-11T21:15:00.123Z`.
const STORED: &[FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");

/// Horodatage des noms de fichiers (sauvegardes, fichier mis de côté) :
/// sans `:`, interdit dans un nom de fichier Windows.
const FILE_STAMP: &[FormatItem<'static>] =
    format_description!("[year][month][day]T[hour][minute][second][subsecond digits:3]Z");

/// Texte stocké d'un horodatage (EXF-DAT-006).
///
/// # Errors
/// [`StoreError::InvalidInput`] si l'année n'est pas représentable sur 4 chiffres.
pub fn ts_to_sql(t: UtcDateTime) -> Result<String, StoreError> {
    t.format(STORED).map_err(|e| StoreError::InvalidInput {
        field: "timestamp",
        reason: e.to_string(),
    })
}

/// Horodatage lu en base.
///
/// # Errors
/// [`StoreError::InvalidStoredValue`] si le texte n'a pas le format stocké.
pub fn ts_from_sql(field: &'static str, s: &str) -> Result<UtcDateTime, StoreError> {
    UtcDateTime::parse(s, STORED).map_err(|_| StoreError::InvalidStoredValue {
        field,
        value: s.to_owned(),
    })
}

/// Horodatage optionnel lu en base.
///
/// # Errors
/// Voir [`ts_from_sql`].
pub fn opt_ts_from_sql(
    field: &'static str,
    s: Option<String>,
) -> Result<Option<UtcDateTime>, StoreError> {
    s.map(|v| ts_from_sql(field, &v)).transpose()
}

/// Horodatage d'un nom de fichier.
///
/// # Errors
/// [`StoreError::InvalidInput`] si l'année n'est pas représentable.
pub fn ts_to_file_stamp(t: UtcDateTime) -> Result<String, StoreError> {
    t.format(FILE_STAMP).map_err(|e| StoreError::InvalidInput {
        field: "timestamp",
        reason: e.to_string(),
    })
}

/// Horodatage lu dans un nom de fichier (`None` si le texte n'en est pas un).
pub fn ts_from_file_stamp(s: &str) -> Option<UtcDateTime> {
    UtcDateTime::parse(s, FILE_STAMP).ok()
}

/// Nouvel ULID : 48 bits de millisecondes de `now`, 80 bits du générateur
/// du système.
///
/// # Errors
/// [`StoreError::Io`] si le générateur du système échoue.
pub fn new_ulid(now: UtcDateTime) -> Result<String, StoreError> {
    let mut random = [0_u8; 10];
    getrandom::fill(&mut random).map_err(|e| StoreError::Io {
        context: "aléa de l'identifiant",
        detail: e.to_string(),
    })?;
    let millis = u128::try_from(now.unix_timestamp_nanos() / 1_000_000).map_err(|_| {
        StoreError::InvalidInput {
            field: "timestamp",
            reason: "date antérieure à 1970".to_owned(),
        }
    })?;
    let mut value = (millis & ((1 << 48) - 1)) << 80;
    for (i, b) in random.iter().enumerate() {
        value |= u128::from(*b) << (8 * (9 - i));
    }
    Ok(collabview_core::Ulid::from_u128(value).to_lowercase_string())
}

/// Classement d'une erreur SQLite (02 §4). `file` nomme la base touchée.
pub fn map_sqlite(file: &'static str, e: &rusqlite::Error) -> StoreError {
    match e {
        rusqlite::Error::SqliteFailure(err, msg) => {
            let detail = msg.clone().unwrap_or_else(|| err.to_string());
            match err.code {
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
                    StoreError::Corrupt { file, detail }
                }
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => StoreError::Locked,
                ErrorCode::DiskFull => StoreError::DiskFull,
                ErrorCode::ReadOnly => StoreError::ReadOnly { file },
                ErrorCode::ConstraintViolation => StoreError::Constraint { detail },
                _ => StoreError::Sqlite {
                    code: err.extended_code.into(),
                    detail,
                },
            }
        }
        rusqlite::Error::QueryReturnedNoRows => StoreError::NotFound {
            entity: "row",
            id: String::new(),
        },
        other => StoreError::Sqlite {
            code: -1,
            detail: other.to_string(),
        },
    }
}

/// `u64` lu en base depuis un `INTEGER` signé.
///
/// # Errors
/// [`StoreError::InvalidStoredValue`] si la valeur est négative.
pub fn u64_from_sql(field: &'static str, v: i64) -> Result<u64, StoreError> {
    u64::try_from(v).map_err(|_| StoreError::InvalidStoredValue {
        field,
        value: v.to_string(),
    })
}

/// `u32` lu en base.
///
/// # Errors
/// [`StoreError::InvalidStoredValue`] si la valeur est hors de `u32`.
pub fn u32_from_sql(field: &'static str, v: i64) -> Result<u32, StoreError> {
    u32::try_from(v).map_err(|_| StoreError::InvalidStoredValue {
        field,
        value: v.to_string(),
    })
}

/// `INTEGER` signé à écrire depuis un `u64`.
///
/// # Errors
/// [`StoreError::InvalidInput`] au-delà de `i64::MAX`.
pub fn u64_to_sql(field: &'static str, v: u64) -> Result<i64, StoreError> {
    i64::try_from(v).map_err(|_| StoreError::InvalidInput {
        field,
        reason: format!("valeur trop grande : {v}"),
    })
}
