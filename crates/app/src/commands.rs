//! Commandes IPC (08 §4).
//!
//! - Lot 2a : `open_external`, `pick_directory`, `reveal_artifact_dir`
//!   (EXF-IPC-005) et `notice_list` (voir [`crate::notices`]).
//! - Lot 2b-2a : `auth_status`, `auth_start_login`, `auth_cancel_login`,
//!   `auth_logout`, `auth_import_client_file`, `catalog_get`, `runtime_list`, `usage_summary`,
//!   `usage_record_balance`, `settings_get`, `settings_save`, `doctor_run`
//!   (voir [`crate::services`]).
//! - Jalon 3 : `runtime_create`, `runtime_stop`, `runtime_stop_all`,
//!   `guard_cancel_countdown`, `guard_raise_cap` (pilotage, 06).
//! - Jalon 4 : `project_*` et `prompt_*` (projets et prompts, 07) ;
//!   `data_status`, `data_recover`, `data_export`, `data_delete_all`
//!   (données locales, 03 §4 et §7, ENF-RES-006, EXF-DAT-024).
//!
//! Chaque commande lit le corps brut de la requête, le valide
//! ([`Call::input`], EXF-IPC-001), délègue à une fonction sans Tauri
//! (testée seule), et journalise début et fin avec le `request_id`
//! ([`Call`]). Les plugins `opener` et `dialog` ne sont appelés qu'ici,
//! depuis Rust (ENF-UIS-002).

use std::path::Path;
use std::sync::Arc;

use collabview_core::ErrorKind;
use tauri::ipc::Request;
use tauri::{AppHandle, Manager, Runtime, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::MAIN_WINDOW;
use crate::artifacts::{self, NoRuns, RevealArtifactDirInput};
use crate::data_views::{
    DataDeleteOutput, DataExportOutput, DataRecoverInput, DataRecoverOutput, DataStatusView,
};
use crate::directory::{self, PickDirectoryInput, PickDirectoryOutput};
use crate::error::{AppError, ErrorCode};
use crate::external::{self, OpenExternalInput, SystemOpener};
use crate::ipc::{Call, NoInput};
use crate::notices::{AppNotice, Notices};
use crate::output_hub::OutputSink;
use crate::pilot_views::{
    GuardRaiseCapInput, RuntimeCreateInput, RuntimeIdInput, RuntimeStopAllInput, StopAllView,
    UiLang, UiSetLangInput,
};
use crate::project_views::{
    ProjectDetailView, ProjectFileAddOutput, ProjectFileIdInput, ProjectIdInput, ProjectListInput,
    ProjectOutputDirOutput, ProjectPage, ProjectSaveInput, ProjectView, ProjectVolumesView,
    PromptDetailView, PromptDiffInput, PromptDiffView, PromptDuplicateInput, PromptGetInput,
    PromptIdInput, PromptListInput, PromptPage, PromptSaveInput, PromptView,
};
use crate::run_views::{
    GuardEventPage, OutputBatch, OutputSearchView, PageInput, RunDetailView, RunIdInput,
    RunListInput, RunOutputPageInput, RunOutputSearchInput, RunOutputSubscribeInput,
    RunOutputUnsubscribeInput, RunPage, RunStartInput, RunView, SubscriptionView,
};
use crate::services::AppServices;
use crate::views::{
    AuthStatus, CatalogGetInput, CatalogView, ClientImportOutput, DoctorReport, RuntimeListView,
    RuntimeView, Settings, SettingsSaveInput, UsageRecordBalanceInput, UsageSample, UsageSummary,
    UsageSummaryInput,
};

/// Commandes de l'application, dans l'ordre de `build.rs` et de
/// `generate_handler!` (test `enf_uis_002_*`).
pub const COMMANDS: &[&str] = &[
    "open_external",
    "pick_directory",
    "reveal_artifact_dir",
    "notice_list",
    "auth_status",
    "auth_start_login",
    "auth_cancel_login",
    "auth_logout",
    "auth_import_client_file",
    "catalog_get",
    "runtime_list",
    "usage_summary",
    "usage_record_balance",
    "settings_get",
    "settings_save",
    "doctor_run",
    "runtime_create",
    "runtime_stop",
    "runtime_stop_all",
    "guard_cancel_countdown",
    "guard_raise_cap",
    "ui_set_lang",
    "project_list",
    "project_get",
    "project_save",
    "project_archive",
    "project_delete",
    "project_add_file",
    "project_pick_output_dir",
    "project_remove_file",
    "prompt_list",
    "prompt_get",
    "prompt_save",
    "prompt_duplicate",
    "prompt_archive",
    "prompt_diff",
    "data_status",
    "data_recover",
    "data_export",
    "data_delete_all",
    "run_list",
    "run_get",
    "run_start",
    "run_output_page",
    "run_output_search",
    "run_output_subscribe",
    "run_output_unsubscribe",
    "guard_event_list",
];

/// État partagé des commandes.
pub struct AppState {
    /// Modes dégradés actifs (ENF-ERR-003).
    pub notices: Arc<Notices>,
    /// Services : connexion, Colab, paramètres, diagnostic.
    pub services: Arc<AppServices>,
}

/// Adaptateur du plugin `opener` : navigateur et explorateur du système.
struct TauriOpener<'a, R: Runtime>(&'a AppHandle<R>);

impl<R: Runtime> SystemOpener for TauriOpener<'_, R> {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.0
            .opener()
            .open_url(url, None::<&str>)
            .map_err(|e| e.to_string())
    }

    fn reveal_dir(&self, path: &Path) -> Result<(), String> {
        self.0
            .opener()
            .reveal_item_in_dir(path)
            .map_err(|e| e.to_string())
    }
}

/// `open_external { link: ExternalLink }` (EXF-IPC-005).
#[tauri::command]
pub async fn open_external<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<(), AppError> {
    let call = Call::begin("open_external");
    let result = call
        .input::<OpenExternalInput>(request.body())
        .and_then(|input| {
            let pending = state.services.authorize_url(call.request_id())?;
            external::open_external(
                &input,
                pending.as_deref(),
                &TauriOpener(&app),
                call.request_id(),
            )
        });
    call.finish(result)
}

/// `reveal_artifact_dir { run_id }` (EXF-IPC-005). Aucun run au jalon 2 :
/// voir [`artifacts`].
#[tauri::command]
pub async fn reveal_artifact_dir<R: Runtime>(
    app: AppHandle<R>,
    request: Request<'_>,
) -> Result<(), AppError> {
    let call = Call::begin("reveal_artifact_dir");
    let result = match call.input::<RevealArtifactDirInput>(request.body()) {
        // Résolution des chemins hors de l'exécuteur (ENF-CNC-005).
        Ok(input) => {
            let request_id = call.request_id().to_owned();
            tokio::task::spawn_blocking(move || {
                artifacts::reveal_artifact_dir(&input, &NoRuns, &TauriOpener(&app), &request_id)
            })
            .await
            .unwrap_or_else(|e| {
                tracing::error!(request_id = %call.request_id(), detail = %e, "tâche interrompue");
                Err(AppError::new(
                    ErrorCode::AppStatePoisoned,
                    ErrorKind::Fatal,
                    call.request_id(),
                )
                .with_param("detail", &e.to_string()))
            })
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `pick_directory { purpose }` (EXF-IPC-005) : sélecteur natif, dossiers
/// seulement, attendu sans bloquer l'exécuteur.
#[tauri::command]
pub async fn pick_directory<R: Runtime>(
    app: AppHandle<R>,
    request: Request<'_>,
) -> Result<PickDirectoryOutput, AppError> {
    let call = Call::begin("pick_directory");
    let result = match call.input::<PickDirectoryInput>(request.body()) {
        Ok(_purpose) => pick(&app, call.request_id()).await,
        Err(e) => Err(e),
    };
    call.finish(result)
}

async fn pick<R: Runtime>(
    app: &AppHandle<R>,
    correlation_id: &str,
) -> Result<PickDirectoryOutput, AppError> {
    let path = pick_folder_path(app, correlation_id).await?;
    directory::to_output(path, correlation_id)
}

/// Sélecteur natif de dossier ; `None` : fermé sans choix.
async fn pick_folder_path<R: Runtime>(
    app: &AppHandle<R>,
    correlation_id: &str,
) -> Result<Option<std::path::PathBuf>, AppError> {
    let failed = |detail: &str| {
        AppError::new(
            ErrorCode::DialogFailed,
            ErrorKind::Retryable,
            correlation_id,
        )
        .with_param("detail", detail)
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app.dialog().file();
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        dialog = dialog.set_parent(&window);
    }
    dialog.pick_folder(move |choice| {
        if tx.send(choice).is_err() {
            tracing::warn!("sélecteur de dossier : plus personne n'attend la réponse");
        }
    });
    let choice = rx
        .await
        .map_err(|_| failed("le sélecteur s'est fermé sans réponse"))?;
    match choice {
        None => Ok(None),
        Some(file_path) => Ok(Some(
            file_path.into_path().map_err(|e| failed(&e.to_string()))?,
        )),
    }
}

/// `notice_list` (08 §4) : modes dégradés actifs, dans l'ordre
/// d'apparition (ENF-ERR-003).
#[tauri::command]
pub async fn notice_list(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<Vec<AppNotice>, AppError> {
    let call = Call::begin("notice_list");
    let result = call
        .input::<NoInput>(request.body())
        .map(|_| state.notices.snapshot());
    call.finish(result)
}

/// `auth_status` (08 §4).
#[tauri::command]
pub async fn auth_status(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<AuthStatus, AppError> {
    let call = Call::begin("auth_status");
    let result = match call.input::<NoInput>(request.body()) {
        Ok(_) => state.services.auth_status(call.request_id()).await,
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `auth_start_login` (08 §4, décision du 2026-12-11) : rend
/// `AuthStatus` ; l'URL d'autorisation est ouverte ici, par Rust, dans le
/// navigateur du système (EXF-IPC-005, EXF-AUTH-005).
#[tauri::command]
pub async fn auth_start_login<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<AuthStatus, AppError> {
    let call = Call::begin("auth_start_login");
    let result = match call.input::<NoInput>(request.body()) {
        Ok(_) => {
            state
                .services
                .auth_start_login(&TauriOpener(&app), call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `auth_cancel_login` (08 §4).
#[tauri::command]
pub async fn auth_cancel_login(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<AuthStatus, AppError> {
    let call = Call::begin("auth_cancel_login");
    let result = match call.input::<NoInput>(request.body()) {
        Ok(_) => state.services.auth_cancel_login(call.request_id()).await,
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `auth_logout` (08 §4, EXF-AUTH-013).
#[tauri::command]
pub async fn auth_logout(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<AuthStatus, AppError> {
    let call = Call::begin("auth_logout");
    let result = match call.input::<NoInput>(request.body()) {
        Ok(_) => state.services.auth_logout(call.request_id()).await,
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `auth_import_client_file` (EXF-AUTH-008, étape 6) : sélecteur de
/// fichier **natif**, ouvert par Rust ; le fichier du client est lu par
/// Rust, son secret ne traverse jamais l'IPC (EXF-IPC-002). Seul chemin de
/// changement du client OAuth (ENF-SEC-008).
#[tauri::command]
pub async fn auth_import_client_file<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<ClientImportOutput, AppError> {
    let call = Call::begin("auth_import_client_file");
    let result = match call.input::<NoInput>(request.body()) {
        Ok(_) => import_client_file(&app, &state.services, call.request_id()).await,
        Err(e) => Err(e),
    };
    call.finish(result)
}

async fn import_client_file<R: Runtime>(
    app: &AppHandle<R>,
    services: &AppServices,
    correlation_id: &str,
) -> Result<ClientImportOutput, AppError> {
    // Coffre et services d'abord : pas de sélecteur ouvert pour rien.
    services.ensure_services(correlation_id).await?;
    let path = pick_client_file(app, correlation_id).await?;
    services
        .auth_import_client_file(path.as_deref(), correlation_id)
        .await
}

/// Sélecteur natif d'un fichier JSON ; `None` : fermé sans choix.
async fn pick_client_file<R: Runtime>(
    app: &AppHandle<R>,
    correlation_id: &str,
) -> Result<Option<std::path::PathBuf>, AppError> {
    let failed = |detail: &str| {
        AppError::new(
            ErrorCode::DialogFailed,
            ErrorKind::Retryable,
            correlation_id,
        )
        .with_param("detail", detail)
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app.dialog().file().add_filter("JSON", &["json"]);
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        dialog = dialog.set_parent(&window);
    }
    dialog.pick_file(move |choice| {
        if tx.send(choice).is_err() {
            tracing::warn!("sélecteur de fichier : plus personne n'attend la réponse");
        }
    });
    let choice = rx
        .await
        .map_err(|_| failed("le sélecteur s'est fermé sans réponse"))?;
    match choice {
        None => Ok(None),
        Some(file_path) => file_path
            .into_path()
            .map(Some)
            .map_err(|e| failed(&e.to_string())),
    }
}

/// `catalog_get { refresh }` (EXF-RTM-001, ENF-RES-001).
#[tauri::command]
pub async fn catalog_get(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<CatalogView, AppError> {
    let call = Call::begin("catalog_get");
    let result = match call.input::<CatalogGetInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .catalog_get(input.refresh, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `runtime_list { cursor, limit }` (lecture seule, ENF-RES-001 ; page
/// par identifiant, EXF-IPC-004, jalon 5).
#[tauri::command]
pub async fn runtime_list(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<RuntimeListView, AppError> {
    let call = Call::begin("runtime_list");
    let result = match call.input::<PageInput>(request.body()) {
        Ok(i) => {
            state
                .services
                .runtime_list_page(&i, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `usage_summary { day }` : consommation estimée et solde estimé depuis
/// la dernière saisie (EXF-CST-005).
#[tauri::command]
pub async fn usage_summary(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<UsageSummary, AppError> {
    let call = Call::begin("usage_summary");
    let result = match call.input::<UsageSummaryInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .usage_summary(&input.day, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `usage_record_balance { balance_cu }` : saisie historisée en base
/// (EXF-CST-005).
#[tauri::command]
pub async fn usage_record_balance(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<UsageSample, AppError> {
    let call = Call::begin("usage_record_balance");
    let result = match call.input::<UsageRecordBalanceInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .usage_record_balance(input.balance_cu, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `settings_get` (08 §4).
#[tauri::command]
pub async fn settings_get(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<Settings, AppError> {
    let call = Call::begin("settings_get");
    let result = call
        .input::<NoInput>(request.body())
        .and_then(|_| state.services.settings_get(call.request_id()));
    call.finish(result)
}

/// `settings_save` (EXF-CFG-005).
#[tauri::command]
pub async fn settings_save(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<Settings, AppError> {
    let call = Call::begin("settings_save");
    let result = match call.input::<SettingsSaveInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .settings_save(&input, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `doctor_run` (EXF-DIAG-001) : diagnostic, avec la version de la
/// webview lue par Tauri.
#[tauri::command]
pub async fn doctor_run(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<DoctorReport, AppError> {
    let call = Call::begin("doctor_run");
    let result = match call.input::<NoInput>(request.body()) {
        Ok(_) => {
            let webview = tauri::webview_version().map_err(|e| e.to_string());
            state
                .services
                .doctor_run(
                    webview.as_deref().map_err(String::as_str),
                    call.request_id(),
                )
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `runtime_create { spec_key }` (06 §2) : confirmations natives ouvertes
/// par Rust si nécessaire (ENF-SEC-008).
#[tauri::command]
pub async fn runtime_create(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<RuntimeView, AppError> {
    let call = Call::begin("runtime_create");
    let result = match call.input::<RuntimeCreateInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .runtime_create(&input.spec_key, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `runtime_stop { runtime_id }` (confirmation native pour un runtime
/// `discovered`, EXF-RTM-008).
#[tauri::command]
pub async fn runtime_stop(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<RuntimeView, AppError> {
    let call = Call::begin("runtime_stop");
    let result = match call.input::<RuntimeIdInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .runtime_stop(&input.runtime_id, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `runtime_stop_all { include_discovered }` : arrêt d'urgence
/// (EXF-CST-014).
#[tauri::command]
pub async fn runtime_stop_all(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<StopAllView, AppError> {
    let call = Call::begin("runtime_stop_all");
    let result = match call.input::<RuntimeStopAllInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .runtime_stop_all(input.include_discovered, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `guard_cancel_countdown { runtime_id }` (EXF-CST-010).
#[tauri::command]
pub async fn guard_cancel_countdown(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<RuntimeView, AppError> {
    let call = Call::begin("guard_cancel_countdown");
    let result = match call.input::<RuntimeIdInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .guard_cancel_countdown(&input.runtime_id, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `guard_raise_cap { runtime_id, new_cap_cu }` (EXF-CST-012).
#[tauri::command]
pub async fn guard_raise_cap(
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<RuntimeView, AppError> {
    let call = Call::begin("guard_raise_cap");
    let result = match call.input::<GuardRaiseCapInput>(request.body()) {
        Ok(input) => {
            state
                .services
                .guard_raise_cap(&input.runtime_id, input.new_cap_cu, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `ui_set_lang { lang }` (ENF-I18N-001) : langue choisie dans
/// l'interface, au démarrage puis à chaque changement ; les boîtes natives
/// la suivent.
#[tauri::command]
pub async fn ui_set_lang(state: State<'_, AppState>, request: Request<'_>) -> Result<(), AppError> {
    let call = Call::begin("ui_set_lang");
    let result = call
        .input::<UiSetLangInput>(request.body())
        .and_then(|input| {
            let lang = match input.lang {
                UiLang::Fr => crate::pilot_host::DialogLang::Fr,
                UiLang::En => crate::pilot_host::DialogLang::En,
            };
            state.services.ui_set_lang(lang, call.request_id())
        });
    call.finish(result)
}

/// Commande IPC qui lit son entrée puis appelle un service asynchrone.
macro_rules! service_command {
    ($(#[$doc:meta])* $name:ident, $input:ty, $output:ty, |$s:ident, $i:ident, $cid:ident| $call:expr) => {
        $(#[$doc])*
        #[tauri::command]
        pub async fn $name(
            state: State<'_, AppState>,
            request: Request<'_>,
        ) -> Result<$output, AppError> {
            let call = Call::begin(stringify!($name));
            let result = match call.input::<$input>(request.body()) {
                Ok($i) => {
                    let $s = &state.services;
                    let $cid = call.request_id();
                    $call.await
                }
                Err(e) => Err(e),
            };
            call.finish(result)
        }
    };
}

service_command!(
    /// `project_list { cursor, limit, include_archived }` (EXF-IPC-004).
    project_list,
    ProjectListInput,
    ProjectPage,
    |s, i, cid| s.project_list(&i, cid)
);
service_command!(
    /// `project_get { project_id }`.
    project_get,
    ProjectIdInput,
    ProjectDetailView,
    |s, i, cid| s.project_get(&i.project_id, cid)
);
service_command!(
    /// `project_save` (EXF-PRJ-001, 003, 004).
    project_save,
    ProjectSaveInput,
    ProjectView,
    |s, i, cid| s.project_save(&i, cid)
);
service_command!(
    /// `project_archive { project_id }` (EXF-PRJ-001).
    project_archive,
    ProjectIdInput,
    ProjectView,
    |s, i, cid| s.project_archive(&i.project_id, cid)
);
service_command!(
    /// `project_delete { project_id }` : confirmation native ouverte par
    /// Rust (EXF-PRJ-002, ENF-SEC-008).
    project_delete,
    ProjectIdInput,
    ProjectVolumesView,
    |s, i, cid| s.project_delete(&i.project_id, cid)
);
service_command!(
    /// `project_remove_file { project_id, project_file_id }` (EXF-PRJ-005).
    project_remove_file,
    ProjectFileIdInput,
    (),
    |s, i, cid| s.project_remove_file(&i.project_id, &i.project_file_id, cid)
);
service_command!(
    /// `prompt_list { project_id, cursor, limit }` (EXF-IPC-004).
    prompt_list,
    PromptListInput,
    PromptPage,
    |s, i, cid| s.prompt_list(&i, cid)
);
service_command!(
    /// `prompt_get { prompt_id, version }`.
    prompt_get,
    PromptGetInput,
    PromptDetailView,
    |s, i, cid| s.prompt_get(&i, cid)
);
service_command!(
    /// `prompt_save` : création ou nouvelle version (EXF-PRM-001).
    prompt_save,
    PromptSaveInput,
    PromptDetailView,
    |s, i, cid| s.prompt_save(&i, cid)
);
service_command!(
    /// `prompt_duplicate { prompt_id, title }` (EXF-PRM-001).
    prompt_duplicate,
    PromptDuplicateInput,
    PromptDetailView,
    |s, i, cid| s.prompt_duplicate(&i.prompt_id, &i.title, cid)
);
service_command!(
    /// `prompt_archive { prompt_id }` (EXF-PRM-001).
    prompt_archive,
    PromptIdInput,
    PromptView,
    |s, i, cid| s.prompt_archive(&i.prompt_id, cid)
);
service_command!(
    /// `prompt_diff { prompt_id, from, to }` (EXF-PRM-001).
    prompt_diff,
    PromptDiffInput,
    PromptDiffView,
    |s, i, cid| s.prompt_diff(&i, cid)
);

/// `project_add_file { project_id }` (EXF-PRJ-005) : sélecteur de fichier
/// **natif** ouvert par Rust ; la référence (chemin, taille, SHA-256) est
/// calculée par Rust, le fichier n'est jamais copié.
#[tauri::command]
pub async fn project_add_file<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<ProjectFileAddOutput, AppError> {
    let call = Call::begin("project_add_file");
    let result = match call.input::<ProjectIdInput>(request.body()) {
        Ok(input) => match state
            .services
            .pick_for_project(&input.project_id, call.request_id(), || {
                pick_input_file(&app, call.request_id())
            })
            .await
        {
            Ok(path) => {
                state
                    .services
                    .project_add_file(&input.project_id, path.as_deref(), call.request_id())
                    .await
            }
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `project_pick_output_dir { project_id }` (EXF-PRJ-003, décision du
/// 2026-12-12) : sélecteur de dossier **natif** ouvert par Rust, puis
/// enregistrement du dossier choisi ; le chemin ne transite jamais de la
/// webview vers Rust.
#[tauri::command]
pub async fn project_pick_output_dir<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<ProjectOutputDirOutput, AppError> {
    let call = Call::begin("project_pick_output_dir");
    let result = match call.input::<ProjectIdInput>(request.body()) {
        Ok(input) => match state
            .services
            .pick_for_project(&input.project_id, call.request_id(), || {
                pick_folder_path(&app, call.request_id())
            })
            .await
        {
            Ok(path) => {
                state
                    .services
                    .project_set_output_dir(&input.project_id, path.as_deref(), call.request_id())
                    .await
            }
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    };
    call.finish(result)
}

service_command!(
    /// `data_status` : intégrité, tailles, sauvegardes (EXF-DAT-025,
    /// ENF-RES-006).
    data_status,
    NoInput,
    DataStatusView,
    |s, _i, cid| s.data_status(cid)
);
service_command!(
    /// `data_recover { action }` : confirmation native ouverte par Rust
    /// (ENF-RES-006).
    data_recover,
    DataRecoverInput,
    DataRecoverOutput,
    |s, i, cid| s.data_recover(i.action, cid)
);

service_command!(
    /// `run_list { filter, cursor, limit }` (EXF-IPC-004).
    run_list,
    RunListInput,
    RunPage,
    |s, i, cid| s.run_list(&i, cid)
);
service_command!(
    /// `run_get { run_id }`.
    run_get,
    RunIdInput,
    RunDetailView,
    |s, i, cid| s.run_get(&i.run_id, cid)
);
service_command!(
    /// `run_start` (EXF-RUN-001, EXF-RUN-013) : contrôles du lancement ;
    /// moteur d'exécution au lot B (`RUNS_NOT_AVAILABLE` d'ici là).
    run_start,
    RunStartInput,
    RunView,
    |s, i, cid| s.run_launch(&i, cid)
);
service_command!(
    /// `run_output_page { run_id, from_offset, max_bytes }` (ENF-PERF-009).
    run_output_page,
    RunOutputPageInput,
    OutputBatch,
    |s, i, cid| s.run_output_page(&i, cid)
);
service_command!(
    /// `run_output_search { run_id, query, case_sensitive, cursor }`
    /// (EXF-UI-009).
    run_output_search,
    RunOutputSearchInput,
    OutputSearchView,
    |s, i, cid| s.run_output_search(&i, cid)
);
service_command!(
    /// `guard_event_list { cursor, limit }` (EXF-IPC-004).
    guard_event_list,
    PageInput,
    GuardEventPage,
    |s, i, cid| s.guard_event_list(&i, cid)
);

/// Canal Tauri d'une fenêtre, destination d'un abonnement à la sortie.
struct ChannelSink(tauri::ipc::Channel<OutputBatch>);

impl OutputSink for ChannelSink {
    fn send(&self, batch: &OutputBatch) -> Result<(), String> {
        self.0.send(batch.clone()).map_err(|e| e.to_string())
    }
}

/// `run_output_subscribe { run_id, from_offset, channel }` (08 §4) : les
/// lots arrivent par le canal de la fenêtre appelante, libéré à sa
/// fermeture (EXF-IPC-006).
#[tauri::command]
pub async fn run_output_subscribe<R: Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<SubscriptionView, AppError> {
    let call = Call::begin("run_output_subscribe");
    let result = match call.input::<RunOutputSubscribeInput>(request.body()) {
        Ok(i) => {
            let window = webview.window().label().to_owned();
            let sink = Arc::new(ChannelSink(i.channel.channel_on(webview)));
            state
                .services
                .run_output_subscribe(&i.run_id, i.from_offset, &window, sink, call.request_id())
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `run_output_unsubscribe { subscription_id }` (EXF-IPC-006).
#[tauri::command]
pub async fn run_output_unsubscribe<R: Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<(), AppError> {
    let call = Call::begin("run_output_unsubscribe");
    let window = webview.window().label().to_owned();
    let result = call
        .input::<RunOutputUnsubscribeInput>(request.body())
        .and_then(|i| {
            state
                .services
                .run_output_unsubscribe(&i.subscription_id, &window, call.request_id())
        });
    call.finish(result)
}

/// `data_export` : destination choisie dans le sélecteur natif de dossier
/// ouvert par Rust, jamais un chemin venu de l'interface (EXF-DAT-024).
#[tauri::command]
pub async fn data_export<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<DataExportOutput, AppError> {
    let call = Call::begin("data_export");
    let result = match call.input::<NoInput>(request.body()) {
        Ok(_) => {
            state
                .services
                .data_export(
                    || pick_folder_path(&app, call.request_id()),
                    call.request_id(),
                )
                .await
        }
        Err(e) => Err(e),
    };
    call.finish(result)
}

/// `data_delete_all` : confirmation native, suppression, compte rendu
/// natif, puis fermeture de l'application (EXF-DAT-024).
#[tauri::command]
pub async fn data_delete_all<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<DataDeleteOutput, AppError> {
    let call = Call::begin("data_delete_all");
    let result = match call.input::<NoInput>(request.body()) {
        Ok(_) => state.services.data_delete_all(call.request_id()).await,
        Err(e) => Err(e),
    };
    let done = result.is_ok();
    let out = call.finish(result);
    if done {
        // Plus aucune donnée : l'application se ferme (le verrou d'instance
        // est relâché à la sortie).
        app.exit(0);
    }
    out
}

/// Sélecteur natif d'un fichier d'entrée ; `None` : fermé sans choix.
async fn pick_input_file<R: Runtime>(
    app: &AppHandle<R>,
    correlation_id: &str,
) -> Result<Option<std::path::PathBuf>, AppError> {
    let failed = |detail: &str| {
        AppError::new(
            ErrorCode::DialogFailed,
            ErrorKind::Retryable,
            correlation_id,
        )
        .with_param("detail", detail)
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app.dialog().file();
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        dialog = dialog.set_parent(&window);
    }
    dialog.pick_file(move |choice| {
        if tx.send(choice).is_err() {
            tracing::warn!("sélecteur de fichier : plus personne n'attend la réponse");
        }
    });
    let choice = rx
        .await
        .map_err(|_| failed("le sélecteur s'est fermé sans réponse"))?;
    match choice {
        None => Ok(None),
        Some(file_path) => file_path
            .into_path()
            .map(Some)
            .map_err(|e| failed(&e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::services::lock_state;

    #[test]
    fn enf_err_002_poisoned_state_is_an_explicit_error_not_a_recovery() {
        let lock = Arc::new(Mutex::new(Some("https://accounts.google.com/x".to_owned())));
        assert_eq!(
            lock_state(&lock, "r").unwrap().as_deref(),
            Some("https://accounts.google.com/x")
        );
        let poisoner = Arc::clone(&lock);
        let joined = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("panique simulée pendant l'écriture");
        })
        .join();
        assert!(joined.is_err());
        let e = lock_state(&lock, "req-7").unwrap_err();
        assert_eq!(e.code, ErrorCode::AppStatePoisoned);
        assert_eq!(e.correlation_id, "req-7");
        assert_eq!(e.kind, crate::error::AppErrorKind::Fatal);
    }
}
