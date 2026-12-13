//! Dépôts SQLite (ports de `collabview_core::repo`). Chaque opération est
//! une fonction synchrone sur une connexion, exécutée sur le thread dédié
//! d'écriture ou de lecture ([`Storage::write`], [`Storage::read`]).

use async_trait::async_trait;
use collabview_core::RuntimeId;
use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{RuntimeSpecKey, Shape, Variant};
use collabview_core::cost::CuRate;
use collabview_core::guard::{GuardEvent, GuardEventKind, detail_key};
use collabview_core::repo::{
    AppStateRepo, Artifact, ArtifactId, ArtifactRepo, ArtifactState, ArtifactUpdate, FailureReason,
    GuardEventRepo, NewArtifact, NewProject, NewProjectFile, NewPrompt, NewRun, Page, PageRequest,
    PilotWrite, PilotWriteRepo, Project, ProjectFile, ProjectFileId, ProjectId, ProjectPatch,
    ProjectRepo, ProjectVolumes, Prompt, PromptId, PromptKind, PromptRepo, PromptVersion, Run,
    RunExecutor, RunId, RunInput, RunKind, RunRepo, RunTransition, RuntimeRecord, RuntimeRepo,
    StoreError, UsageRepo, UsageSample, UsageSampleId, UsageSource,
};
use collabview_core::runtime::{Origin, StopReason};
use collabview_core::state::{RunState, RuntimeState, StateMachine};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::MAIN_FILE;
use crate::convert::{
    map_sqlite, new_ulid, opt_ts_from_sql, ts_from_sql, ts_to_sql, u32_from_sql, u64_from_sql,
    u64_to_sql,
};
use crate::db::Storage;

/// Longueur maximale d'un nom de projet, en caractères (EXF-PRJ-001).
const PROJECT_NAME_MAX: usize = 120;
/// Longueur maximale d'un corps de prompt, en caractères (03 §4,
/// `length(body) <= 1048576` : SQLite compte des caractères).
const PROMPT_BODY_MAX: usize = 1_048_576;

type R<T> = Result<T, StoreError>;

pub(crate) fn sql(e: &rusqlite::Error) -> StoreError {
    map_sqlite(MAIN_FILE, e)
}

fn not_found(entity: &'static str, id: &str) -> StoreError {
    StoreError::NotFound {
        entity,
        id: id.to_owned(),
    }
}

pub(crate) fn invalid(field: &'static str, reason: impl Into<String>) -> StoreError {
    StoreError::InvalidInput {
        field,
        reason: reason.into(),
    }
}

fn immediate(c: &mut Connection) -> R<rusqlite::Transaction<'_>> {
    c.transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| sql(&e))
}

// ---------------------------------------------------------------- validation

fn validate_project_name(name: &str) -> R<()> {
    let n = name.chars().count();
    if (1..=PROJECT_NAME_MAX).contains(&n) {
        Ok(())
    } else {
        Err(invalid(
            "name",
            format!("1 à {PROJECT_NAME_MAX} caractères, reçu {n}"),
        ))
    }
}

/// Longueur maximale d'un titre de prompt, en caractères (décision du
/// 2026-12-12 : même borne que le nom de projet, 07 §2 n'en fixe pas).
const PROMPT_TITLE_MAX: usize = 120;

/// Titre de prompt : 1 à 120 caractères (port `PromptRepo` : « titre vide
/// → `InvalidInput` »).
fn validate_prompt_title(title: &str) -> R<()> {
    let n = title.chars().count();
    if (1..=PROMPT_TITLE_MAX).contains(&n) {
        Ok(())
    } else {
        Err(invalid(
            "title",
            format!("1 à {PROMPT_TITLE_MAX} caractères, reçu {n}"),
        ))
    }
}

fn validate_body(body: &str) -> R<()> {
    let n = body.chars().count();
    if n <= PROMPT_BODY_MAX {
        Ok(())
    } else {
        Err(invalid(
            "body",
            format!("au plus {PROMPT_BODY_MAX} caractères, reçu {n}"),
        ))
    }
}

fn validate_sha256(v: &str) -> R<()> {
    if v.len() == 64
        && v.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(invalid(
            "sha256",
            "64 caractères hexadécimaux minuscules attendus",
        ))
    }
}

/// Unicité du nom de projet → `PROJECT_NAME_TAKEN` ; autre erreur inchangée.
fn name_taken(e: StoreError, name: &str) -> StoreError {
    match e {
        StoreError::Constraint { detail } if detail.contains("project.name") => {
            StoreError::ProjectNameTaken {
                name: name.to_owned(),
            }
        }
        other => other,
    }
}

/// Unicité du titre d'un prompt dans son projet → `PROMPT_TITLE_TAKEN`
/// (décision du 2026-12-12) ; autre erreur inchangée.
fn title_taken(e: StoreError, title: &str) -> StoreError {
    match e {
        StoreError::Constraint { detail } if detail.contains("prompt.title") => {
            StoreError::PromptTitleTaken {
                title: title.to_owned(),
            }
        }
        other => other,
    }
}

// ---------------------------------------------------------------- curseurs

/// Curseur `<horodatage>|<ulid>` des listes triées par date décroissante.
pub(crate) fn time_cursor(after: Option<&str>) -> R<Option<(String, String)>> {
    let Some(raw) = after else { return Ok(None) };
    let bad = || invalid("cursor", "curseur illisible");
    let (ts, id) = raw.split_once('|').ok_or_else(bad)?;
    ts_from_sql("cursor", ts).map_err(|_| bad())?;
    RunId::parse(id).map_err(|_| bad())?;
    Ok(Some((ts.to_owned(), id.to_owned())))
}

/// Curseur `<ulid>` des listes triées par identifiant.
fn id_cursor(after: Option<&str>) -> R<Option<String>> {
    after
        .map(|raw| {
            ProjectId::parse(raw)
                .map(|_| raw.to_owned())
                .map_err(|_| invalid("cursor", "curseur illisible"))
        })
        .transpose()
}

/// Coupe la page à `limit` (la requête en a lu `limit + 1`).
pub(crate) fn paginate<T>(
    mut items: Vec<T>,
    limit: u32,
    cursor: impl Fn(&T) -> R<String>,
) -> R<Page<T>> {
    let limit = limit as usize;
    let next = if items.len() > limit {
        items.truncate(limit);
        items.last().map(&cursor).transpose()?
    } else {
        None
    };
    Ok(Page { items, next })
}

// ---------------------------------------------------------------- projets

const PROJECT_COLS: &str = "id, name, description, sensitive, executor_prompt_id, output_dir, \
     max_run_minutes, setup_params_json, created_at, updated_at, archived_at, upload_consent_at";

fn project_row(r: &Row<'_>) -> rusqlite::Result<R<Project>> {
    let id: String = r.get(0)?;
    let executor: Option<String> = r.get(4)?;
    let max: i64 = r.get(6)?;
    let created: String = r.get(8)?;
    let updated: String = r.get(9)?;
    let archived: Option<String> = r.get(10)?;
    let consent: Option<String> = r.get(11)?;
    let name: String = r.get(1)?;
    let description: String = r.get(2)?;
    let sensitive: bool = r.get(3)?;
    let output_dir: Option<String> = r.get(5)?;
    let setup_params_json: String = r.get(7)?;
    Ok((|| {
        Ok(Project {
            id: ProjectId::parse(&id).map_err(|_| stored("project.id", &id))?,
            name,
            description,
            sensitive,
            executor_prompt_id: executor
                .map(|e| PromptId::parse(&e).map_err(|_| stored("project.executor_prompt_id", &e)))
                .transpose()?,
            output_dir,
            max_run_minutes: u32_from_sql("project.max_run_minutes", max)?,
            setup_params_json,
            created_at: ts_from_sql("project.created_at", &created)?,
            updated_at: ts_from_sql("project.updated_at", &updated)?,
            archived_at: opt_ts_from_sql("project.archived_at", archived)?,
            upload_consent_at: opt_ts_from_sql("project.upload_consent_at", consent)?,
        })
    })())
}

pub(crate) fn stored(field: &'static str, value: &str) -> StoreError {
    StoreError::InvalidStoredValue {
        field,
        value: value.to_owned(),
    }
}

fn get_project(c: &Connection, id: &str) -> R<Project> {
    c.query_row(
        &format!("SELECT {PROJECT_COLS} FROM project WHERE id = ?1"),
        [id],
        project_row,
    )
    .optional()
    .map_err(|e| sql(&e))?
    .ok_or_else(|| not_found("project", id))?
}

fn ensure_project(c: &Connection, id: &str) -> R<()> {
    let exists: bool = c
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM project WHERE id = ?1)",
            [id],
            |r| r.get(0),
        )
        .map_err(|e| sql(&e))?;
    if exists {
        Ok(())
    } else {
        Err(not_found("project", id))
    }
}

fn create_project(c: &mut Connection, now: UtcDateTime, new: &NewProject) -> R<Project> {
    validate_project_name(&new.name)?;
    let id = new_ulid(now)?;
    let ts = ts_to_sql(now)?;
    c.execute(
        "INSERT INTO project (id, name, description, sensitive, output_dir, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![
            id,
            new.name,
            new.description,
            new.sensitive,
            new.output_dir,
            ts
        ],
    )
    .map_err(|e| name_taken(sql(&e), &new.name))?;
    tracing::info!(target: "collabview_store", project_id = %id, "projet créé");
    get_project(c, &id)
}

fn update_project(
    c: &mut Connection,
    now: UtcDateTime,
    id: &str,
    patch: ProjectPatch,
) -> R<Project> {
    if let Some(name) = &patch.name {
        validate_project_name(name)?;
    }
    if patch.max_run_minutes == Some(0) {
        return Err(invalid("max_run_minutes", "au moins 1 minute"));
    }
    let tx = immediate(c)?;
    ensure_project(&tx, id)?;
    // L'exécuteur n'est contrôlé que s'il change : un exécuteur archivé
    // après sa désignation reste désigné (07 §1, décision du 2026-12-12).
    let current: Option<String> = tx
        .query_row(
            "SELECT executor_prompt_id FROM project WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .map_err(|e| sql(&e))?;
    if let Some(Some(executor)) = &patch.executor_prompt_id
        && current.as_deref() != Some(executor.as_str())
    {
        let kind: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT project_id, kind, archived_at FROM prompt WHERE id = ?1",
                [executor.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| sql(&e))?;
        match kind {
            // Exécuteur archivé : refusé à l'enregistrement (décision du
            // 2026-12-12).
            Some((_, _, Some(_))) => {
                return Err(invalid(
                    "executor_prompt_id",
                    "l'exécuteur ne peut pas être un prompt archivé",
                ));
            }
            Some((project, kind, None)) if project == id && kind == PromptKind::Code.as_str() => {}
            Some(_) => {
                return Err(invalid(
                    "executor_prompt_id",
                    "l'exécuteur est un prompt `code` du même projet (07 §2)",
                ));
            }
            None => return Err(not_found("prompt", executor.as_str())),
        }
    }
    let ts = ts_to_sql(now)?;
    let set = |column: &str, value: &dyn rusqlite::ToSql| -> R<()> {
        tx.execute(
            &format!("UPDATE project SET {column} = ?1, updated_at = ?2 WHERE id = ?3"),
            params![value, ts, id],
        )
        .map(|_| ())
        .map_err(|e| sql(&e))
    };
    if let Some(name) = &patch.name {
        set("name", name).map_err(|e| name_taken(e, name))?;
    }
    if let Some(v) = &patch.description {
        set("description", v)?;
    }
    if let Some(v) = &patch.sensitive {
        // ENF-PRIV-004 (décision du 2026-12-12) : passage de faux à vrai →
        // accord d'envoi effacé, il sera redemandé. Même transaction.
        let n = tx
            .execute(
                "UPDATE project SET upload_consent_at = NULL WHERE id = ?1 AND sensitive = 0 AND ?2",
                params![id, v],
            )
            .map_err(|e| sql(&e))?;
        if n > 0 {
            tracing::info!(target: "collabview_store", project_id = %id, "projet de nouveau sensitive : accord d'envoi effacé (ENF-PRIV-004)");
        }
        set("sensitive", v)?;
    }
    if let Some(v) = &patch.output_dir {
        set("output_dir", v)?;
    }
    if let Some(v) = &patch.executor_prompt_id {
        set("executor_prompt_id", &v.as_ref().map(PromptId::as_str))?;
    }
    if let Some(v) = &patch.max_run_minutes {
        set("max_run_minutes", v)?;
    }
    if let Some(v) = &patch.setup_params_json {
        set("setup_params_json", v)?;
    }
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(target: "collabview_store", project_id = %id, "projet modifié");
    get_project(c, id)
}

fn volumes(c: &Connection, id: &str) -> R<ProjectVolumes> {
    ensure_project(c, id)?;
    let n = |q: &str| -> R<u64> {
        let v: i64 = c.query_row(q, [id], |r| r.get(0)).map_err(|e| sql(&e))?;
        u64_from_sql("count", v)
    };
    Ok(ProjectVolumes {
        prompts: n("SELECT count(*) FROM prompt WHERE project_id = ?1")?,
        prompt_versions: n(
            "SELECT count(*) FROM prompt_version v JOIN prompt p ON p.id = v.prompt_id WHERE p.project_id = ?1",
        )?,
        files: n("SELECT count(*) FROM project_file WHERE project_id = ?1")?,
        runs: n("SELECT count(*) FROM run WHERE project_id = ?1")?,
        artifacts: n(
            "SELECT count(*) FROM artifact a JOIN run r ON r.id = a.run_id WHERE r.project_id = ?1",
        )?,
    })
}

/// Suppression d'un projet (EXF-PRJ-002) : file de purge des sorties
/// remplie dans la même transaction (EXF-DAT-028), puis runs (artefacts et
/// `setup_status` en cascade), puis projet (prompts, versions, fichiers en
/// cascade). Aucun fichier local n'est touché.
fn delete_project(c: &mut Connection, now: UtcDateTime, id: &str) -> R<ProjectVolumes> {
    let ts = ts_to_sql(now)?;
    let tx = immediate(c)?;
    let v = volumes(&tx, id)?;
    tx.execute(
        "INSERT OR IGNORE INTO pending_output_purge (run_id, queued_at)
         SELECT id, ?2 FROM run WHERE project_id = ?1",
        params![id, ts],
    )
    .map_err(|e| sql(&e))?;
    tx.execute("DELETE FROM run WHERE project_id = ?1", [id])
        .map_err(|e| sql(&e))?;
    tx.execute("DELETE FROM project WHERE id = ?1", [id])
        .map_err(|e| sql(&e))?;
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(target: "collabview_store", project_id = %id, prompts = v.prompts, runs = v.runs, files = v.files, "projet supprimé ; sorties en file de purge");
    Ok(v)
}

fn file_row(r: &Row<'_>) -> rusqlite::Result<R<ProjectFile>> {
    let id: String = r.get(0)?;
    let project: String = r.get(1)?;
    let local_path: String = r.get(2)?;
    let size: i64 = r.get(3)?;
    let sha256: String = r.get(4)?;
    let added: String = r.get(5)?;
    Ok((|| {
        Ok(ProjectFile {
            id: ProjectFileId::parse(&id).map_err(|_| stored("project_file.id", &id))?,
            project_id: ProjectId::parse(&project)
                .map_err(|_| stored("project_file.project_id", &project))?,
            local_path,
            size_bytes: u64_from_sql("project_file.size_bytes", size)?,
            sha256,
            added_at: ts_from_sql("project_file.added_at", &added)?,
        })
    })())
}

fn add_file(
    c: &mut Connection,
    now: UtcDateTime,
    project: &str,
    f: &NewProjectFile,
) -> R<ProjectFile> {
    validate_sha256(&f.sha256)?;
    let size = u64_to_sql("size_bytes", f.size_bytes)?;
    ensure_project(c, project)?;
    let id = new_ulid(now)?;
    c.execute(
        "INSERT INTO project_file (id, project_id, local_path, size_bytes, sha256, added_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, project, f.local_path, size, f.sha256, ts_to_sql(now)?],
    )
    .map_err(|e| sql(&e))?;
    // ENF-PRIV-005 : chemin en DEBUG seulement ; en INFO, identifiant,
    // taille et empreinte tronquée.
    tracing::debug!(target: "collabview_store", project_file_id = %id, local_path = %f.local_path, "référence de fichier ajoutée");
    tracing::info!(target: "collabview_store", project_file_id = %id, size_bytes = f.size_bytes, sha256 = %&f.sha256[..12], "référence de fichier ajoutée");
    c.query_row(
        "SELECT id, project_id, local_path, size_bytes, sha256, added_at FROM project_file WHERE id = ?1",
        [&id],
        file_row,
    )
    .map_err(|e| sql(&e))?
}

fn list_files(c: &Connection, project: &str) -> R<Vec<ProjectFile>> {
    let mut stmt = c
        .prepare(
            "SELECT id, project_id, local_path, size_bytes, sha256, added_at FROM project_file
             WHERE project_id = ?1 ORDER BY id",
        )
        .map_err(|e| sql(&e))?;
    let rows = stmt.query_map([project], file_row).map_err(|e| sql(&e))?;
    rows.map(|r| r.map_err(|e| sql(&e))?).collect()
}

fn list_projects(c: &Connection, page: &PageRequest, include_archived: bool) -> R<Page<Project>> {
    let after = id_cursor(page.after())?;
    let mut stmt = c
        .prepare(&format!(
            "SELECT {PROJECT_COLS} FROM project
             WHERE (?1 IS NULL OR id > ?1) AND (?2 OR archived_at IS NULL)
             ORDER BY id LIMIT ?3"
        ))
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map(
            params![after, include_archived, page.limit() + 1],
            project_row,
        )
        .map_err(|e| sql(&e))?;
    let items = rows
        .map(|r| r.map_err(|e| sql(&e))?)
        .collect::<R<Vec<_>>>()?;
    paginate(items, page.limit(), |p: &Project| {
        Ok(p.id.as_str().to_owned())
    })
}

// ---------------------------------------------------------------- prompts

fn kind_from_sql(v: &str) -> R<PromptKind> {
    [PromptKind::Code, PromptKind::Text, PromptKind::Setup]
        .into_iter()
        .find(|k| k.as_str() == v)
        .ok_or_else(|| stored("prompt.kind", v))
}

const PROMPT_COLS: &str = "id, project_id, title, kind, current_version, created_at, archived_at";

fn prompt_row(r: &Row<'_>) -> rusqlite::Result<R<Prompt>> {
    let id: String = r.get(0)?;
    let project: String = r.get(1)?;
    let title: String = r.get(2)?;
    let kind: String = r.get(3)?;
    let current: i64 = r.get(4)?;
    let created: String = r.get(5)?;
    let archived: Option<String> = r.get(6)?;
    Ok((|| {
        Ok(Prompt {
            id: PromptId::parse(&id).map_err(|_| stored("prompt.id", &id))?,
            project_id: ProjectId::parse(&project)
                .map_err(|_| stored("prompt.project_id", &project))?,
            title,
            kind: kind_from_sql(&kind)?,
            current_version: u32_from_sql("prompt.current_version", current)?,
            created_at: ts_from_sql("prompt.created_at", &created)?,
            archived_at: opt_ts_from_sql("prompt.archived_at", archived)?,
        })
    })())
}

fn version_row(r: &Row<'_>) -> rusqlite::Result<R<PromptVersion>> {
    let id: String = r.get(0)?;
    let version: i64 = r.get(1)?;
    let body: String = r.get(2)?;
    let schema: String = r.get(3)?;
    let created: String = r.get(4)?;
    Ok((|| {
        Ok(PromptVersion {
            prompt_id: PromptId::parse(&id).map_err(|_| stored("prompt_version.prompt_id", &id))?,
            version: u32_from_sql("prompt_version.version", version)?,
            body,
            params_schema: schema,
            created_at: ts_from_sql("prompt_version.created_at", &created)?,
        })
    })())
}

fn get_prompt(c: &Connection, id: &str) -> R<Prompt> {
    c.query_row(
        &format!("SELECT {PROMPT_COLS} FROM prompt WHERE id = ?1"),
        [id],
        prompt_row,
    )
    .optional()
    .map_err(|e| sql(&e))?
    .ok_or_else(|| not_found("prompt", id))?
}

fn get_version(c: &Connection, id: &str, version: u32) -> R<PromptVersion> {
    c.query_row(
        "SELECT prompt_id, version, body, params_schema, created_at FROM prompt_version
         WHERE prompt_id = ?1 AND version = ?2",
        params![id, version],
        version_row,
    )
    .optional()
    .map_err(|e| sql(&e))?
    .ok_or_else(|| not_found("prompt_version", &format!("{id}@{version}")))?
}

/// Insère un prompt et sa version 1 dans la transaction en cours.
fn insert_prompt(
    tx: &Connection,
    now: UtcDateTime,
    project: &str,
    title: &str,
    kind: PromptKind,
    body: &str,
    schema: &str,
) -> R<String> {
    let id = new_ulid(now)?;
    let ts = ts_to_sql(now)?;
    tx.execute(
        "INSERT INTO prompt (id, project_id, title, kind, current_version, created_at)
         VALUES (?1, ?2, ?3, ?4, 1, ?5)",
        params![id, project, title, kind.as_str(), ts],
    )
    .map_err(|e| title_taken(sql(&e), title))?;
    tx.execute(
        "INSERT INTO prompt_version (prompt_id, version, body, params_schema, created_at)
         VALUES (?1, 1, ?2, ?3, ?4)",
        params![id, body, schema, ts],
    )
    .map_err(|e| sql(&e))?;
    Ok(id)
}

fn create_prompt(
    c: &mut Connection,
    now: UtcDateTime,
    new: &NewPrompt,
) -> R<(Prompt, PromptVersion)> {
    validate_prompt_title(&new.title)?;
    validate_body(&new.body)?;
    let tx = immediate(c)?;
    ensure_project(&tx, new.project_id.as_str())?;
    let id = insert_prompt(
        &tx,
        now,
        new.project_id.as_str(),
        &new.title,
        new.kind,
        &new.body,
        &new.params_schema,
    )?;
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(target: "collabview_store", prompt_id = %id, kind = new.kind.as_str(), "prompt créé (version 1)");
    Ok((get_prompt(c, &id)?, get_version(c, &id, 1)?))
}

/// Nouvelle version `n+1` (EXF-DAT-003) ; les versions existantes ne sont
/// jamais modifiées (déclencheur `prompt_version_immutable` de la migration 0001).
fn update_prompt(
    c: &mut Connection,
    now: UtcDateTime,
    id: &str,
    body: &str,
    schema: &str,
) -> R<PromptVersion> {
    validate_body(body)?;
    let tx = immediate(c)?;
    let current = get_prompt(&tx, id)?.current_version;
    let next = current
        .checked_add(1)
        .ok_or_else(|| invalid("version", "numéro de version épuisé"))?;
    tx.execute(
        "INSERT INTO prompt_version (prompt_id, version, body, params_schema, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, next, body, schema, ts_to_sql(now)?],
    )
    .map_err(|e| sql(&e))?;
    tx.execute(
        "UPDATE prompt SET current_version = ?1 WHERE id = ?2",
        params![next, id],
    )
    .map_err(|e| sql(&e))?;
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(target: "collabview_store", prompt_id = %id, version = next, "nouvelle version de prompt");
    get_version(c, id, next)
}

fn duplicate_prompt(
    c: &mut Connection,
    now: UtcDateTime,
    id: &str,
    title: &str,
) -> R<(Prompt, PromptVersion)> {
    validate_prompt_title(title)?;
    let tx = immediate(c)?;
    let src = get_prompt(&tx, id)?;
    let v = get_version(&tx, id, src.current_version)?;
    let new_id = insert_prompt(
        &tx,
        now,
        src.project_id.as_str(),
        title,
        src.kind,
        &v.body,
        &v.params_schema,
    )?;
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(target: "collabview_store", prompt_id = %new_id, source = %id, "prompt dupliqué");
    Ok((get_prompt(c, &new_id)?, get_version(c, &new_id, 1)?))
}

fn list_prompts(c: &Connection, project: &str, page: &PageRequest) -> R<Page<Prompt>> {
    let after = id_cursor(page.after())?;
    let mut stmt = c
        .prepare(&format!(
            "SELECT {PROMPT_COLS} FROM prompt WHERE project_id = ?1 AND (?2 IS NULL OR id > ?2)
             ORDER BY id LIMIT ?3"
        ))
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map(params![project, after, page.limit() + 1], prompt_row)
        .map_err(|e| sql(&e))?;
    let items = rows
        .map(|r| r.map_err(|e| sql(&e))?)
        .collect::<R<Vec<_>>>()?;
    paginate(items, page.limit(), |p: &Prompt| {
        Ok(p.id.as_str().to_owned())
    })
}

// ---------------------------------------------------------------- runtimes

fn state_from_sql<S: StateMachine>(field: &'static str, v: &str) -> R<S> {
    S::ALL
        .iter()
        .copied()
        .find(|s| s.as_str() == v)
        .ok_or_else(|| stored(field, v))
}

fn opt_ts(t: Option<UtcDateTime>) -> R<Option<String>> {
    t.map(ts_to_sql).transpose()
}

/// Colonnes de `runtime_session`, dans l'ordre de [`runtime_params`] et de
/// [`runtime_row`].
const RUNTIME_COLS: &str = "id, origin, variant, accelerator, shape, request_id, operation_name, \
    state, stop_reason, requested_at, first_seen_at, ready_at, stopped_at, last_activity_at, \
    rate_cu_per_hour, confirmed_expensive, session_cap_cu, stopping_since";

/// Valeurs à écrire d'une ligne `runtime_session` (types du domaine →
/// colonnes, 03 §4).
fn runtime_params(r: &RuntimeRecord) -> R<Vec<rusqlite::types::Value>> {
    use rusqlite::types::Value;
    let text = |s: &str| Value::Text(s.to_owned());
    let opt_text = |s: Option<String>| s.map_or(Value::Null, Value::Text);
    let opt_real = |v: Option<f64>| v.map_or(Value::Null, Value::Real);
    Ok(vec![
        text(r.id.as_str()),
        text(r.origin.as_str()),
        text(r.key.variant.api_value()),
        text(&r.key.accelerator),
        text(r.key.shape.api_value()),
        opt_text(r.request_id.map(|u| u.hyphenated().to_string())),
        opt_text(r.operation_name.clone()),
        text(r.state.as_str()),
        opt_text(r.stop_reason.map(|s| s.as_str().to_owned())),
        opt_text(opt_ts(r.requested_at)?),
        Value::Text(ts_to_sql(r.first_seen_at)?),
        opt_text(opt_ts(r.ready_at)?),
        opt_text(opt_ts(r.stopped_at)?),
        Value::Text(ts_to_sql(r.last_activity_at)?),
        opt_real(r.rate.map(CuRate::cu_per_hour)),
        Value::Integer(i64::from(r.confirmed_expensive)),
        opt_real(r.session_cap_cu),
        opt_text(opt_ts(r.stopping_since)?),
    ])
}

fn insert_runtime(c: &mut Connection, r: &RuntimeRecord) -> R<()> {
    let values = runtime_params(r)?;
    c.execute(
        &format!(
            "INSERT INTO runtime_session ({RUNTIME_COLS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"
        ),
        rusqlite::params_from_iter(values),
    )
    .map_err(|e| sql(&e))?;
    tracing::info!(target: "collabview_store", runtime_id = %r.id.as_str(), origin = r.origin.as_str(), "runtime enregistré");
    Ok(())
}

/// Insertion ou remplacement de la ligne entière (`ON CONFLICT DO UPDATE` :
/// jamais de `REPLACE`, qui supprimerait la ligne et ses dépendances).
fn save_runtime(c: &Connection, r: &RuntimeRecord) -> R<()> {
    let values = runtime_params(r)?;
    c.execute(
        &format!(
            "INSERT INTO runtime_session ({RUNTIME_COLS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT (id) DO UPDATE SET
               origin = excluded.origin, variant = excluded.variant,
               accelerator = excluded.accelerator, shape = excluded.shape,
               request_id = excluded.request_id, operation_name = excluded.operation_name,
               state = excluded.state, stop_reason = excluded.stop_reason,
               requested_at = excluded.requested_at, first_seen_at = excluded.first_seen_at,
               ready_at = excluded.ready_at, stopped_at = excluded.stopped_at,
               last_activity_at = excluded.last_activity_at,
               rate_cu_per_hour = excluded.rate_cu_per_hour,
               confirmed_expensive = excluded.confirmed_expensive,
               session_cap_cu = excluded.session_cap_cu,
               stopping_since = excluded.stopping_since"
        ),
        rusqlite::params_from_iter(values),
    )
    .map_err(|e| sql(&e))?;
    tracing::debug!(target: "collabview_store", runtime_id = %r.id.as_str(), state = r.state.as_str(), "runtime écrit");
    Ok(())
}

/// Ligne brute de `runtime_session`, lue dans l'ordre de [`RUNTIME_COLS`].
struct RuntimeRaw {
    id: String,
    origin: String,
    variant: String,
    accelerator: String,
    shape: String,
    request_id: Option<String>,
    operation_name: Option<String>,
    state: String,
    stop_reason: Option<String>,
    requested_at: Option<String>,
    first_seen_at: String,
    ready_at: Option<String>,
    stopped_at: Option<String>,
    last_activity_at: String,
    rate: Option<f64>,
    confirmed_expensive: bool,
    session_cap_cu: Option<f64>,
    stopping_since: Option<String>,
}

fn runtime_raw(r: &Row<'_>) -> rusqlite::Result<RuntimeRaw> {
    Ok(RuntimeRaw {
        id: r.get(0)?,
        origin: r.get(1)?,
        variant: r.get(2)?,
        accelerator: r.get(3)?,
        shape: r.get(4)?,
        request_id: r.get(5)?,
        operation_name: r.get(6)?,
        state: r.get(7)?,
        stop_reason: r.get(8)?,
        requested_at: r.get(9)?,
        first_seen_at: r.get(10)?,
        ready_at: r.get(11)?,
        stopped_at: r.get(12)?,
        last_activity_at: r.get(13)?,
        rate: r.get(14)?,
        confirmed_expensive: r.get(15)?,
        session_cap_cu: r.get(16)?,
        stopping_since: r.get(17)?,
    })
}

/// Colonnes → types du domaine ; toute valeur hors du domaine est refusée
/// (fail-fast, jamais de valeur supposée).
fn runtime_record(raw: RuntimeRaw) -> R<RuntimeRecord> {
    let variant = Variant::from_api_value(&raw.variant);
    let shape = Shape::from_api_value(&raw.shape);
    if matches!(variant, Variant::Unknown(_)) || matches!(shape, Shape::Unknown(_)) {
        // Valeur d'API inconnue conservée (03 §1) : signalée, pas refusée.
        tracing::warn!(target: "collabview_store", runtime_id = %raw.id, variant = %raw.variant, shape = %raw.shape, "type de runtime inconnu relu");
    }
    let request_id = raw
        .request_id
        .map(|v| uuid::Uuid::parse_str(&v).map_err(|_| stored("runtime_session.request_id", &v)))
        .transpose()?;
    let stop_reason = raw
        .stop_reason
        .map(|v| StopReason::parse(&v).ok_or_else(|| stored("runtime_session.stop_reason", &v)))
        .transpose()?;
    let rate = raw
        .rate
        .map(|v| {
            CuRate::new(v).map_err(|_| stored("runtime_session.rate_cu_per_hour", &v.to_string()))
        })
        .transpose()?;
    if let Some(cap) = raw.session_cap_cu
        && !(cap.is_finite() && cap > 0.0)
    {
        return Err(stored("runtime_session.session_cap_cu", &cap.to_string()));
    }
    Ok(RuntimeRecord {
        id: RuntimeId::parse(&raw.id).map_err(|_| stored("runtime_session.id", &raw.id))?,
        origin: Origin::parse(&raw.origin)
            .ok_or_else(|| stored("runtime_session.origin", &raw.origin))?,
        key: RuntimeSpecKey {
            variant,
            accelerator: raw.accelerator,
            shape,
        },
        request_id,
        operation_name: raw.operation_name,
        state: state_from_sql::<RuntimeState>("runtime_session.state", &raw.state)?,
        stop_reason,
        requested_at: opt_ts_from_sql("runtime_session.requested_at", raw.requested_at)?,
        first_seen_at: ts_from_sql("runtime_session.first_seen_at", &raw.first_seen_at)?,
        ready_at: opt_ts_from_sql("runtime_session.ready_at", raw.ready_at)?,
        stopped_at: opt_ts_from_sql("runtime_session.stopped_at", raw.stopped_at)?,
        last_activity_at: ts_from_sql("runtime_session.last_activity_at", &raw.last_activity_at)?,
        rate,
        confirmed_expensive: raw.confirmed_expensive,
        session_cap_cu: raw.session_cap_cu,
        stopping_since: opt_ts_from_sql("runtime_session.stopping_since", raw.stopping_since)?,
    })
}

fn get_runtime(c: &Connection, id: &str) -> R<RuntimeRecord> {
    let raw = c
        .query_row(
            &format!("SELECT {RUNTIME_COLS} FROM runtime_session WHERE id = ?1"),
            [id],
            runtime_raw,
        )
        .optional()
        .map_err(|e| sql(&e))?
        .ok_or_else(|| not_found("runtime_session", id))?;
    runtime_record(raw)
}

/// Lignes rechargées par le pilotage (voir `RuntimeRepo::list_for_pilot`).
/// Les horodatages stockés ont tous le même format (EXF-DAT-006) : l'ordre
/// des textes est celui des dates.
fn list_runtimes_for_pilot(c: &Connection, since: UtcDateTime) -> R<Vec<RuntimeRecord>> {
    let since = ts_to_sql(since)?;
    let mut stmt = c
        .prepare(&format!(
            "SELECT {RUNTIME_COLS} FROM runtime_session
             WHERE state NOT IN ('stopped', 'lost', 'failed')
                OR stopped_at >= ?1 OR requested_at >= ?1
             ORDER BY first_seen_at, id"
        ))
        .map_err(|e| sql(&e))?;
    let raws = stmt
        .query_map([since.as_str()], runtime_raw)
        .map_err(|e| sql(&e))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| sql(&e))?;
    raws.into_iter().map(runtime_record).collect()
}

// ---------------------------------------------------------------- guard_event

/// `detail_json` : objet JSON de valeurs texte, clés de la liste fermée.
fn detail_to_json(e: &GuardEvent) -> R<String> {
    let mut map = serde_json::Map::new();
    for (k, v) in &e.detail {
        if detail_key(k).is_none() {
            return Err(invalid(
                "guard_event.detail_json",
                format!("clé hors de la liste fermée : {k}"),
            ));
        }
        map.insert((*k).to_owned(), serde_json::Value::String(v.clone()));
    }
    serde_json::to_string(&serde_json::Value::Object(map))
        .map_err(|e| invalid("guard_event.detail_json", e.to_string()))
}

pub(crate) fn detail_from_json(raw: &str) -> R<Vec<(&'static str, String)>> {
    let bad = || stored("guard_event.detail_json", raw);
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|_| bad())?;
    let serde_json::Value::Object(map) = value else {
        return Err(bad());
    };
    map.into_iter()
        .map(|(k, v)| match (detail_key(&k), v) {
            (Some(k), serde_json::Value::String(v)) => Ok((k, v)),
            _ => Err(bad()),
        })
        .collect()
}

/// Écritures d'un message du pilotage dans une seule transaction (03 §3.2) :
/// tout ou rien.
fn commit_pilot_batch(c: &mut Connection, batch: &PilotWrite) -> R<()> {
    let tx = immediate(c)?;
    for r in &batch.runtimes {
        save_runtime(&tx, r)?;
    }
    for e in &batch.events {
        record_guard_event(&tx, e)?;
    }
    tx.commit().map_err(|e| sql(&e))?;
    tracing::debug!(
        target: "collabview_store",
        runtimes = batch.runtimes.len(),
        events = batch.events.len(),
        "écriture groupée du pilotage validée"
    );
    Ok(())
}

fn record_guard_event(c: &Connection, e: &GuardEvent) -> R<()> {
    let detail = detail_to_json(e)?;
    let id = new_ulid(e.at)?;
    c.execute(
        "INSERT INTO guard_event (id, at, runtime_id, kind, detail_json) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            ts_to_sql(e.at)?,
            e.runtime_id.as_ref().map(RuntimeId::as_str),
            e.kind.as_str(),
            detail
        ],
    )
    .map_err(|e| sql(&e))?;
    Ok(())
}

fn recent_guard_events(c: &Connection, limit: u32) -> R<Vec<GuardEvent>> {
    // Ordre d'écriture : `rowid` croissant (l'ULID n'est pas monotone dans
    // une même milliseconde).
    let mut stmt = c
        .prepare(
            "SELECT at, runtime_id, kind, detail_json FROM
               (SELECT rowid AS r, at, runtime_id, kind, detail_json FROM guard_event
                ORDER BY rowid DESC LIMIT ?1)
             ORDER BY r",
        )
        .map_err(|e| sql(&e))?;
    let raws = stmt
        .query_map([i64::from(limit)], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| sql(&e))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| sql(&e))?;
    raws.into_iter()
        .map(|(at, runtime, kind, detail)| {
            Ok(GuardEvent {
                at: ts_from_sql("guard_event.at", &at)?,
                runtime_id: runtime
                    .map(|v| RuntimeId::parse(&v).map_err(|_| stored("guard_event.runtime_id", &v)))
                    .transpose()?,
                kind: GuardEventKind::parse(&kind)
                    .ok_or_else(|| stored("guard_event.kind", &kind))?,
                detail: detail_from_json(&detail)?,
            })
        })
        .collect()
}

// ---------------------------------------------------------------- app_state

fn set_closed_at(c: &mut Connection, at: UtcDateTime) -> R<()> {
    let n = c
        .execute(
            "UPDATE app_state SET closed_at = ?1 WHERE id = 1",
            [ts_to_sql(at)?],
        )
        .map_err(|e| sql(&e))?;
    if n != 1 {
        return Err(not_found("app_state", "1"));
    }
    tracing::info!(target: "collabview_store", "heure de fermeture enregistrée");
    Ok(())
}

fn take_closed_at(c: &mut Connection) -> R<Option<UtcDateTime>> {
    let tx = immediate(c)?;
    let raw: Option<String> = tx
        .query_row("SELECT closed_at FROM app_state WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| sql(&e))?
        .ok_or_else(|| not_found("app_state", "1"))?;
    let at = opt_ts_from_sql("app_state.closed_at", raw)?;
    tx.execute("UPDATE app_state SET closed_at = NULL WHERE id = 1", [])
        .map_err(|e| sql(&e))?;
    tx.commit().map_err(|e| sql(&e))?;
    Ok(at)
}

fn read_closed_at(c: &mut Connection) -> R<Option<UtcDateTime>> {
    let raw: Option<String> = c
        .query_row("SELECT closed_at FROM app_state WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| sql(&e))?
        .ok_or_else(|| not_found("app_state", "1"))?;
    opt_ts_from_sql("app_state.closed_at", raw)
}

// ---------------------------------------------------------------- runs

pub(crate) const RUN_COLS: &str = "id, project_id, prompt_id, prompt_version, runtime_id, params_json, state, \
     failure_reason, exit_code, created_at, started_at, ended_at, output_bytes_seen, \
     output_truncated, output_purged, output_lost, estimated_cu, kind, executor_prompt_id, \
     executor_version";

/// États non finaux d'un run, dans l'ordre de 03 §3.3 ; même liste que
/// l'index partiel `run_unfinished` de la migration 0002.
const UNFINISHED_STATES_SQL: &str = "'pending','uploading','running','collecting','cancelling'";

pub(crate) fn run_row(r: &Row<'_>) -> rusqlite::Result<R<Run>> {
    let id: String = r.get(0)?;
    let project: String = r.get(1)?;
    let prompt: String = r.get(2)?;
    let version: i64 = r.get(3)?;
    let runtime: String = r.get(4)?;
    let params_json: String = r.get(5)?;
    let state: String = r.get(6)?;
    let failure_reason: Option<String> = r.get(7)?;
    let exit_code: Option<i64> = r.get(8)?;
    let created: String = r.get(9)?;
    let started: Option<String> = r.get(10)?;
    let ended: Option<String> = r.get(11)?;
    let seen: i64 = r.get(12)?;
    let truncated: bool = r.get(13)?;
    let purged: bool = r.get(14)?;
    let lost: bool = r.get(15)?;
    let estimated_cu: Option<f64> = r.get(16)?;
    let kind: String = r.get(17)?;
    let executor_id: Option<String> = r.get(18)?;
    let executor_version: Option<i64> = r.get(19)?;
    Ok((|| {
        let executor = match (executor_id, executor_version) {
            (None, None) => None,
            (Some(e), Some(v)) => Some(RunExecutor {
                prompt_id: PromptId::parse(&e).map_err(|_| stored("run.executor_prompt_id", &e))?,
                version: u32_from_sql("run.executor_version", v)?,
            }),
            (e, v) => {
                return Err(stored(
                    "run.executor_prompt_id",
                    &format!("{e:?} / version {v:?}"),
                ));
            }
        };
        Ok(Run {
            id: RunId::parse(&id).map_err(|_| stored("run.id", &id))?,
            project_id: ProjectId::parse(&project)
                .map_err(|_| stored("run.project_id", &project))?,
            prompt_id: PromptId::parse(&prompt).map_err(|_| stored("run.prompt_id", &prompt))?,
            prompt_version: u32_from_sql("run.prompt_version", version)?,
            runtime_id: RuntimeId::parse(&runtime)
                .map_err(|_| stored("run.runtime_id", &runtime))?,
            kind: RunKind::parse(&kind).ok_or_else(|| stored("run.kind", &kind))?,
            executor,
            params_json,
            state: state_from_sql::<RunState>("run.state", &state)?,
            failure_reason: failure_reason
                .map(|v| FailureReason::parse(&v).ok_or_else(|| stored("run.failure_reason", &v)))
                .transpose()?,
            exit_code,
            created_at: ts_from_sql("run.created_at", &created)?,
            started_at: opt_ts_from_sql("run.started_at", started)?,
            ended_at: opt_ts_from_sql("run.ended_at", ended)?,
            output_bytes_seen: u64_from_sql("run.output_bytes_seen", seen)?,
            output_truncated: truncated,
            output_purged: purged,
            output_lost: lost,
            estimated_cu,
        })
    })())
}

fn get_run(c: &Connection, id: &str) -> R<Run> {
    c.query_row(
        &format!("SELECT {RUN_COLS} FROM run WHERE id = ?1"),
        [id],
        run_row,
    )
    .optional()
    .map_err(|e| sql(&e))?
    .ok_or_else(|| not_found("run", id))?
}

/// Nom d'une entrée dans `in/` : un seul composant de 1 à 255 caractères,
/// sans séparateur, caractère de contrôle ni `:`, et ni `.` ni `..`. Le
/// confinement complet des chemins distants (EXF-ART-003) relève du
/// lot C ; ce contrôle n'en est que le minimum, en base.
fn validate_remote_name(name: &str) -> R<()> {
    let n = name.chars().count();
    let ok = (1..=255).contains(&n)
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch == ':' || ch.is_control());
    if ok {
        Ok(())
    } else {
        Err(invalid(
            "run_input.remote_name",
            format!("un seul composant de 1 à 255 caractères attendu, reçu {name:?}"),
        ))
    }
}

/// Cohérence entre la nature du run, le type du prompt et l'exécuteur
/// (07 §2, EXF-PRM-004, décision n° 7 du 2026-12-12).
fn check_run_shape(prompt_kind: PromptKind, new: &NewRun) -> R<()> {
    match (prompt_kind, new.kind) {
        (PromptKind::Setup, RunKind::Setup)
        | (PromptKind::Code | PromptKind::Text, RunKind::Main) => {}
        (p, k) => {
            return Err(invalid(
                "kind",
                format!("run {} pour un prompt {}", k.as_str(), p.as_str()),
            ));
        }
    }
    match (prompt_kind, &new.executor) {
        (PromptKind::Text, None) => Err(invalid(
            "executor_prompt_id",
            "un prompt text exige un exécuteur figé (EXF-PRM-004)",
        )),
        (PromptKind::Code | PromptKind::Setup, Some(_)) => Err(invalid(
            "executor_prompt_id",
            "exécuteur réservé aux prompts text",
        )),
        _ if new.kind == RunKind::Setup && !new.inputs.is_empty() => Err(invalid(
            "inputs",
            "paramètres files refusés dans un setup (décision du 2026-12-12)",
        )),
        _ => Ok(()),
    }
}

fn create_run(c: &mut Connection, now: UtcDateTime, new: &NewRun) -> R<Run> {
    for input in &new.inputs {
        validate_remote_name(&input.remote_name)?;
        validate_sha256(&input.sha256)?;
    }
    let mut names = std::collections::HashSet::new();
    if let Some(dup) = new
        .inputs
        .iter()
        .find(|i| !names.insert(i.remote_name.as_str()))
    {
        return Err(invalid(
            "run_input.remote_name",
            format!("nom en double dans in/ : {:?}", dup.remote_name),
        ));
    }
    let id = new_ulid(now)?;
    let tx = immediate(c)?;
    // Le schéma ne lie pas `run.project_id` au projet du prompt : vérifié
    // ici, dans la même transaction que l'insertion. Prompt absent : la
    // clé étrangère le refuse à l'insertion (`Constraint`, EXF-DAT-002).
    let prompt: Option<(String, String)> = tx
        .query_row(
            "SELECT project_id, kind FROM prompt WHERE id = ?1",
            [new.prompt_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| sql(&e))?;
    if let Some((project, kind)) = &prompt {
        if project != new.project_id.as_str() {
            return Err(StoreError::InvalidInput {
                field: "prompt_id",
                reason: "le prompt appartient à un autre projet".to_owned(),
            });
        }
        check_run_shape(kind_from_sql(kind)?, new)?;
    }
    if let Some(ex) = &new.executor {
        let executor: Option<(String, String)> = tx
            .query_row(
                "SELECT project_id, kind FROM prompt WHERE id = ?1",
                [ex.prompt_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| sql(&e))?;
        match executor {
            Some((project, kind)) if project == new.project_id.as_str() && kind == "code" => {}
            _ => {
                return Err(invalid(
                    "executor_prompt_id",
                    "l'exécuteur doit être un prompt code du projet",
                ));
            }
        }
    }
    tx.execute(
        "INSERT INTO run (id, project_id, prompt_id, prompt_version, runtime_id, params_json, state, created_at,
                          kind, executor_prompt_id, executor_version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            id,
            new.project_id.as_str(),
            new.prompt_id.as_str(),
            new.prompt_version,
            new.runtime_id.as_str(),
            new.params_json,
            RunState::Pending.as_str(),
            ts_to_sql(now)?,
            new.kind.as_str(),
            new.executor.as_ref().map(|e| e.prompt_id.as_str()),
            new.executor.as_ref().map(|e| e.version),
        ],
    )
    .map_err(|e| sql(&e))?;
    for (seq, input) in new.inputs.iter().enumerate() {
        tx.execute(
            "INSERT INTO run_input (run_id, seq, param, project_file_id, remote_name, local_path, size_bytes, sha256)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                u64_to_sql("run_input.seq", seq as u64)?,
                input.param,
                input.project_file_id.as_ref().map(ProjectFileId::as_str),
                input.remote_name,
                input.local_path,
                u64_to_sql("run_input.size_bytes", input.size_bytes)?,
                input.sha256,
            ],
        )
        .map_err(|e| sql(&e))?;
    }
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(
        target: "collabview_store",
        run_id = %id,
        runtime_id = %new.runtime_id.as_str(),
        prompt_version = new.prompt_version,
        kind = new.kind.as_str(),
        inputs = new.inputs.len(),
        "run créé"
    );
    get_run(c, &id)
}

fn list_runs(c: &Connection, project: &str, page: &PageRequest) -> R<Page<Run>> {
    let after = time_cursor(page.after())?;
    let (ts, id) = after.unzip();
    let mut stmt = c
        .prepare(&format!(
            "SELECT {RUN_COLS} FROM run
             WHERE project_id = ?1
               AND (?2 IS NULL OR created_at < ?2 OR (created_at = ?2 AND id < ?3))
             ORDER BY created_at DESC, id DESC LIMIT ?4"
        ))
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map(params![project, ts, id, page.limit() + 1], run_row)
        .map_err(|e| sql(&e))?;
    let items = rows
        .map(|r| r.map_err(|e| sql(&e))?)
        .collect::<R<Vec<_>>>()?;
    paginate(items, page.limit(), |r: &Run| {
        Ok(format!("{}|{}", ts_to_sql(r.created_at)?, r.id.as_str()))
    })
}

fn list_runs_by_version(
    c: &Connection,
    prompt: &str,
    version: u32,
    page: &PageRequest,
) -> R<Page<Run>> {
    let after = time_cursor(page.after())?;
    let (ts, id) = after.unzip();
    let mut stmt = c
        .prepare(&format!(
            "SELECT {RUN_COLS} FROM run
             WHERE prompt_id = ?1 AND prompt_version = ?2
               AND (?3 IS NULL OR created_at < ?3 OR (created_at = ?3 AND id < ?4))
             ORDER BY created_at DESC, id DESC LIMIT ?5"
        ))
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map(params![prompt, version, ts, id, page.limit() + 1], run_row)
        .map_err(|e| sql(&e))?;
    let items = rows
        .map(|r| r.map_err(|e| sql(&e))?)
        .collect::<R<Vec<_>>>()?;
    paginate(items, page.limit(), |r: &Run| {
        Ok(format!("{}|{}", ts_to_sql(r.created_at)?, r.id.as_str()))
    })
}

fn list_unfinished_runs(c: &Connection) -> R<Vec<Run>> {
    let mut stmt = c
        .prepare(&format!(
            "SELECT {RUN_COLS} FROM run WHERE state IN ({UNFINISHED_STATES_SQL})
             ORDER BY created_at, id"
        ))
        .map_err(|e| sql(&e))?;
    let rows = stmt.query_map([], run_row).map_err(|e| sql(&e))?;
    rows.map(|r| r.map_err(|e| sql(&e))?).collect()
}

/// Changement d'état par comparaison et écriture (voir
/// `RunRepo::transition`) : l'arc est vérifié contre 03 §3.3, puis
/// appliqué seulement si l'état en base est encore `from`.
fn transition_run(c: &mut Connection, id: &str, t: &RunTransition) -> R<Run> {
    if !t.from.allows(t.to) {
        return Err(invalid(
            "run.state",
            format!(
                "arc absent de 03 §3.3 : {} → {}",
                t.from.as_str(),
                t.to.as_str()
            ),
        ));
    }
    match (t.to, t.failure_reason) {
        (RunState::Failed, None) => {
            return Err(invalid(
                "failure_reason",
                "obligatoire pour passer à failed",
            ));
        }
        (to, Some(_)) if to != RunState::Failed => {
            return Err(invalid(
                "failure_reason",
                format!("interdite pour passer à {}", to.as_str()),
            ));
        }
        // Décision D2 du 2026-12-12 (03 §3.3) : raison propre à l'arc.
        (_, Some(reason)) if !reason.admitted_from(t.from) => {
            return Err(invalid(
                "failure_reason",
                format!(
                    "{} non admise sur l'arc {} → failed (03 §3.3)",
                    reason.as_str(),
                    t.from.as_str()
                ),
            ));
        }
        _ => {}
    }
    if let Some(cu) = t.estimated_cu
        && !(cu.is_finite() && cu >= 0.0)
    {
        return Err(invalid("estimated_cu", format!("valeur refusée : {cu}")));
    }
    let tx = immediate(c)?;
    let n = tx
        .execute(
            "UPDATE run SET state = ?1,
                    failure_reason = COALESCE(?2, failure_reason),
                    exit_code = COALESCE(?3, exit_code),
                    started_at = COALESCE(?4, started_at),
                    ended_at = COALESCE(?5, ended_at),
                    estimated_cu = COALESCE(?6, estimated_cu)
             WHERE id = ?7 AND state = ?8",
            params![
                t.to.as_str(),
                t.failure_reason.map(FailureReason::as_str),
                t.exit_code,
                opt_ts(t.started_at)?,
                opt_ts(t.ended_at)?,
                t.estimated_cu,
                id,
                t.from.as_str(),
            ],
        )
        .map_err(|e| sql(&e))?;
    if n == 0 {
        let current: Option<String> = tx
            .query_row("SELECT state FROM run WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .map_err(|e| sql(&e))?;
        let Some(current) = current else {
            return Err(not_found("run", id));
        };
        tracing::warn!(
            target: "collabview_store",
            run_id = id,
            expected = t.from.as_str(),
            found = current.as_str(),
            to = t.to.as_str(),
            "transition de run refusée : état modifié entre-temps"
        );
        return Err(StoreError::Constraint {
            detail: format!(
                "run {id} : état {current} en base, {} attendu",
                t.from.as_str()
            ),
        });
    }
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(
        target: "collabview_store",
        run_id = id,
        from = t.from.as_str(),
        to = t.to.as_str(),
        failure_reason = t.failure_reason.map(FailureReason::as_str),
        "transition de run"
    );
    get_run(c, id)
}

fn record_output_progress(c: &mut Connection, id: &str, seen: u64, truncated: bool) -> R<Run> {
    let seen_sql = u64_to_sql("output_bytes_seen", seen)?;
    let n = c
        .execute(
            "UPDATE run SET output_bytes_seen = ?1, output_truncated = (output_truncated OR ?2)
             WHERE id = ?3 AND output_bytes_seen <= ?1",
            params![seen_sql, truncated, id],
        )
        .map_err(|e| sql(&e))?;
    if n == 0 {
        let current = get_run(c, id)?;
        return Err(invalid(
            "output_bytes_seen",
            format!(
                "recul refusé : {seen} < {} déjà vus",
                current.output_bytes_seen
            ),
        ));
    }
    get_run(c, id)
}

fn run_inputs(c: &Connection, id: &str) -> R<Vec<RunInput>> {
    let mut stmt = c
        .prepare(
            "SELECT run_id, seq, param, project_file_id, remote_name, local_path, size_bytes, sha256
             FROM run_input WHERE run_id = ?1 ORDER BY seq",
        )
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map([id], |r| {
            let run: String = r.get(0)?;
            let seq: i64 = r.get(1)?;
            let param: String = r.get(2)?;
            let file: Option<String> = r.get(3)?;
            let remote_name: String = r.get(4)?;
            let local_path: String = r.get(5)?;
            let size: i64 = r.get(6)?;
            let sha256: String = r.get(7)?;
            Ok((|| {
                Ok(RunInput {
                    run_id: RunId::parse(&run).map_err(|_| stored("run_input.run_id", &run))?,
                    seq: u32_from_sql("run_input.seq", seq)?,
                    param,
                    project_file_id: file
                        .map(|f| {
                            ProjectFileId::parse(&f)
                                .map_err(|_| stored("run_input.project_file_id", &f))
                        })
                        .transpose()?,
                    remote_name,
                    local_path,
                    size_bytes: u64_from_sql("run_input.size_bytes", size)?,
                    sha256,
                })
            })())
        })
        .map_err(|e| sql(&e))?;
    rows.map(|r| r.map_err(|e| sql(&e))?).collect()
}

// ---------------------------------------------------------------- artefacts

const ARTIFACT_COLS: &str =
    "id, run_id, remote_path, local_path, size_bytes, sha256, remote_sha256, state";

fn artifact_row(r: &Row<'_>) -> rusqlite::Result<R<Artifact>> {
    let id: String = r.get(0)?;
    let run: String = r.get(1)?;
    let remote_path: String = r.get(2)?;
    let local_path: Option<String> = r.get(3)?;
    let size: i64 = r.get(4)?;
    let sha256: Option<String> = r.get(5)?;
    let remote_sha256: Option<String> = r.get(6)?;
    let state: String = r.get(7)?;
    Ok((|| {
        Ok(Artifact {
            id: ArtifactId::parse(&id).map_err(|_| stored("artifact.id", &id))?,
            run_id: RunId::parse(&run).map_err(|_| stored("artifact.run_id", &run))?,
            remote_path,
            local_path,
            size_bytes: u64_from_sql("artifact.size_bytes", size)?,
            sha256,
            remote_sha256,
            state: ArtifactState::parse(&state).ok_or_else(|| stored("artifact.state", &state))?,
        })
    })())
}

fn get_artifact(c: &Connection, id: &str) -> R<Artifact> {
    c.query_row(
        &format!("SELECT {ARTIFACT_COLS} FROM artifact WHERE id = ?1"),
        [id],
        artifact_row,
    )
    .optional()
    .map_err(|e| sql(&e))?
    .ok_or_else(|| not_found("artifact", id))?
}

fn list_artifacts(c: &Connection, run: &str) -> R<Vec<Artifact>> {
    let mut stmt = c
        .prepare(&format!(
            "SELECT {ARTIFACT_COLS} FROM artifact WHERE run_id = ?1 ORDER BY remote_path"
        ))
        .map_err(|e| sql(&e))?;
    let rows = stmt.query_map([run], artifact_row).map_err(|e| sql(&e))?;
    rows.map(|r| r.map_err(|e| sql(&e))?).collect()
}

fn record_listed_artifacts(
    c: &mut Connection,
    now: UtcDateTime,
    run: &str,
    items: &[NewArtifact],
) -> R<Vec<Artifact>> {
    for item in items {
        if item.remote_path.is_empty() {
            return Err(invalid("artifact.remote_path", "chemin vide"));
        }
        if let Some(h) = &item.remote_sha256 {
            validate_sha256(h)?;
        }
    }
    let tx = immediate(c)?;
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM run WHERE id = ?1)",
            [run],
            |r| r.get(0),
        )
        .map_err(|e| sql(&e))?;
    if !exists {
        return Err(not_found("run", run));
    }
    // Collecte rejouée (revue du lot C, ENF-RES-005) : une ligne connue de
    // même taille et même empreinte distante est gardée telle quelle ; un
    // doublon dans le lot ou une ligne connue qui diffère → `Constraint`,
    // rien d'écrit (transaction annulée).
    let mut seen = std::collections::BTreeSet::new();
    let mut ids = Vec::with_capacity(items.len());
    let mut inserted = 0usize;
    for item in items {
        if !seen.insert(item.remote_path.as_str()) {
            return Err(StoreError::Constraint {
                detail: "artifact.remote_path : chemin en double dans le manifeste".to_owned(),
            });
        }
        let known: Option<(String, i64, Option<String>)> = tx
            .query_row(
                "SELECT id, size_bytes, remote_sha256 FROM artifact
                 WHERE run_id = ?1 AND remote_path = ?2",
                params![run, item.remote_path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| sql(&e))?;
        let size = u64_to_sql("artifact.size_bytes", item.size_bytes)?;
        if let Some((id, known_size, known_sha)) = known {
            if known_size != size || known_sha != item.remote_sha256 {
                return Err(StoreError::Constraint {
                    detail: format!(
                        "artifact {id} : taille ou empreinte distante différente de l'enregistrement précédent"
                    ),
                });
            }
            ids.push(id);
            continue;
        }
        inserted += 1;
        let id = new_ulid(now)?;
        tx.execute(
            "INSERT INTO artifact (id, run_id, remote_path, size_bytes, remote_sha256, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                run,
                item.remote_path,
                size,
                item.remote_sha256,
                ArtifactState::Listed.as_str(),
            ],
        )
        .map_err(|e| sql(&e))?;
        ids.push(id);
    }
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(target: "collabview_store", run_id = run, artifacts = ids.len(), inserted, "artefacts du manifeste enregistrés");
    ids.iter().map(|id| get_artifact(c, id)).collect()
}

fn update_artifact(c: &mut Connection, id: &str, u: &ArtifactUpdate) -> R<Artifact> {
    if let Some(h) = &u.sha256 {
        validate_sha256(h)?;
    }
    let tx = immediate(c)?;
    let current = get_artifact(&tx, id)?;
    let sha256 = u.sha256.clone().or(current.sha256);
    let local_path = u.local_path.clone().or(current.local_path);
    if matches!(u.state, ArtifactState::Verified | ArtifactState::Corrupt) && sha256.is_none() {
        return Err(invalid(
            "artifact.sha256",
            format!(
                "empreinte locale obligatoire pour {} (EXF-DAT-004)",
                u.state.as_str()
            ),
        ));
    }
    if u.state == ArtifactState::Verified && local_path.is_none() {
        return Err(invalid(
            "artifact.local_path",
            "chemin local obligatoire pour verified",
        ));
    }
    tx.execute(
        "UPDATE artifact SET state = ?1, sha256 = ?2, local_path = ?3 WHERE id = ?4",
        params![u.state.as_str(), sha256, local_path, id],
    )
    .map_err(|e| sql(&e))?;
    tx.commit().map_err(|e| sql(&e))?;
    tracing::info!(
        target: "collabview_store",
        artifact_id = id,
        run_id = current.run_id.as_str(),
        from = current.state.as_str(),
        to = u.state.as_str(),
        "artefact mis à jour"
    );
    get_artifact(c, id)
}

// ---------------------------------------------------------------- relevés

fn usage_row(r: &Row<'_>) -> rusqlite::Result<R<UsageSample>> {
    let id: String = r.get(0)?;
    let taken: String = r.get(1)?;
    let balance: Option<f64> = r.get(2)?;
    let source: String = r.get(3)?;
    Ok((|| {
        Ok(UsageSample {
            id: UsageSampleId::parse(&id).map_err(|_| stored("usage_sample.id", &id))?,
            taken_at: ts_from_sql("usage_sample.taken_at", &taken)?,
            balance_cu: balance,
            source: match source.as_str() {
                "manual" => UsageSource::Manual,
                "api" => UsageSource::Api,
                other => return Err(stored("usage_sample.source", other)),
            },
        })
    })())
}

fn add_usage(c: &mut Connection, now: UtcDateTime, balance: f64) -> R<UsageSample> {
    if !balance.is_finite() || balance < 0.0 {
        return Err(invalid(
            "balance_cu",
            "nombre fini et positif ou nul attendu",
        ));
    }
    let id = new_ulid(now)?;
    c.execute(
        "INSERT INTO usage_sample (id, taken_at, balance_cu, source) VALUES (?1, ?2, ?3, 'manual')",
        params![id, ts_to_sql(now)?, balance],
    )
    .map_err(|e| sql(&e))?;
    tracing::info!(target: "collabview_store", usage_sample_id = %id, "solde de CU saisi");
    c.query_row(
        "SELECT id, taken_at, balance_cu, source FROM usage_sample WHERE id = ?1",
        [&id],
        usage_row,
    )
    .map_err(|e| sql(&e))?
}

fn list_usage(c: &Connection, page: &PageRequest) -> R<Page<UsageSample>> {
    let after = time_cursor(page.after())?;
    let (ts, id) = after.unzip();
    let mut stmt = c
        .prepare(
            "SELECT id, taken_at, balance_cu, source FROM usage_sample
             WHERE (?1 IS NULL OR taken_at < ?1 OR (taken_at = ?1 AND id < ?2))
             ORDER BY taken_at DESC, id DESC LIMIT ?3",
        )
        .map_err(|e| sql(&e))?;
    let rows = stmt
        .query_map(params![ts, id, page.limit() + 1], usage_row)
        .map_err(|e| sql(&e))?;
    let items = rows
        .map(|r| r.map_err(|e| sql(&e))?)
        .collect::<R<Vec<_>>>()?;
    paginate(items, page.limit(), |s: &UsageSample| {
        Ok(format!("{}|{}", ts_to_sql(s.taken_at)?, s.id.as_str()))
    })
}

// ---------------------------------------------------------------- ports

#[async_trait]
impl ProjectRepo for Storage {
    async fn create(&self, new: NewProject) -> R<Project> {
        let now = self.now();
        self.write(move |c| create_project(c, now, &new)).await
    }
    async fn get(&self, id: &ProjectId) -> R<Project> {
        let id = id.as_str().to_owned();
        self.read(move |c| get_project(c, &id)).await
    }
    async fn list(&self, page: PageRequest, include_archived: bool) -> R<Page<Project>> {
        self.read(move |c| list_projects(c, &page, include_archived))
            .await
    }
    async fn update(&self, id: &ProjectId, patch: ProjectPatch) -> R<Project> {
        let now = self.now();
        let id = id.as_str().to_owned();
        self.write(move |c| update_project(c, now, &id, patch))
            .await
    }
    async fn archive(&self, id: &ProjectId) -> R<Project> {
        let ts = ts_to_sql(self.now())?;
        let id = id.as_str().to_owned();
        self.write(move |c| {
            let n = c
                .execute(
                    "UPDATE project SET archived_at = COALESCE(archived_at, ?1), updated_at = ?1 WHERE id = ?2",
                    params![ts, id],
                )
                .map_err(|e| sql(&e))?;
            if n == 0 {
                return Err(not_found("project", &id));
            }
            tracing::info!(target: "collabview_store", project_id = %id, "projet archivé");
            get_project(c, &id)
        })
        .await
    }
    async fn deletion_volumes(&self, id: &ProjectId) -> R<ProjectVolumes> {
        let id = id.as_str().to_owned();
        self.read(move |c| volumes(c, &id)).await
    }
    async fn delete(&self, id: &ProjectId) -> R<ProjectVolumes> {
        let now = self.now();
        let id = id.as_str().to_owned();
        self.write(move |c| delete_project(c, now, &id)).await
    }
    async fn add_file(&self, project: &ProjectId, file: NewProjectFile) -> R<ProjectFile> {
        let now = self.now();
        let project = project.as_str().to_owned();
        self.write(move |c| add_file(c, now, &project, &file)).await
    }
    async fn list_files(&self, project: &ProjectId) -> R<Vec<ProjectFile>> {
        let project = project.as_str().to_owned();
        self.read(move |c| list_files(c, &project)).await
    }
    async fn remove_file(&self, project: &ProjectId, id: &ProjectFileId) -> R<()> {
        let project = project.as_str().to_owned();
        let id = id.as_str().to_owned();
        self.write(move |c| {
            let n = c
                .execute(
                    "DELETE FROM project_file WHERE id = ?1 AND project_id = ?2",
                    [&id, &project],
                )
                .map_err(|e| sql(&e))?;
            if n == 0 {
                let owner: Option<String> = c
                    .query_row(
                        "SELECT project_id FROM project_file WHERE id = ?1",
                        [&id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| sql(&e))?;
                return Err(match owner {
                    Some(_) => invalid(
                        "project_file_id",
                        "la référence appartient à un autre projet",
                    ),
                    None => not_found("project_file", &id),
                });
            }
            tracing::info!(target: "collabview_store", project_file_id = %id, "référence de fichier retirée");
            Ok(())
        })
        .await
    }
    async fn record_upload_consent(&self, id: &ProjectId) -> R<Project> {
        let ts = ts_to_sql(self.now())?;
        let id = id.as_str().to_owned();
        self.write(move |c| {
            let n = c
                .execute(
                    "UPDATE project SET upload_consent_at = COALESCE(upload_consent_at, ?1) WHERE id = ?2",
                    params![ts, id],
                )
                .map_err(|e| sql(&e))?;
            if n == 0 {
                return Err(not_found("project", &id));
            }
            tracing::info!(target: "collabview_store", project_id = %id, "accord d'envoi enregistré (ENF-PRIV-004)");
            get_project(c, &id)
        })
        .await
    }
}

#[async_trait]
impl PromptRepo for Storage {
    async fn create(&self, new: NewPrompt) -> R<(Prompt, PromptVersion)> {
        let now = self.now();
        self.write(move |c| create_prompt(c, now, &new)).await
    }
    async fn update(&self, id: &PromptId, body: String, params_schema: String) -> R<PromptVersion> {
        let now = self.now();
        let id = id.as_str().to_owned();
        self.write(move |c| update_prompt(c, now, &id, &body, &params_schema))
            .await
    }
    async fn duplicate(&self, id: &PromptId, new_title: String) -> R<(Prompt, PromptVersion)> {
        let now = self.now();
        let id = id.as_str().to_owned();
        self.write(move |c| duplicate_prompt(c, now, &id, &new_title))
            .await
    }
    async fn archive(&self, id: &PromptId) -> R<Prompt> {
        let ts = ts_to_sql(self.now())?;
        let id = id.as_str().to_owned();
        self.write(move |c| {
            let n = c
                .execute(
                    "UPDATE prompt SET archived_at = COALESCE(archived_at, ?1) WHERE id = ?2",
                    params![ts, id],
                )
                .map_err(|e| sql(&e))?;
            if n == 0 {
                return Err(not_found("prompt", &id));
            }
            tracing::info!(target: "collabview_store", prompt_id = %id, "prompt archivé");
            get_prompt(c, &id)
        })
        .await
    }
    async fn get(&self, id: &PromptId) -> R<Prompt> {
        let id = id.as_str().to_owned();
        self.read(move |c| get_prompt(c, &id)).await
    }
    async fn version(&self, id: &PromptId, version: u32) -> R<PromptVersion> {
        let id = id.as_str().to_owned();
        self.read(move |c| get_version(c, &id, version)).await
    }
    async fn versions(&self, id: &PromptId) -> R<Vec<PromptVersion>> {
        let id = id.as_str().to_owned();
        self.read(move |c| {
            let mut stmt = c
                .prepare(
                    "SELECT prompt_id, version, body, params_schema, created_at FROM prompt_version
                     WHERE prompt_id = ?1 ORDER BY version",
                )
                .map_err(|e| sql(&e))?;
            let rows = stmt.query_map([&id], version_row).map_err(|e| sql(&e))?;
            rows.map(|r| r.map_err(|e| sql(&e))?).collect()
        })
        .await
    }
    async fn list(&self, project: &ProjectId, page: PageRequest) -> R<Page<Prompt>> {
        let project = project.as_str().to_owned();
        self.read(move |c| list_prompts(c, &project, &page)).await
    }
}

#[async_trait]
impl RuntimeRepo for Storage {
    async fn insert(&self, record: RuntimeRecord) -> R<()> {
        self.write(move |c| insert_runtime(c, &record)).await
    }
    async fn save(&self, record: RuntimeRecord) -> R<()> {
        self.write(move |c| save_runtime(c, &record)).await
    }
    async fn get(&self, id: &RuntimeId) -> R<RuntimeRecord> {
        let id = id.as_str().to_owned();
        self.read(move |c| get_runtime(c, &id)).await
    }
    async fn list_for_pilot(&self, since: UtcDateTime) -> R<Vec<RuntimeRecord>> {
        self.read(move |c| list_runtimes_for_pilot(c, since)).await
    }
}

#[async_trait]
impl GuardEventRepo for Storage {
    async fn record(&self, event: GuardEvent) -> R<()> {
        self.write(move |c| record_guard_event(c, &event)).await
    }
    async fn recent(&self, limit: u32) -> R<Vec<GuardEvent>> {
        self.read(move |c| recent_guard_events(c, limit)).await
    }
}

#[async_trait]
impl PilotWriteRepo for Storage {
    async fn commit_batch(&self, batch: PilotWrite) -> R<()> {
        self.write(move |c| commit_pilot_batch(c, &batch)).await
    }
}

#[async_trait]
impl AppStateRepo for Storage {
    async fn set_closed_at(&self, at: UtcDateTime) -> R<()> {
        self.write(move |c| set_closed_at(c, at)).await
    }
    async fn take_closed_at(&self) -> R<Option<UtcDateTime>> {
        self.write(take_closed_at).await
    }
    async fn read_closed_at(&self) -> R<Option<UtcDateTime>> {
        self.read(read_closed_at).await
    }
}

#[async_trait]
impl RunRepo for Storage {
    async fn create(&self, new: NewRun) -> R<Run> {
        let now = self.now();
        self.write(move |c| create_run(c, now, &new)).await
    }
    async fn get(&self, id: &RunId) -> R<Run> {
        let id = id.as_str().to_owned();
        self.read(move |c| get_run(c, &id)).await
    }
    async fn list_by_project(&self, project: &ProjectId, page: PageRequest) -> R<Page<Run>> {
        let project = project.as_str().to_owned();
        self.read(move |c| list_runs(c, &project, &page)).await
    }
    async fn list_by_prompt_version(
        &self,
        prompt: &PromptId,
        version: u32,
        page: PageRequest,
    ) -> R<Page<Run>> {
        let prompt = prompt.as_str().to_owned();
        self.read(move |c| list_runs_by_version(c, &prompt, version, &page))
            .await
    }
    async fn list_unfinished(&self) -> R<Vec<Run>> {
        self.read(|c| list_unfinished_runs(c)).await
    }
    async fn transition(&self, id: &RunId, change: RunTransition) -> R<Run> {
        let id = id.as_str().to_owned();
        self.write(move |c| transition_run(c, &id, &change)).await
    }
    async fn record_output_progress(&self, id: &RunId, bytes_seen: u64, truncated: bool) -> R<Run> {
        let id = id.as_str().to_owned();
        self.write(move |c| record_output_progress(c, &id, bytes_seen, truncated))
            .await
    }
    async fn inputs(&self, id: &RunId) -> R<Vec<RunInput>> {
        let id = id.as_str().to_owned();
        self.read(move |c| run_inputs(c, &id)).await
    }
}

#[async_trait]
impl ArtifactRepo for Storage {
    async fn record_listed(&self, run: &RunId, items: Vec<NewArtifact>) -> R<Vec<Artifact>> {
        let now = self.now();
        let run = run.as_str().to_owned();
        self.write(move |c| record_listed_artifacts(c, now, &run, &items))
            .await
    }
    async fn update(&self, id: &ArtifactId, update: ArtifactUpdate) -> R<Artifact> {
        let id = id.as_str().to_owned();
        self.write(move |c| update_artifact(c, &id, &update)).await
    }
    async fn get(&self, id: &ArtifactId) -> R<Artifact> {
        let id = id.as_str().to_owned();
        self.read(move |c| get_artifact(c, &id)).await
    }
    async fn list_by_run(&self, run: &RunId) -> R<Vec<Artifact>> {
        let run = run.as_str().to_owned();
        self.read(move |c| list_artifacts(c, &run)).await
    }
}

#[async_trait]
impl UsageRepo for Storage {
    async fn add_manual(&self, balance_cu: f64) -> R<UsageSample> {
        let now = self.now();
        self.write(move |c| add_usage(c, now, balance_cu)).await
    }
    async fn list(&self, page: PageRequest) -> R<Page<UsageSample>> {
        self.read(move |c| list_usage(c, &page)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::as_u64;

    fn now() -> UtcDateTime {
        UtcDateTime::from_unix_timestamp(1_796_983_200).unwrap()
    }

    fn schema() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        c.pragma_update(None, "foreign_keys", "ON").unwrap();
        crate::migrate::apply(&mut c, MAIN_FILE, crate::migrate::MAIN).unwrap();
        c
    }

    #[test]
    fn partial_res_005_disk_full_is_explicit_error() {
        // Disque plein simulé : plafond de pages atteint (SQLITE_FULL).
        let mut c = schema();
        let pages: i64 = c.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        c.pragma_update(None, "max_page_count", pages).unwrap();
        let mut last = Ok(());
        for i in 0..10_000 {
            let r = create_project(
                &mut c,
                now(),
                &NewProject {
                    name: format!("P{i}"),
                    description: "x".repeat(2000),
                    sensitive: false,
                    output_dir: None,
                },
            );
            if let Err(e) = r {
                last = Err(e);
                break;
            }
        }
        let err = last.unwrap_err();
        assert_eq!(err, StoreError::DiskFull);
    }

    #[test]
    fn cursor_of_last_item_is_absent_on_last_page() {
        let page = paginate(vec![1, 2, 3], 3, |n: &i32| Ok(n.to_string())).unwrap();
        assert!(page.next.is_none());
        let page = paginate(vec![1, 2, 3, 4], 3, |n: &i32| Ok(n.to_string())).unwrap();
        assert_eq!(page.items, vec![1, 2, 3]);
        assert_eq!(page.next.as_deref(), Some("3"));
    }

    #[test]
    fn unfinished_states_are_the_non_final_states_of_the_run_machine() {
        let expected: Vec<String> = RunState::ALL
            .iter()
            .filter(|s| !s.is_final())
            .map(|s| format!("'{}'", s.as_str()))
            .collect();
        assert_eq!(UNFINISHED_STATES_SQL, expected.join(","));
        // Même liste que l'index partiel de la migration 0002.
        assert!(
            crate::migrate::MAIN[1]
                .sql
                .contains(&format!("WHERE state IN ({UNFINISHED_STATES_SQL})"))
        );
    }

    #[test]
    fn as_u64_matches_usize() {
        assert_eq!(as_u64(usize::MAX), u64::MAX);
    }
}
