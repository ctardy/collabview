//! Projets et prompts dans les services (jalon 4, 07 §1 et §2) :
//! commandes `project_*` et `prompt_*` (08 §4).
//!
//! - La base est celle du pilotage, ouverte une fois ([`AppServices::store`]) ;
//!   aucune connexion à Google n'est nécessaire. Base en lecture seule :
//!   toute écriture rend `DB_READ_ONLY` (ENF-RES-005).
//! - Entrées validées ici (EXF-IPC-001) : identifiants ULID, bornes de
//!   taille, schéma des paramètres (07 §2) analysé puis validé par
//!   `collabview_core::prompt`.
//! - Suppression d'un projet (EXF-PRJ-002) : confirmation **native** qui
//!   nomme le projet et affiche les volumes (ENF-SEC-008, EXF-UI-005) ;
//!   refus → `NOT_CONFIRMED`, rien n'est supprimé. Les fichiers locaux ne
//!   sont jamais touchés.
//! - Fichiers d'entrée (EXF-PRJ-005) : référence (chemin, taille, SHA-256)
//!   calculée hors de l'exécuteur `tokio` ; jamais de copie.
//! - Journaux : identifiants, tailles et empreintes tronquées ; aucun
//!   chemin au-dessus de `DEBUG` (ENF-PRIV-005).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use collabview_core::ErrorKind;
use collabview_core::confirm::ConfirmRequest;
use collabview_core::diff::{self, DIFF_MAX_EDITS, DiffOp};
use collabview_core::prompt::{self, LaunchBlocker, ParamRule, ParamSchema, ParamSpec, ParamType};
use collabview_core::repo::{
    NewProject, NewProjectFile, NewPrompt, Page, PageRequest, Project, ProjectFile, ProjectFileId,
    ProjectId, ProjectPatch, ProjectRepo, Prompt, PromptId, PromptKind, PromptRepo, PromptVersion,
};
use collabview_engine::inputs::{Fingerprint, InputCheckError};
use serde_json::Value;

use super::{AppServices, epoch_ms};
use crate::error::{AppError, ErrorCode};
use crate::pilot_host::store_error;
use crate::project_views::{
    DiffLineView, DiffOpView, ProjectDetailView, ProjectFileAddOutput, ProjectFileView,
    ProjectListInput, ProjectOutputDirOutput, ProjectPage, ProjectSaveInput, ProjectView,
    ProjectVolumesView, PromptDetailView, PromptDiffInput, PromptDiffView, PromptGetInput,
    PromptKindView, PromptListInput, PromptPage, PromptSaveInput, PromptVersionSummary,
    PromptVersionView, PromptView,
};

/// Description d'un projet : au plus 10 000 caractères (décision du
/// 2026-12-12, EXF-IPC-001).
pub const PROJECT_DESCRIPTION_MAX: usize = 10_000;
/// Chemin du dossier de sortie : au plus 32 767 caractères (limite des
/// chemins longs de Windows).
pub const OUTPUT_DIR_MAX: usize = 32_767;
/// Schéma des paramètres : au plus 64 Kio (décision du 2026-12-12).
pub const PARAMS_SCHEMA_MAX_BYTES: usize = 64 * 1024;
/// Curseur de pagination : au plus 128 caractères (les curseurs émis en
/// font 26).
pub const CURSOR_MAX: usize = 128;

fn invalid(cid: &str, detail: &str) -> AppError {
    AppError::invalid_input(cid, detail)
}

fn project_id(raw: &str, cid: &str) -> Result<ProjectId, AppError> {
    ProjectId::parse(raw).map_err(|e| store_error(&e, cid))
}

fn prompt_id(raw: &str, cid: &str) -> Result<PromptId, AppError> {
    PromptId::parse(raw).map_err(|e| store_error(&e, cid))
}

fn page(cursor: Option<&String>, limit: u32, cid: &str) -> Result<PageRequest, AppError> {
    if cursor.is_some_and(|c| c.chars().count() > CURSOR_MAX) {
        return Err(invalid(cid, "cursor : au plus 128 caractères"));
    }
    PageRequest::new(limit, cursor.cloned()).map_err(|e| store_error(&e, cid))
}

/// Vue d'un projet.
#[must_use]
pub fn project_view(p: &Project) -> ProjectView {
    ProjectView {
        id: p.id.as_str().to_owned(),
        name: p.name.clone(),
        description: p.description.clone(),
        sensitive: p.sensitive,
        output_dir: p.output_dir.clone(),
        executor_prompt_id: p.executor_prompt_id.as_ref().map(|e| e.as_str().to_owned()),
        created_at: epoch_ms(p.created_at),
        updated_at: epoch_ms(p.updated_at),
        archived_at: p.archived_at.map(epoch_ms),
    }
}

fn file_view(f: &ProjectFile) -> ProjectFileView {
    let name = Path::new(&f.local_path).file_name().map_or_else(
        || f.local_path.clone(),
        |n| n.to_string_lossy().into_owned(),
    );
    ProjectFileView {
        id: f.id.as_str().to_owned(),
        name,
        local_path: f.local_path.clone(),
        size_bytes: f.size_bytes,
        sha256: f.sha256.clone(),
        added_at: epoch_ms(f.added_at),
    }
}

fn kind_view(k: PromptKind) -> PromptKindView {
    match k {
        PromptKind::Code => PromptKindView::Code,
        PromptKind::Text => PromptKindView::Text,
        PromptKind::Setup => PromptKindView::Setup,
    }
}

fn kind_of(k: PromptKindView) -> PromptKind {
    match k {
        PromptKindView::Code => PromptKind::Code,
        PromptKindView::Text => PromptKind::Text,
        PromptKindView::Setup => PromptKind::Setup,
    }
}

/// Code affiché pour une raison de non-lancement.
#[must_use]
pub fn blocker_code(b: LaunchBlocker) -> ErrorCode {
    match b {
        LaunchBlocker::OutputDirMissing => ErrorCode::OutputDirMissing,
        LaunchBlocker::NoExecutor => ErrorCode::NoExecutor,
        LaunchBlocker::Archived => ErrorCode::ItemArchived,
    }
}

/// Raisons de non-lancement d'un prompt (EXF-PRJ-003, EXF-PRM-004). Au
/// jalon 4, les runs n'existent pas encore (jalon 5) : `RUNS_NOT_AVAILABLE`
/// est toujours la dernière raison (décision du 2026-12-12).
#[must_use]
pub fn launch_codes(project: &Project, prompt: &Prompt) -> Vec<ErrorCode> {
    let mut out: Vec<ErrorCode> = prompt::launch_blockers(project, prompt)
        .into_iter()
        .map(blocker_code)
        .collect();
    out.push(ErrorCode::RunsNotAvailable);
    out
}

fn prompt_view(project: &Project, p: &Prompt) -> PromptView {
    PromptView {
        id: p.id.as_str().to_owned(),
        project_id: p.project_id.as_str().to_owned(),
        title: p.title.clone(),
        kind: kind_view(p.kind),
        current_version: p.current_version,
        created_at: epoch_ms(p.created_at),
        archived_at: p.archived_at.map(epoch_ms),
        launch_blockers: launch_codes(project, p),
    }
}

fn version_view(v: &PromptVersion) -> PromptVersionView {
    PromptVersionView {
        version: v.version,
        body: v.body.clone(),
        params_schema: v.params_schema.clone(),
        created_at: epoch_ms(v.created_at),
    }
}

fn volumes_view(v: collabview_core::repo::ProjectVolumes) -> ProjectVolumesView {
    ProjectVolumesView {
        prompts: v.prompts,
        prompt_versions: v.prompt_versions,
        files: v.files,
        runs: v.runs,
        artifacts: v.artifacts,
    }
}

/// Erreur d'un recontrôle en échec, jamais avec le chemin : `INPUT_CHANGED`
/// (EXF-PRJ-005) avec l'identifiant de la référence et la raison
/// (`modified`, `missing`, `unreadable`) ; `INPUT_TOO_LARGE` (EXF-COL-012)
/// avec l'identifiant, la taille et la limite.
#[must_use]
pub fn input_changed(e: &InputCheckError, file_id: &str, cid: &str) -> AppError {
    let reason = match e {
        InputCheckError::Modified => "modified",
        InputCheckError::Missing => "missing",
        InputCheckError::Unreadable(_) => "unreadable",
        InputCheckError::TooLarge {
            size_bytes,
            max_bytes,
        } => {
            return AppError::new(ErrorCode::InputTooLarge, ErrorKind::UserAction, cid)
                .with_param("project_file_id", file_id)
                .with_param("size_bytes", &size_bytes.to_string())
                .with_param("max_bytes", &max_bytes.to_string());
        }
    };
    AppError::new(ErrorCode::InputChanged, ErrorKind::UserAction, cid)
        .with_param("project_file_id", file_id)
        .with_param("reason", reason)
}

// ------------------------------------------------------------ schéma (07 §2)

fn schema_err(cid: &str, detail: &str) -> AppError {
    invalid(cid, &format!("params_schema : {detail}"))
}

fn opt_i64(o: &serde_json::Map<String, Value>, key: &str) -> Result<Option<i64>, String> {
    match o.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("{key} : entier attendu")),
    }
}

fn opt_f64(o: &serde_json::Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match o.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("{key} : nombre attendu")),
    }
}

fn opt_u32(o: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u32>, String> {
    match o.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| format!("{key} : entier positif attendu")),
    }
}

fn opt_str(o: &serde_json::Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match o.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| format!("{key} : texte attendu")),
    }
}

fn str_list(o: &serde_json::Map<String, Value>, key: &str) -> Result<Option<Vec<String>>, String> {
    match o.get(key) {
        None => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| {
                i.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{key} : textes attendus"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(format!("{key} : tableau attendu")),
    }
}

/// Un paramètre du schéma JSON (07 §2) : `type` et `description`
/// obligatoires ; seules les clés utiles à ce type sont admises.
fn param_spec(name: &str, raw: &Value) -> Result<ParamSpec, String> {
    let o = raw
        .as_object()
        .ok_or_else(|| format!("{name} : objet attendu"))?;
    let ty_text = opt_str(o, "type")?.ok_or_else(|| format!("{name} : type manquant"))?;
    let ty = ParamType::from_schema(&ty_text)
        .ok_or_else(|| format!("{name} : type inconnu {ty_text:?}"))?;
    let description =
        opt_str(o, "description")?.ok_or_else(|| format!("{name} : description manquante"))?;
    let allowed: &[&str] = match ty {
        ParamType::String | ParamType::Boolean => &["type", "description", "default"],
        ParamType::Integer | ParamType::Number => &["type", "description", "default", "min", "max"],
        ParamType::Enum => &["type", "description", "default", "values"],
        ParamType::Files => &["type", "description", "extensions", "min", "max"],
    };
    if let Some(k) = o.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!(
            "{name} : clé {k:?} non admise pour le type {ty_text}"
        ));
    }
    let at = |e: String| format!("{name}.{e}");
    let rule = match ty {
        ParamType::String => ParamRule::String {
            default: opt_str(o, "default").map_err(at)?,
        },
        ParamType::Integer => ParamRule::Integer {
            min: opt_i64(o, "min").map_err(at)?,
            max: opt_i64(o, "max").map_err(at)?,
            default: opt_i64(o, "default").map_err(at)?,
        },
        ParamType::Number => ParamRule::Number {
            min: opt_f64(o, "min").map_err(at)?,
            max: opt_f64(o, "max").map_err(at)?,
            default: opt_f64(o, "default").map_err(at)?,
        },
        ParamType::Boolean => ParamRule::Boolean {
            default: match o.get("default") {
                None => None,
                Some(v) => Some(
                    v.as_bool()
                        .ok_or_else(|| format!("{name}.default : booléen attendu"))?,
                ),
            },
        },
        ParamType::Enum => ParamRule::Enum {
            values: str_list(o, "values")
                .map_err(at)?
                .ok_or_else(|| format!("{name} : values manquant"))?,
            default: opt_str(o, "default").map_err(at)?,
        },
        ParamType::Files => ParamRule::Files {
            extensions: str_list(o, "extensions").map_err(at)?.unwrap_or_default(),
            min: opt_u32(o, "min").map_err(at)?.unwrap_or(1),
            max: opt_u32(o, "max").map_err(at)?,
        },
    };
    Ok(ParamSpec { rule, description })
}

/// Analyse et valide un schéma de paramètres (07 §2).
///
/// # Errors
/// `INVALID_INPUT` qui nomme le paramètre et la règle.
pub fn parse_schema(json: &str, cid: &str) -> Result<ParamSchema, AppError> {
    if json.len() > PARAMS_SCHEMA_MAX_BYTES {
        return Err(schema_err(cid, "au plus 64 Kio"));
    }
    let value: Value =
        serde_json::from_str(json).map_err(|e| schema_err(cid, &format!("JSON invalide ({e})")))?;
    let Value::Object(map) = value else {
        return Err(schema_err(cid, "objet JSON attendu"));
    };
    let mut params = BTreeMap::new();
    for (name, raw) in &map {
        let spec = param_spec(name, raw).map_err(|e| schema_err(cid, &e))?;
        params.insert(name.clone(), spec);
    }
    ParamSchema::new(params).map_err(|e| schema_err(cid, &e.to_string()))
}

/// Chemin absolu d'un dossier existant (bloquant).
#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
fn check_output_dir(path: &str) -> Result<(), String> {
    let p = PathBuf::from(path);
    if !p.is_absolute() {
        return Err("chemin absolu attendu".to_owned());
    }
    match std::fs::metadata(&p) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err("ce n'est pas un dossier".to_owned()),
        Err(e) => Err(format!("dossier inaccessible ({})", e.kind())),
    }
}

impl AppServices {
    /// `project_list` (EXF-IPC-004).
    ///
    /// # Errors
    /// `INVALID_INPUT` (limite, curseur), erreurs de la base.
    pub async fn project_list(
        &self,
        input: &ProjectListInput,
        cid: &str,
    ) -> Result<ProjectPage, AppError> {
        let req = page(input.cursor.as_ref(), input.limit, cid)?;
        let store = self.store(cid).await?;
        let Page { items, next } = ProjectRepo::list(&*store, req, input.include_archived)
            .await
            .map_err(|e| store_error(&e, cid))?;
        Ok(ProjectPage {
            items: items.iter().map(project_view).collect(),
            next_cursor: next,
        })
    }

    /// `project_get` : fiche et fichiers d'entrée.
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn project_get(&self, id: &str, cid: &str) -> Result<ProjectDetailView, AppError> {
        let id = project_id(id, cid)?;
        let store = self.store(cid).await?;
        let project = ProjectRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let files = store
            .list_files(&id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        Ok(ProjectDetailView {
            project: project_view(&project),
            files: files.iter().map(file_view).collect(),
        })
    }

    /// `project_save` : création ou modification (EXF-PRJ-001, 003, 004).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `PROJECT_NAME_TAKEN`, `NOT_FOUND`, erreurs de la
    /// base.
    pub async fn project_save(
        &self,
        input: &ProjectSaveInput,
        cid: &str,
    ) -> Result<ProjectView, AppError> {
        if input.description.chars().count() > PROJECT_DESCRIPTION_MAX {
            return Err(invalid(cid, "description : au plus 10 000 caractères"));
        }
        let executor = input
            .executor_prompt_id
            .as_deref()
            .map(|e| prompt_id(e, cid))
            .transpose()?;
        let store = self.store(cid).await?;
        let project = match &input.project_id {
            None => {
                if executor.is_some() {
                    return Err(invalid(
                        cid,
                        "executor_prompt_id : aucun prompt à la création d'un projet",
                    ));
                }
                ProjectRepo::create(
                    &*store,
                    NewProject {
                        name: input.name.clone(),
                        description: input.description.clone(),
                        sensitive: input.sensitive,
                        output_dir: None,
                    },
                )
                .await
            }
            Some(raw) => {
                let id = project_id(raw, cid)?;
                ProjectRepo::update(
                    &*store,
                    &id,
                    ProjectPatch {
                        name: Some(input.name.clone()),
                        description: Some(input.description.clone()),
                        sensitive: Some(input.sensitive),
                        executor_prompt_id: Some(executor),
                        ..ProjectPatch::default()
                    },
                )
                .await
            }
        }
        .map_err(|e| store_error(&e, cid))?;
        tracing::info!(
            request_id = cid,
            project_id = project.id.as_str(),
            sensitive = project.sensitive,
            output_dir_set = project.output_dir.is_some(),
            "projet enregistré"
        );
        Ok(project_view(&project))
    }

    /// Contrôle le projet **avant** d'ouvrir un sélecteur natif (`pick`) :
    /// un identifiant illisible ou inconnu n'ouvre aucune boîte
    /// (`project_add_file`, `project_pick_output_dir`).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base, erreur de `pick`.
    pub async fn pick_for_project<F, Fut>(
        &self,
        project: &str,
        cid: &str,
        pick: F,
    ) -> Result<Option<PathBuf>, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<Option<PathBuf>, AppError>>,
    {
        let id = project_id(project, cid)?;
        let store = self.store(cid).await?;
        ProjectRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        pick().await
    }

    /// `project_pick_output_dir` (EXF-PRJ-003, décision du 2026-12-12) :
    /// `path` est le choix du sélecteur natif ouvert par Rust (`None` :
    /// fermé sans choix, rien n'est modifié). Le chemin ne vient jamais de
    /// la webview ; il est tout de même recontrôlé (absolu, dossier
    /// existant, Unicode, au plus 32 767 caractères).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn project_set_output_dir(
        &self,
        project: &str,
        path: Option<&Path>,
        cid: &str,
    ) -> Result<ProjectOutputDirOutput, AppError> {
        let id = project_id(project, cid)?;
        let Some(path) = path else {
            return Ok(ProjectOutputDirOutput { project: None });
        };
        let dir = path
            .to_str()
            .ok_or_else(|| invalid(cid, "output_dir : chemin non représentable en Unicode"))?
            .to_owned();
        if dir.chars().count() > OUTPUT_DIR_MAX {
            return Err(invalid(cid, "output_dir : chemin trop long"));
        }
        let owned = dir.clone();
        tokio::task::spawn_blocking(move || check_output_dir(&owned))
            .await
            .map_err(|e| super::join_error(&e, cid))?
            .map_err(|e| invalid(cid, &format!("output_dir : {e}")))?;
        let store = self.store(cid).await?;
        let p = ProjectRepo::update(
            &*store,
            &id,
            ProjectPatch {
                output_dir: Some(Some(dir)),
                ..ProjectPatch::default()
            },
        )
        .await
        .map_err(|e| store_error(&e, cid))?;
        tracing::debug!(request_id = cid, project_id = p.id.as_str(), output_dir = ?p.output_dir, "dossier de sortie choisi");
        tracing::info!(
            request_id = cid,
            project_id = p.id.as_str(),
            "dossier de sortie enregistré"
        );
        Ok(ProjectOutputDirOutput {
            project: Some(project_view(&p)),
        })
    }

    /// `project_archive` (EXF-PRJ-001).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn project_archive(&self, id: &str, cid: &str) -> Result<ProjectView, AppError> {
        let id = project_id(id, cid)?;
        let store = self.store(cid).await?;
        let p = ProjectRepo::archive(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        Ok(project_view(&p))
    }

    /// `project_delete` (EXF-PRJ-002) : confirmation native qui nomme le
    /// projet, affiche les volumes et rappelle que les fichiers locaux
    /// restent ; puis suppression en base.
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `NOT_CONFIRMED` (refus : rien n'est
    /// supprimé), `CONFIRM_UNAVAILABLE`, erreurs de la base.
    pub async fn project_delete(
        &self,
        id: &str,
        cid: &str,
    ) -> Result<ProjectVolumesView, AppError> {
        let id = project_id(id, cid)?;
        let confirm = self.confirm_port(cid)?;
        let store = self.store(cid).await?;
        let project = ProjectRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let v = store
            .deletion_volumes(&id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let req = ConfirmRequest {
            message_key: "confirm.project_delete".to_owned(),
            params: vec![
                ("name".to_owned(), project.name.clone()),
                ("prompts".to_owned(), v.prompts.to_string()),
                ("prompt_versions".to_owned(), v.prompt_versions.to_string()),
                ("files".to_owned(), v.files.to_string()),
                ("runs".to_owned(), v.runs.to_string()),
                ("artifacts".to_owned(), v.artifacts.to_string()),
            ],
        };
        let accepted = confirm.confirm(req).await.map_err(|e| {
            AppError::new(ErrorCode::ConfirmUnavailable, ErrorKind::Fatal, cid)
                .with_param("detail", &e.to_string())
        })?;
        if !accepted {
            tracing::info!(
                request_id = cid,
                project_id = id.as_str(),
                "suppression de projet refusée"
            );
            return Err(AppError::new(
                ErrorCode::NotConfirmed,
                ErrorKind::UserAction,
                cid,
            ));
        }
        let deleted = store.delete(&id).await.map_err(|e| store_error(&e, cid))?;
        tracing::info!(
            request_id = cid,
            project_id = id.as_str(),
            prompts = deleted.prompts,
            runs = deleted.runs,
            files = deleted.files,
            "projet supprimé ; fichiers locaux intacts"
        );
        // Sorties des runs supprimés : purgées dans `outputs.sqlite3` en
        // tâche de fond, depuis la file écrite dans la même transaction
        // (EXF-DAT-028) ; un échec laisse la file, reprise au démarrage.
        if deleted.runs > 0 {
            let queue = std::sync::Arc::clone(&store);
            let request_id = cid.to_owned();
            tokio::spawn(async move {
                match queue.process_purge_queue().await {
                    Ok(n) => {
                        tracing::info!(request_id, op = "output_purge", runs = n, "sorties purgées")
                    }
                    Err(e) => {
                        tracing::warn!(request_id, op = "output_purge", error = %e, "purge des sorties reportée au prochain démarrage")
                    }
                }
            });
        }
        Ok(volumes_view(deleted))
    }

    /// `project_add_file` (EXF-PRJ-005) : `path` est le choix du sélecteur
    /// natif (`None` : fermé sans choix). Taille et SHA-256 calculés hors
    /// de l'exécuteur ; le fichier n'est jamais copié.
    ///
    /// # Errors
    /// `INVALID_INPUT` (fichier illisible, chemin non Unicode), `NOT_FOUND`,
    /// `DB_CONSTRAINT` (déjà référencé), erreurs de la base.
    pub async fn project_add_file(
        &self,
        project: &str,
        path: Option<&Path>,
        cid: &str,
    ) -> Result<ProjectFileAddOutput, AppError> {
        let id = project_id(project, cid)?;
        let Some(path) = path else {
            return Ok(ProjectFileAddOutput { file: None });
        };
        let local_path = path
            .to_str()
            .ok_or_else(|| invalid(cid, "chemin non représentable en Unicode"))?
            .to_owned();
        let owned = path.to_owned();
        let fp = tokio::task::spawn_blocking(move || crate::blocking::fingerprint(&owned))
            .await
            .map_err(|e| super::join_error(&e, cid))?
            .map_err(|e| invalid(cid, &format!("fichier illisible ({})", e.kind())))?;
        let store = self.store(cid).await?;
        let file = store
            .add_file(
                &id,
                NewProjectFile {
                    local_path,
                    size_bytes: fp.size_bytes,
                    sha256: fp.sha256,
                },
            )
            .await
            .map_err(|e| store_error(&e, cid))?;
        tracing::debug!(request_id = cid, project_file_id = file.id.as_str(), local_path = %file.local_path, "fichier d'entrée référencé");
        tracing::info!(
            request_id = cid,
            project_file_id = file.id.as_str(),
            size_bytes = file.size_bytes,
            sha256 = file.sha256.get(..12).unwrap_or(""),
            "fichier d'entrée référencé"
        );
        Ok(ProjectFileAddOutput {
            file: Some(file_view(&file)),
        })
    }

    /// `project_remove_file` : retire la référence `id` du projet
    /// `project` (une référence d'un autre projet → `INVALID_INPUT`) ; le
    /// fichier local n'est jamais touché.
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn project_remove_file(
        &self,
        project: &str,
        id: &str,
        cid: &str,
    ) -> Result<(), AppError> {
        let project = project_id(project, cid)?;
        let id = ProjectFileId::parse(id).map_err(|e| store_error(&e, cid))?;
        let store = self.store(cid).await?;
        store
            .remove_file(&project, &id)
            .await
            .map_err(|e| store_error(&e, cid))
    }

    /// Recontrôle des fichiers d'entrée d'un projet avant un run
    /// (EXF-PRJ-005) : premier écart → `INPUT_CHANGED`, fichier au-delà de
    /// `runs.max_input_file_gib` → `INPUT_TOO_LARGE` (EXF-COL-012, sans
    /// lecture). Appelé par le
    /// lancement d'un run (jalon 5).
    ///
    /// # Errors
    /// `INPUT_CHANGED`, `INPUT_TOO_LARGE`, `INVALID_INPUT`, `NOT_FOUND`,
    /// configuration invalide, erreurs de la base.
    pub async fn check_input_files(&self, project: &str, cid: &str) -> Result<(), AppError> {
        let id = project_id(project, cid)?;
        let max_bytes = collabview_engine::inputs::max_input_bytes(
            self.valid_config(cid)?.config.runs.max_input_file_gib,
        );
        let store = self.store(cid).await?;
        let files = store
            .list_files(&id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        for f in files {
            let path = PathBuf::from(&f.local_path);
            let expected = Fingerprint {
                size_bytes: f.size_bytes,
                sha256: f.sha256.clone(),
            };
            let checked = tokio::task::spawn_blocking(move || {
                crate::blocking::verify(&path, &expected, max_bytes)
            })
            .await
            .map_err(|e| super::join_error(&e, cid))?;
            if let Err(e) = checked {
                tracing::warn!(request_id = cid, project_file_id = f.id.as_str(), detail = %e, "fichier d'entrée refusé : lancement bloqué");
                return Err(input_changed(&e, f.id.as_str(), cid));
            }
        }
        Ok(())
    }

    /// `prompt_list` (EXF-IPC-004), avec les raisons de non-lancement.
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn prompt_list(
        &self,
        input: &PromptListInput,
        cid: &str,
    ) -> Result<PromptPage, AppError> {
        let id = project_id(&input.project_id, cid)?;
        let req = page(input.cursor.as_ref(), input.limit, cid)?;
        let store = self.store(cid).await?;
        let project = ProjectRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let Page { items, next } = PromptRepo::list(&*store, &id, req)
            .await
            .map_err(|e| store_error(&e, cid))?;
        Ok(PromptPage {
            items: items.iter().map(|p| prompt_view(&project, p)).collect(),
            next_cursor: next,
        })
    }

    async fn prompt_detail(
        &self,
        id: &PromptId,
        version: Option<u32>,
        cid: &str,
    ) -> Result<PromptDetailView, AppError> {
        let store = self.store(cid).await?;
        let p = PromptRepo::get(&*store, id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let project = ProjectRepo::get(&*store, &p.project_id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let versions = store.versions(id).await.map_err(|e| store_error(&e, cid))?;
        let wanted = version.unwrap_or(p.current_version);
        let shown = versions
            .iter()
            .find(|v| v.version == wanted)
            .ok_or_else(|| {
                AppError::new(ErrorCode::NotFound, ErrorKind::UserAction, cid)
                    .with_param("detail", &format!("version {wanted} introuvable"))
            })?;
        Ok(PromptDetailView {
            prompt: prompt_view(&project, &p),
            version: version_view(shown),
            versions: versions
                .iter()
                .map(|v| PromptVersionSummary {
                    version: v.version,
                    created_at: epoch_ms(v.created_at),
                })
                .collect(),
        })
    }

    /// `prompt_get` : prompt, version demandée (la dernière par défaut) et
    /// liste des versions.
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn prompt_get(
        &self,
        input: &PromptGetInput,
        cid: &str,
    ) -> Result<PromptDetailView, AppError> {
        let id = prompt_id(&input.prompt_id, cid)?;
        self.prompt_detail(&id, input.version, cid).await
    }

    /// `prompt_save` : création (version 1) ou nouvelle version `n+1`
    /// (EXF-PRM-001, EXF-DAT-003). Le schéma est validé et le corps ne
    /// référence que des paramètres du schéma (EXF-PRM-002, décision du
    /// 2026-12-12 : refus dès l'enregistrement).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `PROMPT_TITLE_TAKEN`,
    /// erreurs de la base.
    pub async fn prompt_save(
        &self,
        input: &PromptSaveInput,
        cid: &str,
    ) -> Result<PromptDetailView, AppError> {
        let schema = parse_schema(&input.params_schema, cid)?;
        // Fins de ligne enregistrées en LF (07 §2, décision du 2026-12-12).
        let body = prompt::normalize_line_endings(&input.body);
        let unknown = prompt::unknown_placeholders(&body, &schema);
        if !unknown.is_empty() {
            return Err(invalid(
                cid,
                &format!(
                    "body : paramètres absents du schéma : {}",
                    unknown.join(", ")
                ),
            ));
        }
        // Un `{{nom}}` d'un prompt Python s'utilise comme une valeur, jamais
        // dans un littéral (EXF-PRM-003, décision du 2026-12-12).
        // Et le prompt est lu en UTF-8 : aucune déclaration d'encodage PEP
        // 263 autre qu'UTF-8 (EXF-PRM-003, décision du 2026-12-12).
        let placed = |kind: PromptKind| {
            prompt::check_python_encoding(kind, &body).map_err(|e| {
                tracing::warn!(
                    request_id = cid,
                    encoding = e.encoding.as_str(),
                    line = e.line,
                    "déclaration d'encodage refusée : version refusée"
                );
                invalid(cid, &format!("body : {e}"))
            })?;
            prompt::check_python_placements(kind, &body).map_err(|e| {
                tracing::warn!(
                    request_id = cid,
                    param = e.name.as_str(),
                    line = e.line,
                    "paramètre mal placé : version refusée"
                );
                invalid(cid, &format!("body : {e}"))
            })
        };
        let store = self.store(cid).await?;
        let id = match &input.prompt_id {
            None => {
                let (Some(project), Some(title), Some(kind)) =
                    (&input.project_id, &input.title, input.kind)
                else {
                    return Err(invalid(
                        cid,
                        "création : project_id, title et kind sont requis",
                    ));
                };
                placed(kind_of(kind))?;
                let project = project_id(project, cid)?;
                let (p, _) = PromptRepo::create(
                    &*store,
                    NewPrompt {
                        project_id: project,
                        title: title.clone(),
                        kind: kind_of(kind),
                        body: body.clone(),
                        params_schema: input.params_schema.clone(),
                    },
                )
                .await
                .map_err(|e| store_error(&e, cid))?;
                p.id
            }
            Some(raw) => {
                if input.project_id.is_some() || input.title.is_some() || input.kind.is_some() {
                    return Err(invalid(
                        cid,
                        "nouvelle version : project_id, title et kind doivent être null",
                    ));
                }
                let id = prompt_id(raw, cid)?;
                let current = PromptRepo::get(&*store, &id)
                    .await
                    .map_err(|e| store_error(&e, cid))?;
                placed(current.kind)?;
                PromptRepo::update(&*store, &id, body.clone(), input.params_schema.clone())
                    .await
                    .map_err(|e| store_error(&e, cid))?;
                id
            }
        };
        tracing::info!(
            request_id = cid,
            prompt_id = id.as_str(),
            "prompt enregistré"
        );
        self.prompt_detail(&id, None, cid).await
    }

    /// `prompt_duplicate` : nouveau prompt, version 1, copie de la dernière
    /// version (EXF-PRM-001).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `PROMPT_TITLE_TAKEN`, erreurs de la base.
    pub async fn prompt_duplicate(
        &self,
        source: &str,
        title: &str,
        cid: &str,
    ) -> Result<PromptDetailView, AppError> {
        let id = prompt_id(source, cid)?;
        let store = self.store(cid).await?;
        let (p, _) = store
            .duplicate(&id, title.to_owned())
            .await
            .map_err(|e| store_error(&e, cid))?;
        self.prompt_detail(&p.id, None, cid).await
    }

    /// `prompt_archive` (EXF-PRM-001).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn prompt_archive(&self, id: &str, cid: &str) -> Result<PromptView, AppError> {
        let id = prompt_id(id, cid)?;
        let store = self.store(cid).await?;
        let p = PromptRepo::archive(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let project = ProjectRepo::get(&*store, &p.project_id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        Ok(prompt_view(&project, &p))
    }

    /// `prompt_diff` : comparaison ligne à ligne de deux versions
    /// (EXF-PRM-001).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `DIFF_TOO_LARGE`, `APP_STATE_POISONED`
    /// (calcul interrompu), erreurs de la base.
    pub async fn prompt_diff(
        &self,
        input: &PromptDiffInput,
        cid: &str,
    ) -> Result<PromptDiffView, AppError> {
        let id = prompt_id(&input.prompt_id, cid)?;
        let store = self.store(cid).await?;
        let from = store
            .version(&id, input.from)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let to = store
            .version(&id, input.to)
            .await
            .map_err(|e| store_error(&e, cid))?;
        // Calcul borné mais coûteux (jusqu'à ~60 ms et 64 Mio) : hors de
        // l'exécuteur `tokio` (ENF-CNC-005).
        let lines = tokio::task::spawn_blocking(move || {
            diff::diff_lines(&from.body, &to.body, DIFF_MAX_EDITS)
        })
        .await
        .map_err(|e| super::join_error(&e, cid))?
        .map_err(|e| {
            AppError::new(ErrorCode::DiffTooLarge, ErrorKind::UserAction, cid)
                .with_param("max", &e.max.to_string())
        })?;
        Ok(PromptDiffView {
            from: input.from,
            to: input.to,
            lines: lines
                .into_iter()
                .map(|l| DiffLineView {
                    op: match l.op {
                        DiffOp::Same => DiffOpView::Same,
                        DiffOp::Added => DiffOpView::Added,
                        DiffOp::Removed => DiffOpView::Removed,
                    },
                    text: l.text,
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXF-COL-012 (partie application) : un dépassement de
    /// `runs.max_input_file_gib` devient `INPUT_TOO_LARGE`, avec
    /// l'identifiant de la référence, la taille et la limite, jamais le
    /// chemin. Le refus avant toute requête au runtime est prouvé au
    /// lancement (lot B).
    #[test]
    fn partial_col_012_too_large_input_is_input_too_large() {
        let max = collabview_engine::inputs::max_input_bytes(4);
        let e = input_changed(
            &InputCheckError::TooLarge {
                size_bytes: max + 1,
                max_bytes: max,
            },
            "01kc0000000000000000000003",
            "r",
        );
        assert_eq!(e.code, ErrorCode::InputTooLarge);
        assert_eq!(e.kind, ErrorKind::UserAction.into());
        assert_eq!(e.params["project_file_id"], "01kc0000000000000000000003");
        assert_eq!(e.params["size_bytes"], "4294967297");
        assert_eq!(e.params["max_bytes"], "4294967296");
        assert!(!e.params.contains_key("reason"));
    }
}
