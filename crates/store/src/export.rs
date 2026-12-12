//! Export complet des données locales (EXF-DAT-024), format documenté en
//! 03 §7 : un dossier `collabview-export-<horodatage>` qui contient
//! `collabview-export.json` (toutes les lignes des tables exportées) et un
//! fichier texte par version de prompt (`prompts/<prompt_id>/v<n>.txt`).
//!
//! - Lecture dans **une** transaction de lecture : instantané cohérent.
//! - **En flux** (décision du 2026-12-12) : chaque table est lue ligne à
//!   ligne et chaque ligne sérialisée par serde dans un `BufWriter` sur le
//!   fichier du dossier `.part` ; une seule ligne est en mémoire à la fois
//!   (plus la liste des fichiers de prompts : identifiant et version).
//! - Ordre des clés fixe, celui de 03 §7 ; tables dans l'ordre de
//!   [`EXPORTED_TABLES`] ; colonnes d'une ligne par ordre alphabétique.
//! - Aucun secret : la base n'en contient pas (jetons au coffre, jeton
//!   court en mémoire seulement, EXF-COL-003) ; les tables internes
//!   (`pending_output_purge`, `app_state`) ne sont pas exportées, et toute
//!   table inconnue fait échouer l'export plutôt que d'être oubliée ou
//!   copiée sans examen (test `exf_dat_024_*`).
//! - Les sorties des runs (`outputs.sqlite3`) ne sont pas exportées
//!   (décision du 2026-12-12, 03 §7).
//! - Écrit sous `<nom>.part`, créé de façon **exclusive** (jamais un
//!   dossier existant réutilisé), renommé une fois complet ; un dossier
//!   déjà présent n'est jamais écrasé (ENF-RES-005). En cas d'échec, seuls
//!   les fichiers et dossiers créés par cet export sont retirés.
//!
//! Bloquant : exécuté sur un thread de lecture de la base.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use collabview_core::clock::UtcDateTime;
use collabview_core::repo::StoreError;
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value};

use crate::MAIN_FILE;
use crate::convert::{map_sqlite, ts_to_file_stamp, ts_to_sql};
use crate::migrate;

/// Nom du format (champ `format`).
pub const EXPORT_FORMAT: &str = "collabview-export";
/// Version du format (champ `format_version`).
pub const EXPORT_FORMAT_VERSION: u32 = 1;
/// Fichier JSON de l'export.
pub const EXPORT_JSON: &str = "collabview-export.json";
/// Dossier des fichiers de prompts.
pub const EXPORT_PROMPTS_DIR: &str = "prompts";

/// Tables exportées, dans l'ordre du fichier.
pub const EXPORTED_TABLES: &[&str] = &[
    "project",
    "prompt",
    "prompt_version",
    "project_file",
    "runtime_session",
    "setup_status",
    "run",
    "run_input",
    "artifact",
    "usage_sample",
    "guard_event",
];

/// Tables internes, jamais exportées : file de purge (EXF-DAT-028) et
/// état de fermeture (EXF-RTM-031).
pub const INTERNAL_TABLES: &[&str] = &["pending_output_purge", "app_state"];

/// Compte rendu d'un export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    /// Dossier écrit.
    pub dir: PathBuf,
    /// Lignes par table exportée.
    pub rows: BTreeMap<String, u64>,
    /// Fichiers de prompts écrits.
    pub prompt_files: u64,
    /// Octets écrits (JSON et prompts).
    pub bytes: u64,
}

fn io(context: &'static str, e: &std::io::Error) -> StoreError {
    StoreError::Io {
        context,
        detail: e.to_string(),
    }
}

/// Valeur d'une colonne en JSON. BLOB : refusé (aucune table exportée n'en a,
/// EXF-DAT-022).
fn json_value(table: &str, column: &str, v: ValueRef<'_>) -> Result<Value, StoreError> {
    Ok(match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f)
            .map(Value::Number)
            .ok_or_else(|| StoreError::InvalidStoredValue {
                field: "export.real",
                value: format!("{table}.{column} : nombre non fini"),
            })?,
        ValueRef::Text(t) => Value::String(String::from_utf8(t.to_vec()).map_err(|_| {
            StoreError::InvalidStoredValue {
                field: "export.text",
                value: format!("{table}.{column} : texte non UTF-8"),
            }
        })?),
        ValueRef::Blob(_) => {
            return Err(StoreError::InvalidStoredValue {
                field: "export.blob",
                value: format!("{table}.{column} : BLOB inattendu"),
            });
        }
    })
}

/// Tables présentes dans la base (hors tables de SQLite).
fn tables(c: &Connection) -> Result<Vec<String>, StoreError> {
    let mut stmt = c
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    let rows = stmt
        .query_map([], |r| r.get(0))
        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    rows.collect::<Result<_, _>>()
        .map_err(|e| map_sqlite(MAIN_FILE, &e))
}

/// Fichiers et dossiers créés par un export, dans l'ordre de création :
/// les seuls retirés si l'export échoue.
struct Created {
    /// `true` : dossier.
    items: Vec<(PathBuf, bool)>,
}

impl Created {
    /// Crée un dossier, **exclusivement** (échec s'il existe déjà).
    fn dir(&mut self, path: &Path, context: &'static str) -> Result<(), StoreError> {
        std::fs::create_dir(path).map_err(|e| io(context, &e))?;
        self.items.push((path.to_path_buf(), true));
        Ok(())
    }

    /// Crée un fichier, **exclusivement** (`create_new`).
    fn file(&mut self, path: &Path, context: &'static str) -> Result<File, StoreError> {
        let f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| io(context, &e))?;
        self.items.push((path.to_path_buf(), false));
        Ok(f)
    }

    /// Retire ce qui a été créé, du plus récent au plus ancien ; un dossier
    /// qui contient autre chose (ajouté par un tiers) reste, signalé en
    /// `WARN`.
    fn remove_all(self) {
        for (path, is_dir) in self.items.into_iter().rev() {
            let r = if is_dir {
                std::fs::remove_dir(&path)
            } else {
                std::fs::remove_file(&path)
            };
            if let Err(e) = r {
                tracing::warn!(target: "collabview_store", error = %e, "export interrompu : élément créé par l'export non supprimé");
            }
        }
    }
}

/// Compte les octets écrits.
struct Counting<W> {
    inner: W,
    bytes: u64,
}

impl<W: Write> Write for Counting<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.bytes += crate::db::as_u64(n);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn json_error(e: &serde_json::Error) -> StoreError {
    StoreError::Io {
        context: "export (JSON)",
        detail: e.to_string(),
    }
}

/// Lit la base dans une transaction et écrit l'export dans `parent`.
pub(crate) fn export(
    c: &mut Connection,
    parent: &Path,
    app_version: &str,
    now: UtcDateTime,
) -> Result<ExportReport, StoreError> {
    if !parent.is_dir() {
        return Err(StoreError::Io {
            context: "export",
            detail: "dossier de destination absent".to_owned(),
        });
    }
    let name = format!("{EXPORT_FORMAT}-{}", ts_to_file_stamp(now)?);
    let dir = parent.join(&name);
    let part = parent.join(format!("{name}.part"));
    if dir.exists() {
        return Err(StoreError::Io {
            context: "export",
            detail: format!("{name} existe déjà : jamais écrasé"),
        });
    }
    let mut created = Created { items: Vec::new() };
    // Création exclusive : un `.part` déjà présent (autre export, tiers)
    // n'est ni réutilisé ni supprimé.
    if let Err(e) = created.dir(&part, "export (dossier)") {
        tracing::warn!(target: "collabview_store", error = %e, "export refusé : dossier .part déjà présent ou impossible à créer");
        return Err(StoreError::Io {
            context: "export",
            detail: format!("{name}.part : {e}"),
        });
    }
    let written = write_export(c, &part, &mut created, app_version, now).and_then(|w| {
        std::fs::rename(&part, &dir).map_err(|e| io("export (renommage)", &e))?;
        Ok(w)
    });
    match written {
        Ok((rows, prompt_files, bytes)) => {
            tracing::info!(target: "collabview_store", prompt_files, bytes, tables = rows.len(), "export écrit");
            Ok(ExportReport {
                dir,
                rows,
                prompt_files,
                bytes,
            })
        }
        Err(e) => {
            // Rien de partiel sous un nom final : ce que l'export a créé
            // est retiré, rien d'autre.
            created.remove_all();
            Err(e)
        }
    }
}

/// Identifiant ULID (26 caractères [0-9a-z]) : sûr comme nom de dossier,
/// vérifié plutôt que supposé (jamais de séparateur ni de `..`).
fn checked_prompt_id(prompt: &str) -> Result<(), StoreError> {
    if prompt.is_empty() || !prompt.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(StoreError::InvalidStoredValue {
            field: "prompt_version.prompt_id",
            value: "identifiant non alphanumérique".to_owned(),
        });
    }
    Ok(())
}

/// Contenu du dossier `.part` : fichiers de prompts, puis JSON en flux.
/// Rend les lignes par table, le nombre de fichiers de prompts et les
/// octets écrits.
fn write_export(
    c: &mut Connection,
    part: &Path,
    created: &mut Created,
    app_version: &str,
    now: UtcDateTime,
) -> Result<(BTreeMap<String, u64>, u64, u64), StoreError> {
    let tx = c.transaction().map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    let present = tables(&tx)?;
    let unknown: Vec<&String> = present
        .iter()
        .filter(|t| {
            !EXPORTED_TABLES.contains(&t.as_str()) && !INTERNAL_TABLES.contains(&t.as_str())
        })
        .collect();
    if !unknown.is_empty() {
        tracing::error!(target: "collabview_store", unknown = ?unknown, "export refusé : table sans règle d'export");
        return Err(StoreError::InvalidStoredValue {
            field: "export.table",
            value: format!("tables sans règle d'export : {unknown:?}"),
        });
    }
    let version = migrate::user_version(&tx, MAIN_FILE)?;
    let mut rows = BTreeMap::new();
    for table in EXPORTED_TABLES {
        // `table` vient de la liste fermée `EXPORTED_TABLES` : jamais
        // d'entrée extérieure dans la requête.
        let n: i64 = tx
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
        let n = u64::try_from(n).map_err(|_| StoreError::InvalidStoredValue {
            field: "export.row_counts",
            value: format!("{table} : compte négatif {n}"),
        })?;
        rows.insert((*table).to_owned(), n);
    }
    let (prompt_files, prompt_bytes) = write_prompts(&tx, part, created)?;
    let n_files = crate::db::as_u64(prompt_files.len());

    let file = created.file(&part.join(EXPORT_JSON), "export (JSON)")?;
    let mut w = Counting {
        inner: BufWriter::new(file),
        bytes: 0,
    };
    let w_io = |e: std::io::Error| io("export (JSON)", &e);
    w.write_all(b"{\n").map_err(w_io)?;
    let head: [(&str, Value); 5] = [
        ("format", Value::from(EXPORT_FORMAT)),
        ("format_version", Value::from(EXPORT_FORMAT_VERSION)),
        ("app_version", Value::from(app_version)),
        ("exported_at", Value::from(ts_to_sql(now)?)),
        ("schema_version", Value::from(version)),
    ];
    for (k, v) in &head {
        write!(w, "  {}: ", Value::from(*k)).map_err(w_io)?;
        serde_json::to_writer(&mut w, v).map_err(|e| json_error(&e))?;
        w.write_all(b",\n").map_err(w_io)?;
    }
    w.write_all(b"  \"row_counts\": ").map_err(w_io)?;
    serde_json::to_writer(&mut w, &rows).map_err(|e| json_error(&e))?;
    w.write_all(b",\n  \"prompt_files\": ").map_err(w_io)?;
    serde_json::to_writer(&mut w, &prompt_files).map_err(|e| json_error(&e))?;
    w.write_all(b",\n  \"tables\": {").map_err(w_io)?;
    for (i, table) in EXPORTED_TABLES.iter().enumerate() {
        if i > 0 {
            w.write_all(b",").map_err(w_io)?;
        }
        write!(w, "\n    {}: [", Value::from(*table)).map_err(w_io)?;
        let streamed = stream_table(&tx, table, &mut w)?;
        let counted = rows.get(*table).copied().unwrap_or(0);
        if streamed != counted {
            // Même transaction : impossible sauf défaut ; jamais un export
            // incohérent rendu comme réussi.
            return Err(StoreError::InvalidStoredValue {
                field: "export.row_counts",
                value: format!("{table} : {counted} comptées, {streamed} écrites"),
            });
        }
        w.write_all(if streamed == 0 { b"]" } else { b"\n    ]" })
            .map_err(w_io)?;
    }
    w.write_all(b"\n  }\n}\n").map_err(w_io)?;
    w.flush().map_err(w_io)?;
    let json_bytes = w.bytes;
    let file = w.inner.into_inner().map_err(|e| w_io(e.into_error()))?;
    file.sync_all().map_err(w_io)?;
    drop(tx);
    Ok((rows, n_files, prompt_bytes + json_bytes))
}

/// Une table, ligne à ligne : chaque ligne est un objet sérialisé dès sa
/// lecture (une seule ligne en mémoire). Rend le nombre de lignes.
fn stream_table<W: Write>(
    c: &Connection,
    table: &'static str,
    w: &mut W,
) -> Result<u64, StoreError> {
    let mut stmt = c
        .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let mut rows = stmt.query([]).map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    let mut n = 0_u64;
    while let Some(row) = rows.next().map_err(|e| map_sqlite(MAIN_FILE, &e))? {
        let mut obj = Map::new();
        for (i, name) in names.iter().enumerate() {
            let v = row.get_ref(i).map_err(|e| map_sqlite(MAIN_FILE, &e))?;
            obj.insert(name.clone(), json_value(table, name, v)?);
        }
        w.write_all(if n == 0 { b"\n      " } else { b",\n      " })
            .map_err(|e| io("export (JSON)", &e))?;
        serde_json::to_writer(&mut *w, &obj).map_err(|e| json_error(&e))?;
        n += 1;
    }
    Ok(n)
}

/// Fichiers `prompts/<prompt_id>/v<n>.txt`, une version à la fois. Rend
/// la liste `prompt_files` du JSON et les octets écrits.
fn write_prompts(
    c: &Connection,
    part: &Path,
    created: &mut Created,
) -> Result<(Vec<Value>, u64), StoreError> {
    let mut stmt = c
        .prepare("SELECT prompt_id, version, body FROM prompt_version ORDER BY rowid")
        .map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    let mut rows = stmt.query([]).map_err(|e| map_sqlite(MAIN_FILE, &e))?;
    let prompts_dir = part.join(EXPORT_PROMPTS_DIR);
    let mut dirs = std::collections::BTreeSet::new();
    let mut files = Vec::new();
    let mut bytes = 0_u64;
    while let Some(row) = rows.next().map_err(|e| map_sqlite(MAIN_FILE, &e))? {
        let incomplete = |_| StoreError::InvalidStoredValue {
            field: "prompt_version.prompt_id/version/body",
            value: "ligne incomplète".to_owned(),
        };
        let prompt: String = row.get(0).map_err(incomplete)?;
        let version: i64 = row.get(1).map_err(incomplete)?;
        checked_prompt_id(&prompt)?;
        let body: String = row.get(2).map_err(incomplete)?;
        if dirs.is_empty() {
            created.dir(&prompts_dir, "export (prompts)")?;
        }
        let dir = prompts_dir.join(&prompt);
        if dirs.insert(prompt.clone()) {
            created.dir(&dir, "export (prompts)")?;
        }
        let mut f = created.file(&dir.join(format!("v{version}.txt")), "export (prompts)")?;
        f.write_all(body.as_bytes())
            .and_then(|()| f.sync_all())
            .map_err(|e| io("export (prompts)", &e))?;
        bytes += crate::db::as_u64(body.len());
        files.push(serde_json::json!({
            "prompt_id": prompt,
            "version": version,
            "path": format!("{EXPORT_PROMPTS_DIR}/{prompt}/v{version}.txt"),
        }));
    }
    Ok((files, bytes))
}
