//! `collabview-app` : application de bureau Tauri 2, racine de composition
//! (02 §2, ADR-002).
//!
//! Lot 2a (jalon 2) : socle de l'interface.
//! - Fenêtre principale unique, créée ici sur l'interface embarquée
//!   (`WebviewUrl::App`) ; navigation hors de l'application et nouvelles
//!   fenêtres refusées ([`navigation`], ENF-UIS-004) ; CSP stricte et
//!   capabilities minimales dans `tauri.conf.json` et
//!   `capabilities/main.json` (ENF-UIS-001, 002).
//! - Commandes IPC typées et validées ([`commands`], [`ipc`], EXF-IPC-001,
//!   005), erreurs `AppError` ([`error`], 02 §4), types TypeScript générés
//!   (`ui/src/ipc/generated`, EXF-IPC-003).
//! - Modes dégradés annoncés ([`notices`], ENF-ERR-003).
//! - Instance unique, arguments d'une seconde instance ignorés
//!   ([`instance`], ENF-CNC-006, ENF-SEC-009).
//!
//! Lot 2b-2a : services ([`services`] : connexion OAuth, client Colab,
//! catalogue et runtimes en lecture seule, consommation estimée en
//! mémoire, paramètres, `doctor`) et leurs commandes IPC ([`views`]).
//!
//! Jalon 3 : pilotage des runtimes ([`services`], [`pilot_host`],
//! [`pilot_views`]) : base SQLite ouverte au démarrage, pilotage relu puis
//! réconcilié, confirmations natives (ENF-SEC-008), événements
//! `runtime://state` et `guard://alert`, fermeture avec choix et arrêt
//! borné (ENF-CNC-002, ENF-CNC-003).
//!
//! Ordre de démarrage : dossiers, dossier de données privé (ENF-SEC-005),
//! journaux, configuration ; puis Tauri (le plugin d'instance unique
//! termine une seconde instance avant toute autre action) ; enfin, dans
//! `setup`, verrou d'instance (ENF-CNC-006) et fenêtre.

#![forbid(unsafe_code)]

pub mod artifacts;
pub mod blocking;
pub mod commands;
pub mod data_views;
pub mod directory;
pub mod error;
pub mod external;
pub mod instance;
pub mod ipc;
pub mod navigation;
pub mod notices;
pub mod output_hub;
pub mod pilot_host;
pub mod pilot_views;
pub mod project_views;
pub mod run_views;
pub mod services;
pub mod startup;
pub mod views;

#[cfg(test)]
mod bindings;

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewUrl, WebviewWindowBuilder};

use collabview_engine::instance::InstanceLock;

use crate::commands::AppState;
use crate::notices::{AppNotice, NOTICE_EVENT, NoticeSink, Notices};
use crate::services::{AppServices, AuthSink, ServicesInit};
use crate::views::AuthStatus;

/// Événement de l'état de connexion (08 §4).
pub const AUTH_EVENT: &str = "auth://state";

/// Étiquette de la fenêtre principale (capability `main`).
pub const MAIN_WINDOW: &str = "main";

/// Code de sortie : erreur au démarrage.
const EXIT_ERROR: u8 = 2;

/// Verrou d'instance gardé pendant toute la vie de l'application.
struct HeldLock(#[allow(dead_code)] InstanceLock);

/// Annonces vers l'interface par l'événement `app://notice`.
struct EventSink<R: Runtime>(AppHandle<R>);

impl<R: Runtime> NoticeSink for EventSink<R> {
    fn emit(&self, notice: &AppNotice) -> Result<(), String> {
        self.0.emit(NOTICE_EVENT, notice).map_err(|e| e.to_string())
    }
}

/// État de connexion vers l'interface par l'événement `auth://state`.
struct AuthEventSink<R: Runtime>(AppHandle<R>);

impl<R: Runtime> AuthSink for AuthEventSink<R> {
    fn emit(&self, status: &AuthStatus) -> Result<(), String> {
        self.0.emit(AUTH_EVENT, status).map_err(|e| e.to_string())
    }
}

/// Événement de l'état d'un runtime (08 §4).
pub const RUNTIME_EVENT: &str = "runtime://state";

/// Événement d'alerte d'un garde-fou (08 §4).
pub const GUARD_EVENT: &str = "guard://alert";

/// `runtime://state` et `guard://alert` vers l'interface.
struct PilotEventSink<R: Runtime>(AppHandle<R>);

impl<R: Runtime> services::PilotSink for PilotEventSink<R> {
    fn runtime(&self, view: &views::RuntimeView) -> Result<(), String> {
        self.0.emit(RUNTIME_EVENT, view).map_err(|e| e.to_string())
    }
    fn alert(&self, alert: &pilot_views::GuardAlert) -> Result<(), String> {
        self.0.emit(GUARD_EVENT, alert).map_err(|e| e.to_string())
    }
}

/// Boîtes natives de Tauri (ENF-SEC-008) : ouvertes par Rust, rattachées à
/// la fenêtre principale ; la réponse arrive par un canal, sans bloquer
/// l'exécuteur.
struct TauriPresenter<R: Runtime>(AppHandle<R>);

impl<R: Runtime> TauriPresenter<R> {
    fn builder(
        &self,
        text: &pilot_host::DialogText,
        buttons: tauri_plugin_dialog::MessageDialogButtons,
    ) -> tauri_plugin_dialog::MessageDialogBuilder<R> {
        use tauri_plugin_dialog::DialogExt as _;
        let mut b = self
            .0
            .dialog()
            .message(text.message.clone())
            .title(text.title.clone())
            .kind(tauri_plugin_dialog::MessageDialogKind::Warning)
            .buttons(buttons);
        if let Some(w) = self.0.get_webview_window(MAIN_WINDOW) {
            b = b.parent(&w);
        }
        b
    }

    async fn show(
        &self,
        text: &pilot_host::DialogText,
        buttons: tauri_plugin_dialog::MessageDialogButtons,
    ) -> Result<tauri_plugin_dialog::MessageDialogResult, String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.builder(text, buttons).show_with_result(move |r| {
            if tx.send(r).is_err() {
                tracing::warn!("réponse de la boîte native sans destinataire");
            }
        });
        rx.await
            .map_err(|_| "boîte native fermée sans réponse".to_owned())
    }
}

fn button(text: &pilot_host::DialogText, i: usize) -> Result<String, String> {
    text.buttons
        .get(i)
        .cloned()
        .ok_or_else(|| format!("bouton {i} absent"))
}

#[async_trait::async_trait]
impl<R: Runtime> pilot_host::DialogPresenter for TauriPresenter<R> {
    async fn confirm(&self, text: pilot_host::DialogText) -> Result<bool, String> {
        use tauri_plugin_dialog::{MessageDialogButtons, MessageDialogResult};
        let accept = button(&text, 0)?;
        let refuse = button(&text, 1)?;
        let r = self
            .show(
                &text,
                MessageDialogButtons::OkCancelCustom(accept.clone(), refuse),
            )
            .await?;
        // Fermée sans choix : refus (jamais une acceptation supposée).
        Ok(
            matches!(r, MessageDialogResult::Custom(ref l) if *l == accept)
                || r == MessageDialogResult::Ok,
        )
    }

    async fn choose_exit(
        &self,
        text: pilot_host::DialogText,
    ) -> Result<pilot_host::ExitChoice, String> {
        use tauri_plugin_dialog::{MessageDialogButtons, MessageDialogResult};
        let stop = button(&text, 0)?;
        let leave = button(&text, 1)?;
        let cancel = button(&text, 2)?;
        let r = self
            .show(
                &text,
                MessageDialogButtons::YesNoCancelCustom(stop.clone(), leave.clone(), cancel),
            )
            .await?;
        Ok(match r {
            MessageDialogResult::Custom(l) if l == stop => pilot_host::ExitChoice::Stop,
            MessageDialogResult::Yes => pilot_host::ExitChoice::Stop,
            MessageDialogResult::Custom(l) if l == leave => pilot_host::ExitChoice::LeaveRunning,
            MessageDialogResult::No => pilot_host::ExitChoice::LeaveRunning,
            // Fermée sans choix : la fermeture est annulée (ENF-CNC-002).
            _ => pilot_host::ExitChoice::Cancel,
        })
    }

    async fn inform(&self, text: pilot_host::DialogText) -> Result<(), String> {
        let ok = button(&text, 0)?;
        self.show(
            &text,
            tauri_plugin_dialog::MessageDialogButtons::OkCustom(ok),
        )
        .await
        .map(|_| ())
    }
}

/// Lance l'application ; rend le code de sortie du processus.
pub fn run() -> ExitCode {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let boot = match startup::boot(&args) {
        Ok(b) => b,
        Err(e) => {
            // Avant les journaux : seule la sortie d'erreur est disponible.
            eprintln!("collabview-app : {e}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    let notices = Arc::new(Notices::new());
    for (level, code, params) in boot.degraded.iter().cloned() {
        if let Err(e) = notices.raise(level, code, params) {
            tracing::error!(detail = %e, "mode dégradé non enregistré");
        }
    }
    #[cfg(feature = "test-fakes")]
    if let Err(e) = notices.raise(
        notices::NoticeLevel::Warn,
        error::ErrorCode::TestBuild,
        std::collections::BTreeMap::new(),
    ) {
        tracing::error!(detail = %e, "bandeau « build de test » non enregistré");
    }
    let data_dir = boot.data_dir.clone();
    let setup_notices = Arc::clone(&notices);
    let base_dirs = directories::BaseDirs::new();
    // Boîtes natives (ENF-SEC-008) : branchées au `setup`, dans la langue du
    // système (règle de l'interface).
    let presenter = Arc::new(pilot_host::DeferredPresenter::new());
    // Avant la première transmission de la langue de l'interface
    // (`ui_set_lang`) : règle de `detectLang` sur toute la liste des
    // locales du système.
    let lang =
        pilot_host::SharedLang::new(pilot_host::DialogLang::from_tags(sys_locale::get_locales()));
    let services = AppServices::new(ServicesInit {
        config_path: boot.config_dir.join(startup::CONFIG_FILE),
        data_dir: boot.data_dir.clone(),
        home: base_dirs.as_ref().map(|b| b.home_dir().to_path_buf()),
        config: boot.config,
        env: || std::env::vars().collect(),
        backend: services::backend_for(&boot.fakes),
        clock: Arc::new(collabview_engine::clock::SystemClock::new()),
        colab_config: collabview_colab::ClientConfig::default(),
        doctor_timeout: collabview_engine::doctor::CHECK_TIMEOUT,
        local_offset_at: services::system_local_offset_at,
        config_rename: Arc::new(|from: &std::path::Path, to: &std::path::Path| {
            blocking::rename(from, to)
        }),
        notices: Arc::clone(&notices),
        pilot: Some(services::PilotInit {
            config_dir: boot.config_dir.clone(),
            data_dir: boot.data_dir.clone(),
            confirm: Arc::new(pilot_host::NativeConfirm::new(
                Arc::clone(&presenter) as Arc<dyn pilot_host::DialogPresenter>,
                lang.clone(),
            )),
            presenter: Arc::clone(&presenter) as Arc<dyn pilot_host::DialogPresenter>,
            lang,
        }),
    });
    let setup_services = Arc::clone(&services);
    let close_services = Arc::clone(&services);
    let setup_presenter = Arc::clone(&presenter);

    #[allow(unused_mut)]
    let mut context = tauri::generate_context!();
    // Artefact instrumenté : identifiant distinct (instance unique et
    // données de la webview séparées de l'application installée).
    #[cfg(feature = "test-fakes")]
    context.config_mut().identifier.push_str(".instrumented");

    let result = tauri::Builder::default()
        // En premier : une seconde instance se termine avant tout le reste.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Err(e) = instance::on_second_instance(&argv, || focus_main(app)) {
                tracing::warn!(detail = %e, "seconde instance non traitée");
            }
        }))
        // Liens : jamais d'interception des clics par le plugin (la webview
        // n'a aucune permission `opener`, ENF-UIS-002).
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            notices: Arc::clone(&notices),
            services,
        })
        .invoke_handler(tauri::generate_handler![
            commands::open_external,
            commands::pick_directory,
            commands::reveal_artifact_dir,
            commands::notice_list,
            commands::auth_status,
            commands::auth_start_login,
            commands::auth_cancel_login,
            commands::auth_logout,
            commands::auth_import_client_file,
            commands::catalog_get,
            commands::runtime_list,
            commands::usage_summary,
            commands::usage_record_balance,
            commands::settings_get,
            commands::settings_save,
            commands::doctor_run,
            commands::runtime_create,
            commands::runtime_stop,
            commands::runtime_stop_all,
            commands::guard_cancel_countdown,
            commands::guard_raise_cap,
            commands::ui_set_lang,
            commands::project_list,
            commands::project_get,
            commands::project_save,
            commands::project_archive,
            commands::project_delete,
            commands::project_add_file,
            commands::project_pick_output_dir,
            commands::project_remove_file,
            commands::prompt_list,
            commands::prompt_get,
            commands::prompt_save,
            commands::prompt_duplicate,
            commands::prompt_archive,
            commands::prompt_diff,
            commands::data_status,
            commands::data_recover,
            commands::data_export,
            commands::data_delete_all,
            commands::run_list,
            commands::run_get,
            commands::run_start,
            commands::run_output_page,
            commands::run_output_search,
            commands::run_output_subscribe,
            commands::run_output_unsubscribe,
            commands::guard_event_list,
        ])
        // Fermeture (ENF-CNC-002) : la fenêtre reste ouverte pendant le
        // choix et l'arrêt des runtimes ; l'application se termine ensuite.
        .on_window_event(move |window, event| {
            // Fenêtre détruite : ses canaux de sortie sont libérés
            // (EXF-IPC-006).
            if let tauri::WindowEvent::Destroyed = event {
                close_services.release_window_outputs(window.label());
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let services = Arc::clone(&close_services);
                let app = window.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    if services.close_request().await == services::CloseDecision::Exit {
                        app.exit(0);
                    }
                });
            }
        })
        .setup(move |app| {
            let lock = blocking::acquire_instance_lock(&data_dir).inspect_err(|e| {
                tracing::error!(error_code = e.code(), detail = %e, "verrou d'instance refusé");
            })?;
            app.manage(HeldLock(lock));
            setup_notices.attach(Arc::new(EventSink(app.handle().clone())));
            setup_services
                .attach_sink(Arc::new(AuthEventSink(app.handle().clone())))
                .map_err(|e| format!("auth://state non branché : {}", e.code.as_str()))?;
            setup_services
                .attach_pilot_sink(Arc::new(PilotEventSink(app.handle().clone())))
                .map_err(|e| format!("runtime://state non branché : {}", e.code.as_str()))?;
            setup_presenter.attach(Arc::new(TauriPresenter(app.handle().clone())))?;
            // Pilotage (jalon 3) : base ouverte, réconciliation au démarrage
            // (06 §5), en tâche de fond pour ne pas retarder la fenêtre.
            let pilot_services = Arc::clone(&setup_services);
            tauri::async_runtime::spawn(async move {
                pilot_services.start_pilot("startup").await;
                // Collectes interrompues (ENF-RES-005, revue du lot C) :
                // `.part` retirés, artefacts `downloading` passés `failed`.
                if let Err(e) = pilot_services
                    .recover_interrupted_collections("startup")
                    .await
                {
                    tracing::error!(
                        op = "artifact_recover",
                        error_code = e.code.as_str(),
                        "reprise des collectes interrompues incomplète"
                    );
                }
            });
            main_window(app.handle(), started, Arc::clone(&setup_services))?;
            Ok(())
        })
        .run(context);
    match result {
        Ok(()) => {
            tracing::info!("fermeture de l'application");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(detail = %e, "l'application n'a pas pu démarrer");
            eprintln!("collabview-app : {e}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Crée la fenêtre principale, seule fenêtre de l'application, sur
/// l'interface embarquée (EXF-AUTH-005 : aucune fenêtre vers une URL
/// externe ; ENF-UIS-004).
fn main_window<R: Runtime>(
    app: &AppHandle<R>,
    started: Instant,
    services: Arc<AppServices>,
) -> tauri::Result<()> {
    let first_load = AtomicBool::new(true);
    let url = WebviewUrl::App("index.html".into());
    WebviewWindowBuilder::new(app, MAIN_WINDOW, url)
        .title("collabview")
        .inner_size(1100.0, 760.0)
        .min_inner_size(320.0, 400.0)
        .on_navigation(navigation::allow_navigation)
        .on_new_window(|url, _features| {
            navigation::refuse_new_window(&url);
            NewWindowResponse::Deny
        })
        .on_page_load(move |_window, payload| {
            if payload.event() == PageLoadEvent::Finished
                && first_load.swap(false, Ordering::SeqCst)
            {
                // Mesure du démarrage (ENF-PERF-001, ENF-PERF-011).
                let startup_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                tracing::info!(startup_ms, "interface chargée");
                // Maintenance de la base après le premier rendu, jamais
                // avant (EXF-DAT-023, ENF-RES-006).
                let services = Arc::clone(&services);
                tauri::async_runtime::spawn(async move { services.after_first_render() });
            }
        })
        .build()?;
    Ok(())
}

/// Met la fenêtre principale au premier plan (ENF-CNC-006).
fn focus_main<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let window = app
        .get_webview_window(MAIN_WINDOW)
        .ok_or_else(|| "fenêtre principale absente".to_owned())?;
    window.unminimize().map_err(|e| e.to_string())?;
    window.show().map_err(|e| e.to_string())?;
    window.set_focus().map_err(|e| e.to_string())
}
