//! Pilotage branché dans l'application (jalon 3) : composition et
//! commandes IPC, côté Rust, avec une **vraie** base SQLite dans un dossier
//! temporaire et les faux de `collabview-testkit` (faux Colab, faux OAuth,
//! faux coffre, horloge simulée). Jamais le vrai Google ni le vrai Colab ;
//! rien d'écrit hors du dossier temporaire (ENF-TST-004) : base, journal
//! et `installation-id` sont dans les dossiers injectés.
//!
//! Les boîtes natives (ENF-SEC-008, ENF-CNC-002) sont une doublure
//! ([`Dialogs`]) qui garde le texte demandé et rend la réponse programmée.
//! Un test qui ne prouve que la part Rust d'un critère d'écran est nommé
//! `partial_*` (12 §2).

#![cfg(feature = "test-fakes")]
// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use collabview_app::error::ErrorCode;
use collabview_app::external::SystemOpener;
use collabview_app::notices::Notices;
use collabview_app::pilot_host::{
    DialogLang, DialogPresenter, DialogText, ExitChoice, NativeConfirm, SharedLang,
};
use collabview_app::pilot_views::{GuardAlert, SpecKeyInput, StopOutcomeView};
use collabview_app::services::{
    AdapterError, Adapters, AppServices, AuthSink, Backend, CloseDecision, PilotInit, PilotSink,
    ServicesInit,
};
use collabview_app::views::{AuthStateView, AuthStatus, RuntimeView};
use collabview_auth::OAuthEndpoints;
use collabview_colab::{ClientConfig, ColabEndpoint, RetryPolicy};
use collabview_core::state::RuntimeState;
use collabview_engine::config::{self, ConfigEdit};
use collabview_engine::metrics;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{FakeColab, Fault, Route, test_epoch};
use collabview_testkit::oauth::{FAKE_CLIENT_ID, FAKE_CLIENT_SECRET, FakeOAuth};
use collabview_testkit::vault::FakeVault;

/// Boîtes natives simulées : texte demandé, réponses programmées.
#[derive(Default)]
struct Dialogs {
    confirms: Mutex<VecDeque<bool>>,
    exit: Mutex<Option<ExitChoice>>,
    asked: Mutex<Vec<DialogText>>,
    informed: Mutex<Vec<DialogText>>,
    /// Réfuteur : boîte de fermeture tenue ouverte jusqu'au signal.
    exit_hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// Retient le rappel du coût horaire (« laisser tourner ») : la sortie
    /// est alors décidée, la base pas encore fermée.
    inform_hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// Retient la **prochaine** confirmation (une seule fois) jusqu'au
    /// signal : boîte tenue ouverte.
    confirm_hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl Dialogs {
    fn answer(&self, accept: bool) {
        self.confirms.lock().unwrap().push_back(accept);
    }
    fn asked(&self) -> Vec<DialogText> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl DialogPresenter for Dialogs {
    async fn confirm(&self, text: DialogText) -> Result<bool, String> {
        self.asked.lock().unwrap().push(text);
        let hold = self.confirm_hold.lock().unwrap().take();
        if let Some(h) = hold {
            h.notified().await;
        }
        self.confirms
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| "aucune réponse programmée".to_owned())
    }
    async fn choose_exit(&self, text: DialogText) -> Result<ExitChoice, String> {
        self.asked.lock().unwrap().push(text);
        let hold = self.exit_hold.lock().unwrap().clone();
        if let Some(h) = hold {
            h.notified().await;
        }
        self.exit
            .lock()
            .unwrap()
            .ok_or_else(|| "boîte de fermeture indisponible".to_owned())
    }
    async fn inform(&self, text: DialogText) -> Result<(), String> {
        self.informed.lock().unwrap().push(text);
        let hold = self.inform_hold.lock().unwrap().clone();
        if let Some(h) = hold {
            h.notified().await;
        }
        Ok(())
    }
}

/// `runtime://state` et `guard://alert` capturés.
#[derive(Default)]
struct Events {
    runtimes: Mutex<Vec<RuntimeView>>,
    alerts: Mutex<Vec<GuardAlert>>,
}

impl PilotSink for Events {
    fn runtime(&self, view: &RuntimeView) -> Result<(), String> {
        self.runtimes.lock().unwrap().push(view.clone());
        Ok(())
    }
    fn alert(&self, alert: &GuardAlert) -> Result<(), String> {
        self.alerts.lock().unwrap().push(alert.clone());
        Ok(())
    }
}

#[derive(Default)]
struct AuthEvents(Mutex<Vec<AuthStatus>>);

impl AuthSink for AuthEvents {
    fn emit(&self, status: &AuthStatus) -> Result<(), String> {
        self.0.lock().unwrap().push(status.clone());
        Ok(())
    }
}

#[derive(Default)]
struct Browser(Mutex<Vec<String>>);

impl SystemOpener for Browser {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(())
    }
    fn reveal_dir(&self, _path: &Path) -> Result<(), String> {
        Err("hors sujet".to_owned())
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

/// Ce que fait le navigateur : autorisation, puis redirection vers
/// l'écoute de bouclage.
async fn browse(url: &str) {
    let first = http().get(url).send().await.unwrap();
    assert_eq!(first.status().as_u16(), 302);
    let location = first.headers()[reqwest::header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        http()
            .get(&location)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
}

/// Un poste : faux Google, faux Colab, coffre, dossiers temporaires. Les
/// « lancements » successifs de l'application partagent ces dossiers.
struct World {
    colab: FakeColab,
    oauth: FakeOAuth,
    vault: Arc<FakeVault>,
    clock: SimClock,
    dir: tempfile::TempDir,
    /// Tentatives par appel (ENF-COL-001) ; 1 par défaut (aucune relance).
    max_attempts: u32,
}

/// Un lancement de l'application.
struct App {
    svc: Arc<AppServices>,
    notices: Arc<Notices>,
    dialogs: Arc<Dialogs>,
    events: Arc<Events>,
}

impl World {
    async fn new() -> Self {
        let clock = SimClock::new(test_epoch());
        let colab = FakeColab::start(clock.clone()).await;
        colab.accept_fake_oauth_tokens();
        let oauth = FakeOAuth::start().await;
        let vault = Arc::new(FakeVault::default());
        vault.insert(collabview_auth::CLIENT_SECRET_KEY, FAKE_CLIENT_SECRET);
        let dir = tempfile::tempdir().unwrap();
        let w = Self {
            colab,
            oauth,
            vault,
            clock,
            dir,
            max_attempts: 1,
        };
        std::fs::create_dir_all(w.config_dir()).unwrap();
        std::fs::create_dir_all(w.data_dir()).unwrap();
        let path = w.config_dir().join("config.toml");
        std::fs::write(&path, config::DEFAULT_CONFIG_TOML).unwrap();
        config::save_edits(
            &path,
            &[ConfigEdit::ClientId(FAKE_CLIENT_ID.to_owned())],
            Vec::new(),
        )
        .unwrap();
        w
    }

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config")
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn installation(&self) -> String {
        std::fs::read_to_string(self.config_dir().join("installation-id")).unwrap()
    }

    fn backend(&self) -> Backend {
        let vault = Arc::clone(&self.vault);
        let oauth = self.oauth.base_url();
        let colab = self.colab.base_url();
        Backend::Live(Box::new(move || {
            Ok(Adapters {
                vault: vault.clone(),
                oauth: OAuthEndpoints::loopback(&oauth)
                    .map_err(|e| AdapterError::Setup(e.to_string()))?,
                colab: ColabEndpoint::loopback(&colab)
                    .map_err(|e| AdapterError::Setup(e.to_string()))?,
            })
        }))
    }

    /// Lancement : services, base ouverte, pilotage démarré si connecté.
    async fn launch(&self) -> App {
        let notices = Arc::new(Notices::new());
        let dialogs = Arc::new(Dialogs::default());
        let events = Arc::new(Events::default());
        let lang = SharedLang::new(DialogLang::Fr);
        let path = self.config_dir().join("config.toml");
        let svc = AppServices::new(ServicesInit {
            config: config::load(&path, Vec::new()),
            config_path: path,
            data_dir: self.data_dir(),
            home: None,
            env: Vec::new,
            backend: self.backend(),
            clock: Arc::new(self.clock.clone()),
            colab_config: ClientConfig {
                retry: RetryPolicy {
                    base: Duration::from_millis(1),
                    cap: Duration::from_millis(1),
                    max_attempts: self.max_attempts,
                    deadline: Duration::from_secs(5),
                },
                ..ClientConfig::default()
            },
            doctor_timeout: Duration::from_secs(10),
            local_offset_at: |_| Ok(time::UtcOffset::UTC),
            config_rename: Arc::new(|from: &Path, to: &Path| std::fs::rename(from, to)),
            notices: Arc::clone(&notices),
            pilot: Some(PilotInit {
                config_dir: self.config_dir(),
                data_dir: self.data_dir(),
                confirm: Arc::new(NativeConfirm::new(
                    Arc::clone(&dialogs) as Arc<dyn DialogPresenter>,
                    lang.clone(),
                )),
                presenter: Arc::clone(&dialogs) as Arc<dyn DialogPresenter>,
                lang,
            }),
        });
        svc.attach_pilot_sink(events.clone()).unwrap();
        svc.start_pilot("startup").await;
        App {
            svc,
            notices,
            dialogs,
            events,
        }
    }

    /// Lancement puis connexion complète ; le pilotage démarre.
    async fn launch_connected(&self) -> App {
        let app = self.launch_connected_without_pilot().await;
        app.wait("pilotage démarré", |a| a.svc.pilot_snapshot().is_some())
            .await;
        app
    }

    /// Lancement puis connexion complète, sans attendre le pilotage (il ne
    /// démarre pas si la base est inutilisable).
    async fn launch_connected_without_pilot(&self) -> App {
        let app = self.launch().await;
        let auth = Arc::new(AuthEvents::default());
        app.svc.attach_sink(auth.clone()).unwrap();
        let browser = Browser::default();
        app.svc.auth_start_login(&browser, "r").await.unwrap();
        let url = browser.0.lock().unwrap().last().cloned().unwrap();
        browse(&url).await;
        app.wait("connecté", |_| {
            auth.0
                .lock()
                .unwrap()
                .iter()
                .any(|s| s.state == AuthStateView::Connected)
        })
        .await;
        app
    }
}

impl App {
    async fn wait(&self, what: &str, pred: impl Fn(&Self) -> bool) {
        for _ in 0..1000 {
            if pred(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "délai dépassé : {what}\n{:#?}\n{:#?}",
            self.svc.pilot_snapshot(),
            self.notices.snapshot()
        );
    }

    fn state_of(&self, id: &str) -> Option<RuntimeState> {
        self.svc.pilot_snapshot().and_then(|s| {
            s.runtimes
                .iter()
                .find(|r| r.record.id.as_str() == id)
                .map(|r| r.record.state)
        })
    }

    fn notice(&self, code: ErrorCode) -> bool {
        self.notices.snapshot().iter().any(|n| n.code == code)
    }

    async fn ready(&self, accelerator: &str) -> String {
        let v = self
            .svc
            .runtime_create(&key(accelerator), "r")
            .await
            .unwrap();
        let id = v.id.clone();
        self.wait("ready", |a| a.state_of(&id) == Some(RuntimeState::Ready))
            .await;
        id
    }
}

fn key(accelerator: &str) -> SpecKeyInput {
    let (variant, shape) = match accelerator {
        "NONE" => ("VARIANT_CPU", "SHAPE_STANDARD"),
        "A100" => ("VARIANT_GPU", "SHAPE_HIGHMEM"),
        "V5E1" => ("VARIANT_TPU", "SHAPE_STANDARD"),
        _ => ("VARIANT_GPU", "SHAPE_STANDARD"),
    };
    SpecKeyInput {
        variant: variant.to_owned(),
        accelerator: accelerator.to_owned(),
        shape: shape.to_owned(),
    }
}

// --- Composition ---

/// EXF-RTM-002 et EXF-DAT-008, par l'application : l'identifiant
/// d'installation est créé dans le dossier de configuration injecté ;
/// l'enregistrement `requested` est en base avant le `POST` ; le runtime
/// porte le préfixe `cv-<installation>-` ; son état est publié par
/// `runtime://state` et lu par `runtime_list`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_rtm_002_app_creates_through_the_store_with_the_installation_prefix() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let installation = world.installation();
    assert_eq!(installation.len(), 8);
    let id = app.ready("T4").await;
    assert!(id.starts_with(&format!("cv-{installation}-")), "{id}");
    assert_eq!(world.colab.requests_for(Route::CreateRuntime).len(), 1);
    // Base relue par un autre lancement : la ligne existe.
    let list = app.svc.runtime_list("r").await.unwrap();
    let item = list.items.iter().find(|i| i.id == id).unwrap();
    let pilot = item.pilot.as_ref().unwrap();
    assert_eq!(
        (pilot.state.as_str(), pilot.origin.as_str()),
        ("ready", "app")
    );
    assert!(!item.minimum, "coût compté depuis la demande (06 §3)");
    assert!(list.pilot.is_some() && list.pilot_error.is_none());
    let events = app.events.runtimes.lock().unwrap().clone();
    assert!(
        events
            .iter()
            .any(|v| v.id == id && v.pilot.as_ref().is_some_and(|p| p.state == "ready")),
        "runtime://state ready non émis : {events:?}"
    );
    // Aucun fichier hors des dossiers injectés.
    assert!(world.data_dir().join("collabview.sqlite3").exists());
}

/// EXF-RTM-005 (ENF-SEC-008) : un type cher exige une confirmation native
/// dont le texte vient des catalogues (clé `confirm.*`, paramètres
/// remplacés) ; refus → aucun `POST`, `NOT_CONFIRMED` ; acceptation → un
/// `POST`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_rtm_005_native_confirmation_text_refusal_no_post_acceptance_one_post() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    app.dialogs.answer(false);
    let e = app
        .svc
        .runtime_create(&key("A100"), "r1")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfirmed);
    assert_eq!(e.correlation_id, "r1");
    assert!(world.colab.requests_for(Route::CreateRuntime).is_empty());
    let asked = app.dialogs.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].message.contains("A100"), "{:?}", asked[0]);
    assert!(
        asked[0].message.contains("8.16"),
        "taux affiché : {:?}",
        asked[0]
    );
    assert!(
        asked[0].message.contains("10"),
        "plafond de session : {:?}",
        asked[0]
    );
    assert!(
        !asked[0].message.contains('{'),
        "paramètre non remplacé : {:?}",
        asked[0]
    );
    app.dialogs.answer(true);
    app.svc.runtime_create(&key("A100"), "r2").await.unwrap();
    // Le `POST` part de l'acteur, après l'enregistrement `requested`.
    app.wait("POST de création", |_| {
        world.colab.requests_for(Route::CreateRuntime).len() == 1
    })
    .await;
}

/// EXF-RTM-007 par l'IPC : le refus porte le code `MAX_RUNTIMES` de la
/// spécification, sans `POST`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_rtm_007_second_creation_is_max_runtimes_through_the_ipc() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    app.ready("T4").await;
    // Refus de réutiliser : création demandée.
    let e = app.svc.runtime_create(&key("NONE"), "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::MaxRuntimes);
    assert_eq!(world.colab.requests_for(Route::CreateRuntime).len(), 1);
}

/// EXF-IPC-001 : identifiants et plafonds hors règle → `INVALID_INPUT`,
/// sans action.
#[tokio::test(flavor = "multi_thread")]
async fn exf_ipc_001_pilot_command_inputs_out_of_rules_are_invalid_input() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    for bad in ["", "RT-1", "x".repeat(80).as_str(), "-a"] {
        let e = app.svc.runtime_stop(bad, "r").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput, "{bad:?}");
    }
    for cap in [f64::NAN, f64::INFINITY, -1.0, 0.0] {
        let e = app
            .svc
            .guard_raise_cap("cv-abcd1234-x", cap, "r")
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput, "{cap}");
    }
    let mut k = key("T4");
    k.accelerator = "T4; DROP".to_owned();
    let e = app.svc.runtime_create(&k, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
    let e = app.svc.runtime_stop("rt-inconnu", "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::RuntimeUnknown);
    assert!(world.colab.requests_for(Route::CreateRuntime).is_empty());
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
}

// --- Arrêt d'urgence ---

/// EXF-CST-014 (part Rust) : trois runtimes `app` → trois `delete` en
/// moins de 2 s, résultat par runtime ; un `discovered` est proposé ensuite
/// sans être arrêté.
#[tokio::test(flavor = "multi_thread")]
async fn partial_cst_014_emergency_stop_deletes_three_app_runtimes_under_two_seconds() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let inst = world.installation();
    let ids: Vec<String> = (0..3)
        .map(|i| format!("cv-{inst}-01hzzzzzzzzzzzzzzzzzzzzzz{i}"))
        .collect();
    for id in &ids {
        world.colab.add_runtime(id);
    }
    world.colab.add_runtime("autre-notebook");
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("reclassés app", |a| {
        ids.iter()
            .all(|id| a.state_of(id) == Some(RuntimeState::Ready))
    })
    .await;
    let started = Instant::now();
    let report = app.svc.runtime_stop_all(false, "r").await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let deleted = world.colab.requests_for(Route::DeleteRuntime);
    assert_eq!(deleted.len(), 3, "{deleted:?}");
    assert_eq!(report.results.len(), 3);
    assert!(
        report
            .results
            .iter()
            .all(|r| r.outcome == StopOutcomeView::Stopped),
        "{report:?}"
    );
    assert_eq!(report.discovered, vec!["autre-notebook".to_owned()]);
    assert!(report.store_error.is_none());
    assert!(
        app.dialogs.asked().is_empty(),
        "aucune confirmation (EXF-CST-014)"
    );
}

/// EXF-CST-014 puis EXF-RTM-008 : `include_discovered` arrête le
/// `discovered` après sa confirmation native ; refus → il reste proposé,
/// aucun `delete`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_rtm_008_include_discovered_asks_each_native_confirmation() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    world.colab.add_runtime("autre-notebook");
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("discovered", |a| a.state_of("autre-notebook").is_some())
        .await;
    app.wait("bandeau discovered", |a| {
        a.notice(ErrorCode::RuntimeDiscovered)
    })
    .await;
    app.dialogs.answer(false);
    let report = app.svc.runtime_stop_all(true, "r").await.unwrap();
    assert_eq!(report.results.len(), 1);
    assert_eq!(report.results[0].outcome, StopOutcomeView::Failed);
    assert_eq!(
        report.results[0].error.as_ref().unwrap().code,
        ErrorCode::NotConfirmed
    );
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
    assert!(app.dialogs.asked()[0].message.contains("autre-notebook"));
    // Refus de l'utilisateur : il n'est plus proposé dans ce rapport (le
    // choix est fait) ; seul un échec le reproposerait.
    assert!(report.discovered.is_empty(), "{report:?}");
    // Boîte indisponible (aucune réponse) : échec, le runtime reste proposé.
    let report = app.svc.runtime_stop_all(true, "r").await.unwrap();
    assert_eq!(report.results[0].outcome, StopOutcomeView::Failed);
    assert_ne!(
        report.results[0].error.as_ref().unwrap().code,
        ErrorCode::NotConfirmed
    );
    assert_eq!(report.discovered, vec!["autre-notebook".to_owned()]);
    app.dialogs.answer(true);
    let report = app.svc.runtime_stop_all(true, "r").await.unwrap();
    assert_eq!(report.results[0].outcome, StopOutcomeView::Stopping);
    app.wait("delete du discovered", |_| {
        !world.colab.requests_for(Route::DeleteRuntime).is_empty()
    })
    .await;
}

/// 06 §2 (exception de l'arrêt d'urgence) : base verrouillée par un autre
/// processus → les `delete` partent quand même et `store_error` est rendu
/// par `runtime_stop_all`, avec le bandeau `STORE_WRITE_FAILED`.
#[tokio::test(flavor = "multi_thread")]
async fn emergency_stop_with_a_locked_store_still_deletes_and_reports_store_error() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = app.ready("T4").await;
    let raw = rusqlite::Connection::open(world.data_dir().join("collabview.sqlite3")).unwrap();
    raw.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let report = app.svc.runtime_stop_all(false, "r").await.unwrap();
    let deleted = world.colab.requests_for(Route::DeleteRuntime);
    assert_eq!(deleted.len(), 1, "{id}");
    let err = report.store_error.expect("store_error attendu");
    assert_eq!(err.code, ErrorCode::DbLocked);
    app.wait("bandeau d'écriture", |a| {
        a.notice(ErrorCode::StoreWriteFailed)
    })
    .await;
    raw.execute_batch("ROLLBACK").unwrap();
}

// --- Base ---

/// Premier lancement : runtime `T4` prêt, fermeture « laisser tourner »
/// (heure de fermeture écrite, base fermée), puis fichier de la base passé
/// en lecture seule. Rend l'identifiant du runtime et les permissions
/// d'origine.
async fn leave_running_then_read_only(world: &World) -> (String, std::fs::Permissions) {
    let id = {
        let app = world.launch_connected().await;
        let id = app.ready("T4").await;
        *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::LeaveRunning);
        assert_eq!(app.svc.close_request().await, CloseDecision::Exit);
        id
    };
    let main = world.data_dir().join("collabview.sqlite3");
    let original = std::fs::metadata(&main).unwrap().permissions();
    let mut perms = original.clone();
    perms.set_readonly(true);
    std::fs::set_permissions(&main, perms).unwrap();
    (id, original)
}

fn closed_at_in_file(world: &World) -> Option<String> {
    let raw = rusqlite::Connection::open_with_flags(
        world.data_dir().join("collabview.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    raw.query_row("SELECT closed_at FROM app_state WHERE id = 1", [], |r| {
        r.get(0)
    })
    .unwrap()
}

/// ENF-RES-005 et 06 §2 (décision du 2026-12-12) : base en lecture seule →
/// pilotage démarré en mode dégradé explicite (bandeau `DB_READ_ONLY`) ;
/// création refusée avec ce code, sans confirmation ni `POST` ; l'arrêt
/// d'urgence supprime quand même le runtime et rend l'erreur dans
/// `store_error`.
#[tokio::test(flavor = "multi_thread")]
async fn read_only_store_emergency_stop_deletes_and_creation_is_refused_without_post() {
    let world = World::new().await;
    let (id, original) = leave_running_then_read_only(&world).await;
    let app = world.launch_connected().await;
    assert!(
        app.notice(ErrorCode::DbReadOnly),
        "{:?}",
        app.notices.snapshot()
    );
    app.wait("runtime relu", |a| a.state_of(&id).is_some())
        .await;
    // Type cher (confirmation native d'ordinaire) : refusé avant toute
    // confirmation.
    let e = app.svc.runtime_create(&key("A100"), "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::DbReadOnly, "{e:?}");
    assert!(app.dialogs.asked().is_empty(), "aucune confirmation");
    assert_eq!(
        world.colab.requests_for(Route::CreateRuntime).len(),
        1,
        "seul le POST du premier lancement"
    );
    let report = app.svc.runtime_stop_all(false, "r").await.unwrap();
    assert_eq!(report.results.len(), 1, "{report:?}");
    assert_eq!(report.results[0].runtime_id, id);
    assert_eq!(
        report.store_error.as_ref().map(|e| e.code),
        Some(ErrorCode::DbReadOnly),
        "{report:?}"
    );
    app.wait("delete parti", |_| {
        world.colab.requests_for(Route::DeleteRuntime).len() == 1
    })
    .await;
    std::fs::set_permissions(world.data_dir().join("collabview.sqlite3"), original).unwrap();
}

/// 03 §4 (décision du 2026-12-12) : en lecture seule, l'heure de fermeture
/// est lue sans être effacée ; le coût de la fermeture est affiché et
/// `closed_at` reste intact dans le fichier.
#[tokio::test(flavor = "multi_thread")]
async fn read_only_start_shows_closure_cost_and_keeps_closed_at() {
    let world = World::new().await;
    let (id, original) = leave_running_then_read_only(&world).await;
    let before = closed_at_in_file(&world);
    assert!(before.is_some(), "heure de fermeture écrite à la sortie");
    world.clock.advance(Duration::from_secs(2 * 3600));
    let app = world.launch_connected().await;
    // La réconciliation lit Colab ; ses écritures sont refusées (lecture
    // seule), explicitement.
    let e = app.svc.pilot_reconcile("r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::DbReadOnly, "{e:?}");
    app.wait("coût de fermeture", |a| a.notice(ErrorCode::ClosureCost))
        .await;
    let list = app.svc.runtime_list("r").await.unwrap();
    let item = list.items.iter().find(|i| i.id == id).unwrap();
    let closure = item.pilot.as_ref().unwrap().closure.clone().unwrap();
    assert_eq!(closure.duration_s, 2 * 3600);
    assert_eq!(closed_at_in_file(&world), before, "closed_at intact");
    std::fs::set_permissions(world.data_dir().join("collabview.sqlite3"), original).unwrap();
}

/// Sortie : la base est fermée explicitement après `record_exit` ; plus
/// aucune commande du pilotage ne la touche (`DB_CLOSED`).
#[tokio::test(flavor = "multi_thread")]
async fn exit_closes_the_store_after_recording_the_exit_time() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    assert_eq!(app.svc.close_request().await, CloseDecision::Exit);
    // Base fermée : point de contrôle fait, aucun journal WAL restant
    // (vérifié avant toute autre ouverture du fichier).
    assert!(
        !world.data_dir().join("collabview.sqlite3-wal").exists(),
        "journal WAL restant : base non fermée"
    );
    assert!(closed_at_in_file(&world).is_some());
    let e = app.svc.runtime_create(&key("T4"), "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PilotStopped, "{e:?}");
}

/// Sortie décidée (« laisser tourner », rappel encore affiché) : l'arrêt
/// d'urgence ne relance pas de pilotage et rend `PILOT_STOPPED` ; après la
/// sortie, pas davantage (décision du 2026-12-12).
#[tokio::test(flavor = "multi_thread")]
async fn stop_all_once_the_exit_is_decided_starts_no_pilot() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    app.ready("T4").await;
    let hold = Arc::new(tokio::sync::Notify::new());
    *app.dialogs.inform_hold.lock().unwrap() = Some(Arc::clone(&hold));
    *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::LeaveRunning);
    let svc = Arc::clone(&app.svc);
    let closing = tokio::spawn(async move { svc.close_request().await });
    app.wait("rappel affiché", |a| {
        !a.dialogs.informed.lock().unwrap().is_empty()
    })
    .await;
    let e = app.svc.runtime_stop_all(false, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PilotStopped, "{e:?}");
    hold.notify_one();
    assert_eq!(closing.await.unwrap(), CloseDecision::Exit);
    let e = app.svc.runtime_stop_all(false, "r2").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PilotStopped, "{e:?}");
    assert!(
        app.svc.pilot_snapshot().is_none(),
        "pilotage relancé après la sortie"
    );
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
}

/// ENF-RES-006 : base corrompue → aucune recréation, bandeau
/// `DB_CORRUPT` ; les commandes du pilotage rendent l'erreur de la base ;
/// `runtime_list` reste servi, avec la raison (`pilot_error`).
#[tokio::test(flavor = "multi_thread")]
async fn corrupt_store_disables_the_pilot_explicitly_and_keeps_the_file() {
    let world = World::new().await;
    let main = world.data_dir().join("collabview.sqlite3");
    std::fs::write(&main, b"ceci n'est pas une base SQLite, pas du tout").unwrap();
    let before = std::fs::read(&main).unwrap();
    let app = world.launch_connected_without_pilot().await;
    assert!(
        app.notice(ErrorCode::DbCorrupt),
        "{:?}",
        app.notices.snapshot()
    );
    let e = app.svc.runtime_create(&key("T4"), "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::DbCorrupt);
    assert_eq!(e.correlation_id, "r");
    let list = app.svc.runtime_list("r2").await.unwrap();
    assert!(list.pilot.is_none());
    assert_eq!(list.pilot_error.unwrap().code, ErrorCode::DbCorrupt);
    assert_eq!(std::fs::read(&main).unwrap(), before, "fichier inchangé");
}

// --- Fermeture ---

/// ENF-CNC-002 (part Rust) : runtime `app` actif → choix demandé ;
/// « annuler » → la fenêtre reste, rien n'est arrêté.
#[tokio::test(flavor = "multi_thread")]
async fn partial_cnc_002_close_with_active_runtime_asks_and_cancel_keeps_everything() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = app.ready("T4").await;
    *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::Cancel);
    assert_eq!(app.svc.close_request().await, CloseDecision::Keep);
    assert_eq!(app.dialogs.asked().len(), 1);
    assert!(app.dialogs.asked()[0].message.contains('1'));
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
    assert_eq!(app.state_of(&id), Some(RuntimeState::Ready));
    // Boîte indisponible : aucun choix par défaut, la fenêtre reste.
    *app.dialogs.exit.lock().unwrap() = None;
    assert_eq!(app.svc.close_request().await, CloseDecision::Keep);
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
}

/// ENF-CNC-003 : « arrêter » → `delete` dans le budget, puis heure de
/// fermeture enregistrée ; au lancement suivant, le runtime est `stopped`
/// et aucun coût de fermeture n'est annoncé.
#[tokio::test(flavor = "multi_thread")]
async fn enf_cnc_003_close_and_stop_deletes_records_exit_and_next_launch_sees_stopped() {
    let world = World::new().await;
    let id = {
        let app = world.launch_connected().await;
        let id = app.ready("T4").await;
        *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::Stop);
        let started = Instant::now();
        assert_eq!(app.svc.close_request().await, CloseDecision::Exit);
        assert!(started.elapsed() < Duration::from_secs(22));
        assert_eq!(world.colab.requests_for(Route::DeleteRuntime).len(), 1);
        id
    };
    let next = world.launch().await;
    next.svc.start_pilot("r").await;
    // L'acteur publie son premier état après son démarrage.
    next.wait("runtime relu stopped", |a| {
        a.state_of(&id) == Some(RuntimeState::Stopped)
    })
    .await;
    assert!(!next.notice(ErrorCode::ClosureCost));
}

/// EXF-RTM-030 et EXF-RTM-031 : « laisser tourner » → rappel du coût
/// horaire ; 3 h plus tard, le lancement suivant rend dans `runtime_list`
/// la durée de la fermeture et 3 h × taux, avec le bandeau `CLOSURE_COST`
/// (l'affichage de cette vue est prouvé par `partial_rtm_031_*` de
/// `ui/src/screens/pilot.test.ts`).
#[tokio::test(flavor = "multi_thread")]
async fn exf_rtm_031_leave_running_reminds_hourly_cost_then_three_hours_times_rate() {
    let world = World::new().await;
    let id = {
        let app = world.launch_connected().await;
        let id = app.ready("T4").await;
        *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::LeaveRunning);
        assert_eq!(app.svc.close_request().await, CloseDecision::Exit);
        let informed = app.dialogs.informed.lock().unwrap().clone();
        assert_eq!(informed.len(), 1);
        assert!(informed[0].message.contains("1.24"), "{:?}", informed[0]);
        assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
        id
    };
    world.clock.advance(Duration::from_secs(3 * 3600));
    let next = world.launch().await;
    next.wait("pilotage relancé", |a| a.svc.pilot_snapshot().is_some())
        .await;
    next.svc.pilot_reconcile("r").await.unwrap();
    next.wait("coût de fermeture", |a| a.notice(ErrorCode::ClosureCost))
        .await;
    let list = next.svc.runtime_list("r").await.unwrap();
    let item = list.items.iter().find(|i| i.id == id).unwrap();
    let closure = item.pilot.as_ref().unwrap().closure.clone().unwrap();
    assert_eq!(closure.duration_s, 3 * 3600);
    let cu = closure.cu.unwrap();
    assert!((cu - 3.0 * 1.24).abs() < 1e-6, "{cu}");
}

/// Un lancement sans fermeture propre (processus tué) : aucun coût de
/// fermeture n'est inventé (06 §3, « arrêt brutal »).
#[tokio::test(flavor = "multi_thread")]
async fn after_a_crash_no_closure_cost_is_invented() {
    let world = World::new().await;
    {
        let app = world.launch_connected().await;
        app.ready("T4").await;
        // Pas de `close_request` : arrêt brutal.
    }
    world.clock.advance(Duration::from_secs(3600));
    let next = world.launch().await;
    next.wait("pilotage relancé", |a| a.svc.pilot_snapshot().is_some())
        .await;
    next.svc.pilot_reconcile("r").await.unwrap();
    next.svc.pilot_tick("r").await.unwrap();
    assert!(!next.notice(ErrorCode::ClosureCost));
}

// --- Garde-fous ---

/// EXF-CST-016 par l'application : déconnexion → garde-fous aveugles,
/// bandeau `GUARDS_BLIND` et `guard://alert` `guards_blind`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_cst_016_logout_makes_guards_blind_with_banner_and_alert() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    app.ready("T4").await;
    app.svc.auth_logout("r").await.unwrap();
    app.svc.pilot_tick("r").await.unwrap();
    app.wait("bandeau garde-fous aveugles", |a| {
        a.notice(ErrorCode::GuardsBlind)
    })
    .await;
    app.wait("alerte guards_blind", |a| {
        a.events
            .alerts
            .lock()
            .unwrap()
            .iter()
            .any(|x| x.kind == "guards_blind")
    })
    .await;
}

/// EXF-CST-010 par l'IPC : compte à rebours d'inactivité publié dans la vue
/// du runtime, annulable par `guard_cancel_countdown`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_cst_010_idle_countdown_is_visible_and_cancellable_through_the_ipc() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = app.ready("T4").await;
    world.clock.advance(Duration::from_secs(30 * 60 + 1));
    app.svc.pilot_tick("r").await.unwrap();
    let list = app.svc.runtime_list("r").await.unwrap();
    let cd = list
        .items
        .iter()
        .find(|i| i.id == id)
        .and_then(|i| i.pilot.as_ref())
        .and_then(|p| p.countdown.clone())
        .expect("compte à rebours visible");
    assert_eq!(cd.reason, "idle");
    assert!(cd.remaining_s > 0 && cd.remaining_s <= 60, "{cd:?}");
    app.wait("alerte countdown_started", |a| {
        a.events
            .alerts
            .lock()
            .unwrap()
            .iter()
            .any(|x| x.kind == "countdown_started" && x.runtime_id.as_deref() == Some(id.as_str()))
    })
    .await;
    let v = app.svc.guard_cancel_countdown(&id, "r").await.unwrap();
    assert!(v.pilot.unwrap().countdown.is_none());
    let e = app.svc.guard_cancel_countdown(&id, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NoCountdown);
}

// --- Réfuteur (revue du lot « pilotage branché », 2026-12-12) ---

/// Réfuteur, argent : une fois la fermeture engagée (choix « arrêter »),
/// aucune création ne doit partir : elle ne serait jamais supprimée
/// (la fermeture a déjà fait son `StopAll`). Plafond porté à 2 runtimes
/// pour que l'admission ne la refuse pas par `MAX_RUNTIMES`.
#[tokio::test(flavor = "multi_thread")]
async fn refuteur_no_creation_once_the_exit_is_under_way() {
    let world = World::new().await;
    let path = world.config_dir().join("config.toml");
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("max_app_runtimes = 1"));
    std::fs::write(
        &path,
        raw.replace("max_app_runtimes = 1", "max_app_runtimes = 2"),
    )
    .unwrap();
    let app = world.launch_connected().await;
    app.ready("T4").await;
    let hold = Arc::new(tokio::sync::Notify::new());
    *app.dialogs.exit_hold.lock().unwrap() = Some(Arc::clone(&hold));
    *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::Stop);
    let svc = Arc::clone(&app.svc);
    let closing = tokio::spawn(async move { svc.close_request().await });
    app.wait("boîte de fermeture ouverte", |a| {
        a.dialogs.asked().len() == 1
    })
    .await;
    app.dialogs.answer(true);
    app.dialogs.answer(true);
    let created = app.svc.runtime_create(&key("NONE"), "r").await;
    hold.notify_one();
    assert_eq!(closing.await.unwrap(), CloseDecision::Exit);
    assert!(
        created.is_err(),
        "création acceptée pendant la fermeture : {created:?}"
    );
    assert_eq!(
        world.colab.requests_for(Route::CreateRuntime).len(),
        1,
        "un POST parti pendant la fermeture"
    );
}

/// Réfuteur, lecture seule : `runtime_create` d'un type dont un runtime
/// `app` est prêt ouvre la confirmation de réutilisation (EXF-RTM-006)
/// avant le refus `DB_READ_ONLY` ; 06 §2 exige le refus « avant toute
/// confirmation ».
#[tokio::test(flavor = "multi_thread")]
async fn refuteur_read_only_reuse_confirmation_is_not_shown() {
    let world = World::new().await;
    let (id, original) = leave_running_then_read_only(&world).await;
    let app = world.launch_connected().await;
    app.wait("runtime relu", |a| {
        a.state_of(&id) == Some(RuntimeState::Ready)
    })
    .await;
    let e = app.svc.runtime_create(&key("T4"), "r").await.unwrap_err();
    std::fs::set_permissions(world.data_dir().join("collabview.sqlite3"), original).unwrap();
    assert!(
        app.dialogs.asked().is_empty(),
        "confirmation affichée en lecture seule : {:?}",
        app.dialogs.asked()
    );
    assert_eq!(e.code, ErrorCode::DbReadOnly, "{e:?}");
}

/// Réfuteur, lecture seule : l'arrêt utilisateur d'un runtime `app` rend
/// un succès (état `stopping`) alors qu'aucun `delete` ne part (06 §2 :
/// action abandonnée). Fail-fast : l'utilisateur doit l'apprendre
/// (`DB_READ_ONLY`), pas voir « arrêt en cours » indéfiniment.
#[tokio::test(flavor = "multi_thread")]
async fn refuteur_read_only_user_stop_is_not_a_silent_success() {
    let world = World::new().await;
    let (id, original) = leave_running_then_read_only(&world).await;
    let app = world.launch_connected().await;
    app.wait("runtime relu", |a| a.state_of(&id).is_some())
        .await;
    let r = app.svc.runtime_stop(&id, "r").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let deletes = world.colab.requests_for(Route::DeleteRuntime).len();
    std::fs::set_permissions(world.data_dir().join("collabview.sqlite3"), original).unwrap();
    assert_eq!(deletes, 0);
    let e = r.expect_err("arrêt accepté sans delete");
    assert_eq!(e.code, ErrorCode::DbReadOnly, "{e:?}");
}

/// Réfuteur, lecture seule : arrêt d'urgence avec `include_discovered` :
/// une confirmation native ne doit pas être affichée pour une action qui ne
/// partira pas (06 §2 : seules les suppressions forcées partent).
#[tokio::test(flavor = "multi_thread")]
async fn refuteur_read_only_discovered_confirmation_matches_an_actual_delete() {
    let world = World::new().await;
    let (_id, original) = leave_running_then_read_only(&world).await;
    let app = world.launch_connected().await;
    world.colab.add_runtime("autre-notebook");
    // Lecture seule : la réconciliation lit Colab, ses écritures sont refusées.
    let reconciled = app.svc.pilot_reconcile("r").await;
    assert!(reconciled.is_err());
    app.wait("discovered", |a| a.state_of("autre-notebook").is_some())
        .await;
    app.dialogs.answer(true);
    let report = app.svc.runtime_stop_all(true, "r").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let deleted: Vec<String> = world
        .colab
        .requests_for(Route::DeleteRuntime)
        .iter()
        .map(|r| format!("{r:?}"))
        .collect();
    std::fs::set_permissions(world.data_dir().join("collabview.sqlite3"), original).unwrap();
    let asked = !app.dialogs.asked().is_empty();
    let discovered_deleted = deleted.iter().any(|d| d.contains("autre-notebook"));
    assert_eq!(
        asked, discovered_deleted,
        "confirmation affichée = {asked}, delete du discovered parti = {discovered_deleted} ; {report:?}"
    );
}

/// Réfuteur (mutation survivante) : après « annuler », une nouvelle
/// demande de fermeture est de nouveau traitée (sinon l'application ne se
/// ferme plus jamais).
#[tokio::test(flavor = "multi_thread")]
async fn refuteur_close_after_cancel_is_handled_again() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    app.ready("T4").await;
    *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::Cancel);
    assert_eq!(app.svc.close_request().await, CloseDecision::Keep);
    *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::Stop);
    assert_eq!(app.svc.close_request().await, CloseDecision::Exit);
    assert_eq!(app.dialogs.asked().len(), 2);
    assert_eq!(world.colab.requests_for(Route::DeleteRuntime).len(), 1);
}

/// Réfuteur (mutation survivante) : une création en cours (`starting`)
/// compte comme runtime actif à la fermeture : le choix est demandé.
#[tokio::test(flavor = "multi_thread")]
async fn refuteur_close_during_a_creation_still_asks() {
    let world = World::new().await;
    world.colab.set_creation_polls(1_000);
    let app = world.launch_connected().await;
    let v = app.svc.runtime_create(&key("T4"), "r").await.unwrap();
    let id = v.id.clone();
    app.wait("création en cours", |a| {
        matches!(
            a.state_of(&id),
            Some(RuntimeState::Requested | RuntimeState::Starting)
        )
    })
    .await;
    *app.dialogs.exit.lock().unwrap() = Some(ExitChoice::Cancel);
    assert_eq!(app.svc.close_request().await, CloseDecision::Keep);
    assert_eq!(app.dialogs.asked().len(), 1, "choix non demandé");
}

/// ENF-I18N-001 (décision du 2026-12-12) : les boîtes natives suivent la
/// langue choisie dans l'interface, transmise par `ui_set_lang`.
#[tokio::test(flavor = "multi_thread")]
async fn enf_i18n_001_native_dialogs_follow_the_language_sent_by_the_ui() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    app.dialogs.answer(false);
    app.svc
        .runtime_create(&key("A100"), "r1")
        .await
        .unwrap_err();
    app.svc.ui_set_lang(DialogLang::En, "r2").unwrap();
    app.dialogs.answer(false);
    app.svc
        .runtime_create(&key("A100"), "r3")
        .await
        .unwrap_err();
    let asked = app.dialogs.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].buttons[0], "Confirmer");
    assert_eq!(asked[1].buttons[0], "Confirm", "{:?}", asked[1]);
}

// --- ENF-RES-011 et ENF-RES-012 (faux Colab HTTP, vrais adaptateurs) -------

/// Heure au format du paramètre `next_attempt` (RFC 3339, UTC).
fn rfc3339(at: time::UtcDateTime) -> String {
    time::OffsetDateTime::from(at)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

impl App {
    /// Première réconciliation, demandée (celle du démarrage a pu partir
    /// avant la connexion ; la suivante n'est qu'à 60 s).
    async fn first_reconcile(&self) {
        self.svc.pilot_reconcile("r").await.unwrap();
        assert!(self.svc.pilot_snapshot().unwrap().first_reconcile_done);
    }

    fn notice_params(&self, code: ErrorCode) -> Option<std::collections::BTreeMap<String, String>> {
        self.notices
            .snapshot()
            .into_iter()
            .find(|n| n.code == code)
            .map(|n| n.params)
    }
}

/// ENF-RES-011, horloge simulée, par l'application : `runtimes.list` en 429
/// permanent → chaque réconciliation rend `COLAB_RATE_LIMITED` après
/// **toutes** les relances (3 tentatives), avec l'heure de la prochaine
/// tentative possible (`next_attempt`), aussi dans un bandeau ; la période
/// passe de 60 s à 120, 240, 480 puis 600 s ; au retour de Colab, bandeau
/// retiré et période de 60 s.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_011_permanent_429_after_retries_gives_rate_limited_with_next_attempt_and_banner() {
    use collabview_core::ports::Clock as _;
    let mut world = World::new().await;
    world.max_attempts = 3;
    let app = world.launch_connected().await;
    app.first_reconcile().await;
    assert_eq!(
        app.svc.pilot_snapshot().unwrap().reconcile_period,
        Duration::from_secs(60)
    );
    let before = world.colab.requests_for(Route::ListRuntimes).len();
    world.colab.inject(
        Route::ListRuntimes,
        Fault::Status {
            http: 429,
            status: "RESOURCE_EXHAUSTED",
            retry_after: None,
        },
        5 * 3,
    );
    let mut periods = vec![];
    for i in 0..5 {
        let e = app.svc.pilot_reconcile("r").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::ColabRateLimited, "{e:?}");
        assert_eq!(
            world.colab.requests_for(Route::ListRuntimes).len(),
            before + 3 * (i + 1),
            "toutes les relances"
        );
        let period = app.svc.pilot_snapshot().unwrap().reconcile_period;
        let next = rfc3339(world.clock.now() + period);
        assert_eq!(e.params.get("next_attempt"), Some(&next), "{e:?}");
        app.wait("bandeau du quota", |a| {
            a.notice_params(ErrorCode::ColabRateLimited)
                .is_some_and(|p| p.get("next_attempt") == Some(&next))
        })
        .await;
        periods.push(period.as_secs());
        world.clock.advance(period);
    }
    assert_eq!(periods, vec![120, 240, 480, 600, 600]);
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("bandeau retiré", |a| {
        !a.notice(ErrorCode::ColabRateLimited)
    })
    .await;
    assert_eq!(
        app.svc.pilot_snapshot().unwrap().reconcile_period,
        Duration::from_secs(60)
    );
}

/// Runtime de cette installation inconnu de la base : reclassé `app`,
/// `ready`, et lu une fois (EXF-RTM-010) par l'API `contents`.
async fn reclassified(world: &World, app: &App) -> String {
    app.first_reconcile().await;
    let id = format!("cv-{}-01jz000000000000000000000a", world.installation());
    world.colab.add_runtime(&id);
    id
}

fn states_seen(app: &App, id: &str) -> Vec<String> {
    app.events
        .runtimes
        .lock()
        .unwrap()
        .iter()
        .filter(|v| v.id == id)
        .filter_map(|v| v.pilot.as_ref().map(|p| p.state.clone()))
        .collect()
}

/// ENF-RES-012 (b) : runtime `ready`, 5xx persistant sur `contents` au-delà
/// des relances d'ENF-COL-001 (3 tentatives) → `unreachable`, bandeau
/// `RUNTIME_UNREACHABLE` ; aucune suppression.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_012_b_persistent_5xx_on_contents_after_retries_gives_unreachable_and_banner() {
    let mut world = World::new().await;
    world.max_attempts = 3;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world.colab.inject(
        Route::ContentsGet,
        Fault::Status {
            http: 500,
            status: "INTERNAL",
            retry_after: None,
        },
        100,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("unreachable", |a| {
        a.state_of(&id) == Some(RuntimeState::Unreachable)
    })
    .await;
    assert_eq!(
        world.colab.requests_for(Route::ContentsGet).len(),
        3,
        "une requête et ses deux relances"
    );
    app.wait("bandeau", |a| {
        a.notice_params(ErrorCode::RuntimeUnreachable)
            .is_some_and(|p| p.get("runtime_id") == Some(&id))
    })
    .await;
    // Reclassé `ready` avant l'échec (`ready_at` posé) ; `runtime://state`
    // peut fusionner des instantanés rapprochés (`watch`) : seul le dernier
    // état publié est exigé.
    let snap = app.svc.pilot_snapshot().unwrap();
    let rt = snap
        .runtimes
        .iter()
        .find(|r| r.record.id.as_str() == id)
        .unwrap();
    assert!(rt.record.ready_at.is_some());
    app.wait("runtime://state unreachable", |a| {
        states_seen(a, &id).last().map(String::as_str) == Some("unreachable")
    })
    .await;
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
}

/// ENF-RES-012 (c) : 404 à corps vide, rafraîchissement du jeton court
/// (`runtimes.get`), second 404 à corps vide → `unreachable`, bandeau.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_012_c_empty_404_refresh_then_second_empty_404_gives_unreachable() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world
        .colab
        .inject(Route::ContentsGet, Fault::ProxyNotFound, 2);
    assert!(world.colab.requests_for(Route::GetRuntime).is_empty());
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("unreachable", |a| {
        a.state_of(&id) == Some(RuntimeState::Unreachable)
    })
    .await;
    // Ordre : 404, rafraîchissement, second 404 ; rien d'autre.
    let order: Vec<Route> = world
        .colab
        .requests()
        .into_iter()
        .map(|r| r.route)
        .filter(|r| matches!(r, Route::ContentsGet | Route::GetRuntime))
        .collect();
    assert_eq!(
        order,
        vec![Route::ContentsGet, Route::GetRuntime, Route::ContentsGet]
    );
    let tokens: Vec<String> = world
        .colab
        .requests_for(Route::ContentsGet)
        .iter()
        .map(|r| r.header("x-colab-runtime-proxy-token").unwrap().to_owned())
        .collect();
    assert_ne!(tokens[0], tokens[1], "rejeu avec le jeton rafraîchi");
    app.wait("bandeau", |a| {
        a.notice_params(ErrorCode::RuntimeUnreachable)
            .is_some_and(|p| p.get("runtime_id") == Some(&id))
    })
    .await;
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
}

/// EXF-CST-016 et ENF-RES-011 (décision du 2026-12-12), par l'application :
/// runtime `app` prêt, `runtimes.list` en 429 persistant après les
/// relances → bandeau `GUARDS_BLIND` et alerte `guards_blind` (une seule) ;
/// Colab répond de nouveau → bandeau retiré.
#[tokio::test(flavor = "multi_thread")]
async fn exf_cst_016_persistent_429_makes_guards_blind_with_banner_then_recovers() {
    let mut world = World::new().await;
    world.max_attempts = 3;
    let app = world.launch_connected().await;
    app.ready("T4").await;
    world.colab.inject(
        Route::ListRuntimes,
        Fault::Status {
            http: 429,
            status: "RESOURCE_EXHAUSTED",
            retry_after: None,
        },
        2 * 3,
    );
    for _ in 0..2 {
        let e = app.svc.pilot_reconcile("r").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::ColabRateLimited);
    }
    app.wait("bandeau garde-fous aveugles", |a| {
        a.notice(ErrorCode::GuardsBlind)
    })
    .await;
    let blind_alerts = |a: &App| {
        a.events
            .alerts
            .lock()
            .unwrap()
            .iter()
            .filter(|x| x.kind == "guards_blind")
            .count()
    };
    app.wait("alerte guards_blind", |a| blind_alerts(a) >= 1)
        .await;
    assert_eq!(blind_alerts(&app), 1, "une seule alerte pendant le quota");
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("bandeau retiré", |a| !a.notice(ErrorCode::GuardsBlind))
        .await;
}

// --- Revue ENF-RES-011/012 (passe 2) ---

fn unknown_run_of(app: &App, id: &str) -> Option<collabview_engine::pilot::UnknownRun> {
    app.svc.pilot_snapshot().and_then(|s| {
        s.runtimes
            .iter()
            .find(|r| r.record.id.as_str() == id)
            .map(|r| r.unknown_run.clone())
    })
}

/// Faux positif : un seul 404 à corps vide, rafraîchissement, puis réponse
/// → jamais `unreachable`, aucun bandeau.
#[tokio::test(flavor = "multi_thread")]
async fn revue_single_empty_404_then_answer_is_not_unreachable() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world
        .colab
        .inject(Route::ContentsGet, Fault::ProxyNotFound, 1);
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("scan fini", |a| {
        !matches!(
            unknown_run_of(a, &id),
            None | Some(collabview_engine::pilot::UnknownRun::Checking)
        )
    })
    .await;
    assert_eq!(world.colab.requests_for(Route::GetRuntime).len(), 1);
    assert_eq!(app.state_of(&id), Some(RuntimeState::Ready));
    assert!(!states_seen(&app, &id).iter().any(|s| s == "unreachable"));
    assert!(app.notice_params(ErrorCode::RuntimeUnreachable).is_none());
}

/// Argent : runtime `app` passé `unreachable` par la lecture unique en
/// échec ; 31 min sans activité → l'arrêt à l'inactivité doit partir
/// (décision du 2026-12-11 : `unreachable` toujours facturé, aucun run
/// possible). Rouge attendu si `ScanFailed` suspend l'inactivité.
#[tokio::test(flavor = "multi_thread")]
async fn revue_unreachable_after_failed_scan_still_gets_idle_countdown() {
    let mut world = World::new().await;
    world.max_attempts = 3;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world.colab.inject(
        Route::ContentsGet,
        Fault::Status {
            http: 500,
            status: "INTERNAL",
            retry_after: None,
        },
        100,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("unreachable", |a| {
        a.state_of(&id) == Some(RuntimeState::Unreachable)
    })
    .await;
    world.clock.advance(Duration::from_secs(31 * 60));
    app.svc.pilot_tick("r").await.unwrap();
    let list = app.svc.runtime_list("r").await.unwrap();
    let cd = list
        .items
        .iter()
        .find(|i| i.id == id)
        .and_then(|i| i.pilot.as_ref())
        .and_then(|p| p.countdown.clone());
    assert!(
        cd.is_some(),
        "runtime unreachable facturé sans compte à rebours d'inactivité : {:?}",
        unknown_run_of(&app, &id)
    );
    // Non suspendu : aucun bandeau de lecture en échec (06 §5).
    assert!(!app.notice(ErrorCode::UnknownRunScanFailed));
}

/// ENF-RES-012 et 03 §3.2 : 404 à corps vide puis **échec du
/// rafraîchissement** du jeton court (`runtimes.get` en 503 après les
/// relances) : Colab, pas Jupyter, est en cause → le runtime reste `ready`,
/// aucun bandeau `RUNTIME_UNREACHABLE` ; la lecture est signalée en échec.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_012_refresh_failure_is_not_unreachable() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world
        .colab
        .inject(Route::ContentsGet, Fault::ProxyNotFound, 1);
    world.colab.inject(
        Route::GetRuntime,
        Fault::Status {
            http: 503,
            status: "UNAVAILABLE",
            retry_after: None,
        },
        10,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("lecture en échec", |a| {
        matches!(
            unknown_run_of(a, &id),
            Some(collabview_engine::pilot::UnknownRun::ScanFailed(_))
        )
    })
    .await;
    assert_eq!(world.colab.requests_for(Route::GetRuntime).len(), 1);
    assert_eq!(app.state_of(&id), Some(RuntimeState::Ready));
    assert!(!states_seen(&app, &id).iter().any(|s| s == "unreachable"));
    assert!(app.notice_params(ErrorCode::RuntimeUnreachable).is_none());
}

/// ENF-RES-012 (b), lecture de `status.json` : le dossier des runs se lit,
/// mais `GET files` répond 500 au-delà des relances → `unreachable`,
/// bandeau.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_012_persistent_5xx_on_status_json_gives_unreachable() {
    let mut world = World::new().await;
    world.max_attempts = 3;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world.colab.put_runtime_file(
        &id,
        "content/collabview/runs/r0/status.json",
        br#"{"pid": 1}"#,
    );
    world.colab.inject(
        Route::FilesGet,
        Fault::Status {
            http: 500,
            status: "INTERNAL",
            retry_after: None,
        },
        100,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("unreachable", |a| {
        a.state_of(&id) == Some(RuntimeState::Unreachable)
    })
    .await;
    assert_eq!(world.colab.requests_for(Route::FilesGet).len(), 3);
    app.wait("bandeau", |a| {
        a.notice_params(ErrorCode::RuntimeUnreachable)
            .is_some_and(|p| p.get("runtime_id") == Some(&id))
    })
    .await;
}

/// ENF-RES-012 : le bandeau `RUNTIME_UNREACHABLE` ne vaut que pour l'état
/// `unreachable` ; un runtime injoignable dont l'arrêt est en cours
/// (`stopping`, `delete` retardé) ne le garde pas.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_012_no_unreachable_banner_while_stopping() {
    let mut world = World::new().await;
    world.max_attempts = 3;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world.colab.inject(
        Route::ContentsGet,
        Fault::Status {
            http: 500,
            status: "INTERNAL",
            retry_after: None,
        },
        100,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("bandeau", |a| a.notice(ErrorCode::RuntimeUnreachable))
        .await;
    world.colab.inject(
        Route::DeleteRuntime,
        Fault::Delay(Duration::from_secs(3)),
        1,
    );
    let stop = {
        let svc = Arc::clone(&app.svc);
        let id = id.clone();
        tokio::spawn(async move { svc.runtime_stop(&id, "r").await })
    };
    app.wait("stopping", |a| {
        a.state_of(&id) == Some(RuntimeState::Stopping)
    })
    .await;
    app.wait("bandeau retiré", |a| {
        !a.notice(ErrorCode::RuntimeUnreachable)
    })
    .await;
    assert_eq!(app.state_of(&id), Some(RuntimeState::Stopping));
    stop.await.unwrap().unwrap();
}

// --- Preuves complètes du jalon 3 (2026-12-12) ---

/// EXF-CST-002, par l'application (boîte native simulée, base réelle,
/// horloge simulée) : TPU sans taux → boîte native qui annonce le coût
/// « inconnu » et les plafonds inapplicables ; refus → aucun `POST` ;
/// acceptation → création ; bandeau `UNKNOWN_RATE_ACTIVE` tant que le
/// runtime est actif ; plafond de session ignoré (`GuardEvent`
/// `cap_not_applicable`) ; arrêt à l'inactivité effectif, puis bandeau
/// retiré.
#[tokio::test(flavor = "multi_thread")]
async fn exf_cst_002_tpu_without_rate_dialog_creation_banner_cap_ignored_idle_stop() {
    use collabview_core::guard::GuardEventKind;
    let world = World::new().await;
    let app = world.launch_connected().await;
    app.dialogs.answer(false);
    let e = app
        .svc
        .runtime_create(&key("V5E1"), "r1")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfirmed);
    assert!(world.colab.requests_for(Route::CreateRuntime).is_empty());
    let asked = app.dialogs.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].message.contains("coût inconnu")
            && asked[0].message.contains("plafonds")
            && asked[0].message.contains("V5E1"),
        "texte de la boîte : {:?}",
        asked[0]
    );
    assert!(!app.notice(ErrorCode::UnknownRateActive));

    app.dialogs.answer(true);
    let id = app.ready("V5E1").await;
    assert_eq!(app.dialogs.asked().len(), 2);
    assert_eq!(world.colab.requests_for(Route::CreateRuntime).len(), 1);
    app.wait("bandeau « coût inconnu »", |a| {
        a.notice_params(ErrorCode::UnknownRateActive)
            .is_some_and(|p| p.get("count").map(String::as_str) == Some("1"))
    })
    .await;
    let list = app.svc.runtime_list("r").await.unwrap();
    let pilot = list
        .items
        .iter()
        .find(|i| i.id == id)
        .and_then(|i| i.pilot.clone())
        .unwrap();
    assert_eq!(pilot.session_cap_cu, None, "plafond de session ignoré");
    // Passe des garde-fous : le plafond inapplicable y est consigné.
    app.svc.pilot_tick("r").await.unwrap();
    let snap = app.svc.pilot_snapshot().unwrap();
    let events = snap.events_of(GuardEventKind::CapNotApplicable);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        events[0].runtime_id.as_ref().map(|r| r.as_str()),
        Some(id.as_str())
    );

    // Arrêt à l'inactivité : 30 min puis le compte à rebours de 60 s.
    world.clock.advance(Duration::from_secs(30 * 60 + 1));
    app.svc.pilot_tick("r").await.unwrap();
    world.clock.advance(Duration::from_secs(61));
    app.svc.pilot_tick("r").await.unwrap();
    app.wait("arrêté pour inactivité", |a| {
        a.state_of(&id) == Some(RuntimeState::Stopped)
    })
    .await;
    assert_eq!(
        world.colab.requests_for(Route::DeleteRuntime).len(),
        1,
        "suppression envoyée"
    );
    let snap = app.svc.pilot_snapshot().unwrap();
    let rec = &snap
        .runtimes
        .iter()
        .find(|r| r.record.id.as_str() == id)
        .unwrap()
        .record;
    assert_eq!(
        rec.stop_reason,
        Some(collabview_core::runtime::StopReason::Idle)
    );
    app.wait("bandeau retiré", |a| {
        !a.notice(ErrorCode::UnknownRateActive)
    })
    .await;
}

/// EXF-RTM-010, par l'application : runtime reclassé avec un
/// `status.json` sans `exit_code` → une seule lecture de
/// `collabview/runs/`, bandeau `UNKNOWN_RUN_ACTIVE`, aucun arrêt à 31 min ;
/// l'arrêt proposé exige une confirmation native qui nomme le runtime
/// (refus → aucun `delete` ; acceptation → `delete`). Sans run en cours :
/// arrêt à l'inactivité normal, aucun bandeau.
#[tokio::test(flavor = "multi_thread")]
async fn exf_rtm_010_unknown_run_single_read_banner_no_idle_stop_confirmed_stop() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world.colab.put_runtime_file(
        &id,
        "content/collabview/runs/r1/status.json",
        br#"{"pid": 12, "pgid": 12, "started_at": "x"}"#,
    );
    world.colab.put_runtime_file(
        &id,
        "content/collabview/runs/r0/status.json",
        br#"{"exit_code": 0, "ended_at": "x"}"#,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("run inconnu", |a| {
        unknown_run_of(a, &id) == Some(collabview_engine::pilot::UnknownRun::Running)
    })
    .await;
    app.wait("bandeau « run inconnu »", |a| {
        a.notice_params(ErrorCode::UnknownRunActive)
            .is_some_and(|p| p.get("runtime_id") == Some(&id))
    })
    .await;
    let reads = world.colab.requests_for(Route::ContentsGet).len();
    assert_eq!(reads, 1, "une seule lecture de collabview/runs/");
    // 31 min sans activité, réconciliations et passes des garde-fous.
    for _ in 0..62 {
        world.clock.advance(Duration::from_secs(30));
        app.svc.pilot_tick("r").await.unwrap();
    }
    for _ in 0..3 {
        app.svc.pilot_reconcile("r").await.unwrap();
    }
    assert_eq!(
        app.state_of(&id),
        Some(RuntimeState::Ready),
        "arrêté à 31 min"
    );
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
    assert_eq!(
        world.colab.requests_for(Route::ContentsGet).len(),
        reads,
        "lecture unique"
    );
    assert!(app.notice(ErrorCode::UnknownRunActive));
    // Arrêt proposé : confirmation native, refus puis acceptation.
    app.dialogs.answer(false);
    let e = app.svc.runtime_stop(&id, "r1").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfirmed);
    let asked = app.dialogs.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].message.contains(&id) && asked[0].message.contains("run inconnu"),
        "{:?}",
        asked[0]
    );
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
    app.dialogs.answer(true);
    app.svc.runtime_stop(&id, "r2").await.unwrap();
    app.wait("delete", |_| {
        world.colab.requests_for(Route::DeleteRuntime).len() == 1
    })
    .await;
    app.wait("bandeau retiré", |a| {
        !a.notice(ErrorCode::UnknownRunActive)
    })
    .await;
}

/// EXF-RTM-010, second cas : runtime reclassé sans run en cours → arrêt à
/// l'inactivité normal, sans bandeau ni confirmation.
#[tokio::test(flavor = "multi_thread")]
async fn exf_rtm_010_reclassified_without_run_gets_normal_idle_stop_and_no_banner() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world.colab.put_runtime_file(
        &id,
        "content/collabview/runs/r0/status.json",
        br#"{"exit_code": 0, "ended_at": "x"}"#,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("lu, aucun run", |a| {
        unknown_run_of(a, &id) == Some(collabview_engine::pilot::UnknownRun::None)
    })
    .await;
    assert!(!app.notice(ErrorCode::UnknownRunActive));
    world.clock.advance(Duration::from_secs(30 * 60 + 1));
    app.svc.pilot_tick("r").await.unwrap();
    world.clock.advance(Duration::from_secs(61));
    app.svc.pilot_tick("r").await.unwrap();
    app.wait("arrêté pour inactivité", |a| {
        a.state_of(&id) == Some(RuntimeState::Stopped)
    })
    .await;
    assert!(app.dialogs.asked().is_empty());
    assert!(!app.notice(ErrorCode::UnknownRunActive));
}

/// EXF-RTM-010 et 06 §5 (décision du 2026-12-12) : lecture des runs en
/// échec (`status.json` illisible) sur un runtime resté `ready` → arrêt à
/// l'inactivité suspendu **et signalé** par le bandeau
/// `UNKNOWN_RUN_SCAN_FAILED` (jamais `UNKNOWN_RUN_ACTIVE`) ; l'arrêt
/// demandé exige la confirmation native d'un run inconnu (refus → aucun
/// `delete` ; acceptation → `delete`) ; le bandeau est retiré quand le
/// runtime n'est plus actif.
#[tokio::test(flavor = "multi_thread")]
async fn exf_rtm_010_failed_scan_suspends_idle_raises_scan_failed_banner_and_stop_asks_confirmation()
 {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world.colab.put_runtime_file(
        &id,
        "content/collabview/runs/r1/status.json",
        b"pas du json",
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("lecture en échec", |a| {
        matches!(
            unknown_run_of(a, &id),
            Some(collabview_engine::pilot::UnknownRun::ScanFailed(_))
        )
    })
    .await;
    assert_eq!(app.state_of(&id), Some(RuntimeState::Ready));
    app.wait("bandeau de la lecture en échec", |a| {
        a.notice_params(ErrorCode::UnknownRunScanFailed)
            .is_some_and(|p| p.get("runtime_id") == Some(&id))
    })
    .await;
    assert!(!app.notice(ErrorCode::UnknownRunActive));
    // 31 min sans activité : arrêt à l'inactivité suspendu.
    for _ in 0..62 {
        world.clock.advance(Duration::from_secs(30));
        app.svc.pilot_tick("r").await.unwrap();
    }
    assert_eq!(app.state_of(&id), Some(RuntimeState::Ready));
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
    assert!(app.notice(ErrorCode::UnknownRunScanFailed));
    // Arrêt demandé : confirmation native d'un run inconnu.
    app.dialogs.answer(false);
    let e = app.svc.runtime_stop(&id, "r1").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfirmed);
    let asked = app.dialogs.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].message.contains(&id) && asked[0].message.contains("run inconnu"),
        "{:?}",
        asked[0]
    );
    assert!(world.colab.requests_for(Route::DeleteRuntime).is_empty());
    app.dialogs.answer(true);
    app.svc.runtime_stop(&id, "r2").await.unwrap();
    app.wait("delete", |_| {
        world.colab.requests_for(Route::DeleteRuntime).len() == 1
    })
    .await;
    app.wait("bandeau retiré", |a| {
        !a.notice(ErrorCode::UnknownRunScanFailed)
    })
    .await;
}

// --- EXF-UI-005 (partie du jalon 3 : arrêter un `discovered`) ---

/// EXF-UI-005, partie du jalon 3, par l'application (boîte native
/// simulée) : arrêter un runtime `discovered` ouvre une confirmation qui
/// nomme le runtime et la conséquence (notebook peut-être ouvert ailleurs) ;
/// annuler → aucune commande envoyée à Colab. Partiel : le critère exige un
/// test e2e (lot e2e).
#[tokio::test(flavor = "multi_thread")]
async fn partial_ui_005_stopping_a_discovered_names_it_and_its_consequence_cancel_sends_nothing() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    world.colab.add_runtime("autre-notebook");
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("discovered", |a| a.state_of("autre-notebook").is_some())
        .await;
    let before = world.colab.requests().len();
    app.dialogs.answer(false);
    let e = app
        .svc
        .runtime_stop("autre-notebook", "r1")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfirmed);
    let asked = app.dialogs.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].message.contains("autre-notebook") && asked[0].message.contains("ailleurs"),
        "{:?}",
        asked[0]
    );
    assert_eq!(
        world.colab.requests().len(),
        before,
        "commande envoyée malgré l'annulation"
    );
    assert_eq!(app.state_of("autre-notebook"), Some(RuntimeState::Ready));
}

// --- ENF-OBS-002 (partie du jalon 3 : runtime sans run) ---

/// Lignes JSON du journal de production ([`telemetry::build_subscriber`]),
/// en mémoire.
#[derive(Clone, Default)]
struct JsonLines(Arc<std::sync::Mutex<Vec<u8>>>);

struct JsonLinesWriter(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for JsonLinesWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for JsonLines {
    type Writer = JsonLinesWriter;
    fn make_writer(&'a self) -> Self::Writer {
        JsonLinesWriter(Arc::clone(&self.0))
    }
}

impl JsonLines {
    fn lines(&self) -> Vec<serde_json::Value> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

/// ENF-OBS-002, partie du jalon 3 (critère découpé le 2026-12-12) : un
/// runtime sur le faux Colab, sans run (création, passage `ready`, arrêt
/// demandé, suppression) → chaque entrée du journal JSON de production
/// émise par l'application dans le contexte de ce runtime porte son
/// `runtime_id`, y compris les appels HTTP faits pour lui (`POST`, attente
/// de l'opération, sonde Jupyter, `delete`). Seules les lectures globales
/// (catalogue, liste des runtimes) et la mesure globale des CU de la
/// session (ENF-OBS-010) n'en portent pas. Exécuteur
/// `current_thread` : toutes les tâches écrivent dans l'abonné du fil.
#[tokio::test]
async fn enf_obs_002_runtime_lifecycle_entries_carry_runtime_id() {
    use collabview_engine::config::LogLevel;
    use collabview_engine::telemetry;
    // Abonné global de capture installé d'abord : l'intérêt des sites
    // d'appel reste « toujours » pour tous les fils (voir `testkit::logs`).
    let (_capture, _guard) = collabview_testkit::logs::LogCapture::install();
    let world = World::new().await;
    let app = world.launch_connected().await;
    let json = JsonLines::default();
    let (subscriber, _handle) =
        telemetry::build_subscriber(json.clone(), LogLevel::Debug, "0.1.0-test");
    let scoped = tracing::subscriber::set_default(subscriber);
    let id = app.ready("T4").await;
    app.svc.runtime_stop(&id, "r9").await.unwrap();
    app.wait("stopped", |a| {
        a.state_of(&id) == Some(RuntimeState::Stopped)
    })
    .await;
    drop(scoped);
    // `session_cost` : mesure des CU de la session, tous runtimes facturés
    // (ENF-OBS-010, ajoutée le 2026-12-12).
    const GLOBAL_OPS: [&str; 3] = ["list_runtime_specs", "list_runtimes", "session_cost"];
    let ours: Vec<serde_json::Value> = json
        .lines()
        .into_iter()
        .filter(|l| {
            l["target"]
                .as_str()
                .is_some_and(|t| t.starts_with("collabview"))
        })
        .collect();
    let ops: std::collections::BTreeSet<&str> =
        ours.iter().filter_map(|l| l["op"].as_str()).collect();
    for op in [
        "create_runtime",
        "wait_operation",
        "jupyter_status",
        "delete_runtime",
    ] {
        assert!(ops.contains(op), "aucune entrée {op} : {ops:?}");
    }
    let missing: Vec<&serde_json::Value> = ours
        .iter()
        .filter(|l| !l["op"].as_str().is_some_and(|op| GLOBAL_OPS.contains(&op)))
        .filter(|l| l["runtime_id"].as_str() != Some(id.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "entrées du runtime sans runtime_id : {missing:#?}"
    );
}

// --- ENF-OBS-010 (partie du jalon 3 : sans les octets transférés) ---

/// Statut d'une requête reçue par le faux Colab, d'après les seules
/// pannes injectées par le scénario (tout le reste répond 200).
fn colab_op(route: Route) -> &'static str {
    match route {
        Route::Subscription => "get_subscription",
        Route::RuntimeSpecs => "list_runtime_specs",
        Route::CreateRuntime => "create_runtime",
        Route::WaitOperation => "wait_operation",
        Route::GetOperation => "get_operation",
        Route::GetRuntime => "get_runtime",
        Route::ListRuntimes => "list_runtimes",
        Route::DeleteRuntime => "delete_runtime",
        Route::JupyterStatus => "jupyter_status",
        Route::ContentsGet => "contents_list",
        Route::ContentsPut => "contents_put",
        Route::ContentsDelete => "contents_delete",
        Route::FilesGet => "files_read_range",
        Route::KernelsCreate => "kernels_create",
        Route::KernelGet => "kernel_get",
        Route::KernelChannels => "kernel_ws_connect",
    }
}

/// ENF-OBS-010, partie du jalon 3 (critère découpé le 2026-12-12, octets
/// transférés reportés au jalon 5) : scénario scripté sur faux Google et
/// faux Colab, par l'application, sous l'abonné de production
/// ([`telemetry::build_subscriber`]) → valeur attendue de chaque métrique :
/// - appels par `op` et statut : ceux que les faux ont reçus (dont 2 × 429
///   et un 404 à corps vide injectés, et le 404 « dossier absent » de la
///   lecture d'un runtime sans run) ;
/// - relances : la seule relance du 429 ;
/// - latence p50/p95 par `op` : rang le plus proche sur les `duration_ms`
///   du journal JSON ;
/// - rafraîchissements : un jeton OAuth (expiré), un jeton court (404 à
///   corps vide) ;
/// - runtimes créés (1) et arrêtés par `stop_reason` (`user`,
///   `creation_failed`) ;
/// - CU estimés de la session : 10 min de T4 à 1,24 CU/h, égaux à la somme
///   du jour du pilotage ;
/// - erreurs par code : `MAX_RUNTIMES` rendue par la commande IPC,
///   `COLAB_RATE_LIMITED` levé en bandeau ;
/// - aucune donnée personnelle dans les métriques.
///
/// Exécuteur `current_thread` : toutes les tâches écrivent dans l'abonné du
/// fil (voir ENF-OBS-002).
#[tokio::test]
async fn enf_obs_010_scripted_scenario_gives_the_expected_value_of_every_milestone_3_metric() {
    use collabview_app::ipc::Call;
    use collabview_engine::config::LogLevel;
    use collabview_engine::telemetry;
    use collabview_testkit::fake::Refusal;
    use std::collections::BTreeMap;

    let (_capture, _guard) = collabview_testkit::logs::LogCapture::install();
    let mut world = World::new().await;
    world.max_attempts = 2;
    let json = JsonLines::default();
    let (subscriber, handle) =
        telemetry::build_subscriber(json.clone(), LogLevel::Debug, "0.1.0-test");
    let scoped = tracing::subscriber::set_default(subscriber);

    // 1. Connexion (échange du code), première réconciliation.
    let app = world.launch_connected().await;
    app.first_reconcile().await;
    // 2. Quota : 429 puis relance en 429 → COLAB_RATE_LIMITED, bandeau ;
    //    la période passée, la réconciliation réussit, bandeau levé.
    world.colab.inject(
        Route::ListRuntimes,
        Fault::Status {
            http: 429,
            status: "RESOURCE_EXHAUSTED",
            retry_after: None,
        },
        2,
    );
    let e = app.svc.pilot_reconcile("r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ColabRateLimited);
    app.wait("bandeau du quota", |a| {
        a.notice(ErrorCode::ColabRateLimited)
    })
    .await;
    world
        .clock
        .advance(app.svc.pilot_snapshot().unwrap().reconcile_period);
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("bandeau levé", |a| !a.notice(ErrorCode::ColabRateLimited))
        .await;
    // 3. Jeton OAuth expiré : rafraîchi au prochain appel.
    world.clock.advance(Duration::from_secs(3600));
    app.svc.pilot_reconcile("r").await.unwrap();
    assert_eq!(world.oauth.refresh_calls(), 1);
    // 4. Un runtime T4 créé, 10 min facturées, arrêté par l'utilisateur.
    let id = app.ready("T4").await;
    world.clock.advance(Duration::from_secs(600));
    app.svc.pilot_tick("r").await.unwrap();
    app.svc.runtime_stop(&id, "r").await.unwrap();
    app.wait("stopped", |a| {
        a.state_of(&id) == Some(RuntimeState::Stopped)
    })
    .await;
    // 5. Création refusée (NO_RUNTIMES) → `failed`, `creation_failed`.
    world.colab.refuse_next_creation(Refusal::NoRuntimes);
    let refused = app.svc.runtime_create(&key("T4"), "r").await.unwrap().id;
    app.wait("failed", |a| {
        a.state_of(&refused) == Some(RuntimeState::Failed)
    })
    .await;
    // 6. Runtime de cette installation reclassé : lecture unique, 404 à
    //    corps vide → jeton court rafraîchi, rejeu.
    let reclassified = reclassified(&world, &app).await;
    world
        .colab
        .inject(Route::ContentsGet, Fault::ProxyNotFound, 1);
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("reclassé lu", |a| {
        a.state_of(&reclassified) == Some(RuntimeState::Ready)
            && world.colab.requests_for(Route::ContentsGet).len() == 2
    })
    .await;
    // 7. Commande IPC refusée : plafond de runtimes atteint.
    let call = Call::begin("runtime_create");
    let e = call
        .finish(app.svc.runtime_create(&key("T4"), "r").await)
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::MaxRuntimes);
    let m = handle.metrics();
    let daily = app.svc.pilot_snapshot().unwrap().daily;
    drop(scoped);

    // Appels : ce que les faux ont reçu, avec les statuts injectés.
    let mut expected: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for r in world.colab.requests() {
        *expected
            .entry(colab_op(r.route).to_owned())
            .or_default()
            .entry("200".to_owned())
            .or_default() += 1;
    }
    let mut move_status = |op: &str, status: &str, n: u64| {
        let s = expected.get_mut(op).unwrap();
        *s.get_mut("200").unwrap() -= n;
        s.insert(status.to_owned(), n);
        s.retain(|_, v| *v > 0);
    };
    move_status("list_runtimes", "429", 2);
    // Lecture unique du reclassé : 404 à corps vide injecté, puis, après le
    // rafraîchissement, 404 « dossier absent » (page HTML de Jupyter : aucun
    // run sur ce runtime, état normal, EXF-RTM-010).
    move_status("contents_list", "404", 2);
    expected.insert(
        "oauth_token_exchange".to_owned(),
        BTreeMap::from([("200".to_owned(), 1)]),
    );
    expected.insert(
        "oauth_token_refresh".to_owned(),
        BTreeMap::from([("200".to_owned(), 1)]),
    );
    assert_eq!(m.calls, expected);
    assert_eq!(m.retries, BTreeMap::from([("list_runtimes".to_owned(), 1)]));

    // Latences : rang le plus proche sur les durées du journal JSON.
    let mut durations: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for l in json.lines() {
        if l["metric"].as_str() == Some("call") {
            durations
                .entry(l["op"].as_str().unwrap().to_owned())
                .or_default()
                .push(l["duration_ms"].as_u64().unwrap());
        }
    }
    assert_eq!(
        m.latency_ms.keys().collect::<Vec<_>>(),
        durations.keys().collect::<Vec<_>>()
    );
    let rank = |v: &[u64], p: usize| v[(p * v.len()).div_ceil(100).max(1) - 1];
    for (op, mut v) in durations {
        v.sort_unstable();
        let s = m.latency_ms[&op];
        assert_eq!(s.count, v.len() as u64, "{op}");
        assert_eq!(s.p50_ms, metrics::latency_bucket(rank(&v, 50)), "{op} p50");
        assert_eq!(s.p95_ms, metrics::latency_bucket(rank(&v, 95)), "{op} p95");
    }

    // Jetons, runtimes, coût, erreurs.
    assert_eq!(
        m.token_refreshes,
        BTreeMap::from([
            ("oauth".to_owned(), BTreeMap::from([("ok".to_owned(), 1)])),
            ("runtime".to_owned(), BTreeMap::from([("ok".to_owned(), 1)])),
        ])
    );
    assert_eq!(m.runtimes_created, 1);
    assert_eq!(
        m.runtimes_stopped,
        BTreeMap::from([("creation_failed".to_owned(), 1), ("user".to_owned(), 1)])
    );
    let ten_minutes_of_t4 = 1.24 * 600.0 / 3600.0;
    assert!(
        (m.session_cu.known_cu - ten_minutes_of_t4).abs() < 1e-9,
        "{:?}",
        m.session_cu
    );
    assert!(
        (m.session_cu.known_cu - daily.known_cu).abs() < 1e-9,
        "{daily:?}"
    );
    assert_eq!(
        (m.session_cu.unknown_rate_runtimes, m.session_cu.minimum),
        (daily.unknown_rate_runtimes, daily.minimum)
    );
    assert_eq!(
        m.errors,
        BTreeMap::from([
            (
                "ipc".to_owned(),
                BTreeMap::from([("MAX_RUNTIMES".to_owned(), 1)])
            ),
            (
                "notice".to_owned(),
                BTreeMap::from([("COLAB_RATE_LIMITED".to_owned(), 1)])
            ),
        ])
    );
    assert_eq!(m.rejected_events, 0);

    // Aucune donnée personnelle.
    let shown = format!("{m:?}");
    for personal in [
        FAKE_CLIENT_ID,
        "@",
        "colab.dev",
        "127.0.0.1",
        "gaiaID",
        "cv-",
        world.installation().as_str(),
    ] {
        assert!(!shown.contains(personal), "{personal} dans {shown}");
    }
}

// --- Code d'erreur journalisé en clair (CONNAISSANCES, `error_code`) ---

/// Défaut du 2026-12-12 : le code d'erreur d'un appel en échec, d'une
/// relance et de la réconciliation espacée était journalisé sous le nom
/// `code`, que le journal masque (clé sensible : code d'autorisation
/// OAuth, ENF-OBS-004), donc illisible (`[REDACTED]`). Règle de
/// CONNAISSANCES : un code d'erreur se journalise sous `error_code`.
/// Journal JSON de production, faux Colab : 429 relancé puis épuisé,
/// rafraîchissement du jeton court en échec (503). Aucune ligne ne porte
/// `code` ; chaque ligne d'échec porte son `error_code` en clair.
#[tokio::test]
async fn error_codes_are_logged_in_clear_under_error_code_never_redacted() {
    use collabview_engine::config::LogLevel;
    use collabview_engine::telemetry;

    let (_capture, _guard) = collabview_testkit::logs::LogCapture::install();
    let mut world = World::new().await;
    world.max_attempts = 2;
    let json = JsonLines::default();
    let (subscriber, _handle) =
        telemetry::build_subscriber(json.clone(), LogLevel::Debug, "0.1.0-test");
    let scoped = tracing::subscriber::set_default(subscriber);
    let app = world.launch_connected().await;
    app.first_reconcile().await;
    world.colab.inject(
        Route::ListRuntimes,
        Fault::Status {
            http: 429,
            status: "RESOURCE_EXHAUSTED",
            retry_after: None,
        },
        2,
    );
    app.svc.pilot_reconcile("r").await.unwrap_err();
    world
        .clock
        .advance(app.svc.pilot_snapshot().unwrap().reconcile_period);
    let id = reclassified(&world, &app).await;
    world
        .colab
        .inject(Route::ContentsGet, Fault::ProxyNotFound, 1);
    world.colab.inject(
        Route::GetRuntime,
        Fault::Status {
            http: 503,
            status: "UNAVAILABLE",
            retry_after: None,
        },
        2,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("lecture en échec", |a| {
        matches!(
            unknown_run_of(a, &id),
            Some(collabview_engine::pilot::UnknownRun::ScanFailed(_))
        )
    })
    .await;
    drop(scoped);
    let lines = json.lines();
    let with_code: Vec<&serde_json::Value> =
        lines.iter().filter(|l| l.get("code").is_some()).collect();
    assert!(with_code.is_empty(), "code masqué : {with_code:#?}");
    let code_of = |msg: &str, op: &str| -> Vec<String> {
        lines
            .iter()
            .filter(|l| l["msg"] == msg && l["op"] == op)
            .map(|l| l["error_code"].as_str().unwrap_or("absent").to_owned())
            .collect()
    };
    assert_eq!(
        code_of("réponse en échec", "list_runtimes"),
        vec!["COLAB_RATE_LIMITED"; 2]
    );
    assert_eq!(
        code_of("relance", "list_runtimes"),
        vec!["COLAB_RATE_LIMITED"]
    );
    assert_eq!(
        code_of("relances épuisées", "list_runtimes"),
        vec!["COLAB_RATE_LIMITED"]
    );
    assert_eq!(
        code_of(
            "quota de l'API dépassé : réconciliation espacée",
            "reconcile"
        ),
        vec!["COLAB_RATE_LIMITED"]
    );
    assert_eq!(
        code_of("réponse en échec", "get_runtime"),
        vec!["COLAB_UNAVAILABLE"; 2]
    );
    let refresh: Vec<&serde_json::Value> = lines
        .iter()
        .filter(|l| l["msg"] == "rafraîchissement du jeton court impossible")
        .collect();
    assert_eq!(refresh.len(), 1, "{refresh:#?}");
    assert_eq!(refresh[0]["kind"], "retryable", "{:#?}", refresh[0]);
}

/// Abonné de production sur le fil courant, avec ses lignes JSON.
fn production_logs() -> (
    JsonLines,
    collabview_engine::telemetry::TelemetryHandle,
    tracing::subscriber::DefaultGuard,
) {
    use collabview_engine::config::LogLevel;
    let json = JsonLines::default();
    let (subscriber, handle) =
        collabview_engine::telemetry::build_subscriber(json.clone(), LogLevel::Debug, "0.1.0-test");
    (json, handle, tracing::subscriber::set_default(subscriber))
}

/// Lignes `metric = "token_refresh"` du journal : (`token_kind`, `outcome`).
fn refresh_lines(json: &JsonLines) -> Vec<(String, String)> {
    json.lines()
        .iter()
        .filter(|l| l["metric"] == "token_refresh")
        .map(|l| {
            (
                l["token_kind"].as_str().unwrap().to_owned(),
                l["outcome"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// ENF-OBS-010, rafraîchissement du jeton court en échec : 404 à corps
/// vide sur la lecture d'un runtime reclassé, puis `runtimes.get` en 503
/// → une mesure `token_refresh` `runtime`/`failed`, comptée.
#[tokio::test]
async fn partial_obs_010_runtime_token_refresh_failure_is_measured() {
    let (_capture, _guard) = collabview_testkit::logs::LogCapture::install();
    let world = World::new().await;
    let (json, handle, scoped) = production_logs();
    let app = world.launch_connected().await;
    let id = reclassified(&world, &app).await;
    world
        .colab
        .inject(Route::ContentsGet, Fault::ProxyNotFound, 1);
    world.colab.inject(
        Route::GetRuntime,
        Fault::Status {
            http: 503,
            status: "UNAVAILABLE",
            retry_after: None,
        },
        10,
    );
    app.svc.pilot_reconcile("r").await.unwrap();
    app.wait("lecture en échec", |a| {
        matches!(
            unknown_run_of(a, &id),
            Some(collabview_engine::pilot::UnknownRun::ScanFailed(_))
        )
    })
    .await;
    let m = handle.metrics();
    drop(scoped);
    assert_eq!(
        refresh_lines(&json),
        vec![("runtime".to_owned(), "failed".to_owned())]
    );
    assert_eq!(
        m.token_refreshes,
        std::collections::BTreeMap::from([(
            "runtime".to_owned(),
            std::collections::BTreeMap::from([("failed".to_owned(), 1)])
        )])
    );
    assert_eq!(m.rejected_events, 0);
}

/// ENF-OBS-010, rafraîchissement du jeton OAuth en échec : jeton d'accès
/// expiré, point de jeton en 503 → une mesure `token_refresh`
/// `oauth`/`failed`, comptée.
#[tokio::test]
async fn partial_obs_010_oauth_token_refresh_failure_is_measured() {
    use collabview_testkit::oauth::TokenFault;
    let (_capture, _guard) = collabview_testkit::logs::LogCapture::install();
    let world = World::new().await;
    let (json, handle, scoped) = production_logs();
    let app = world.launch_connected().await;
    app.first_reconcile().await;
    world.oauth.fail_token(TokenFault::Server(503), 1);
    world.clock.advance(Duration::from_secs(3600));
    app.svc.pilot_reconcile("r").await.unwrap_err();
    let m = handle.metrics();
    drop(scoped);
    assert_eq!(world.oauth.refresh_calls(), 1);
    assert_eq!(
        refresh_lines(&json),
        vec![("oauth".to_owned(), "failed".to_owned())]
    );
    assert_eq!(
        m.token_refreshes,
        std::collections::BTreeMap::from([(
            "oauth".to_owned(),
            std::collections::BTreeMap::from([("failed".to_owned(), 1)])
        )])
    );
    assert_eq!(m.calls["oauth_token_refresh"]["503"], 1);
    assert_eq!(m.rejected_events, 0);
}

// --- Suppression des données et admission des créations (décision A du
// 2026-12-12, EXF-DAT-024) ---

impl App {
    /// Tient ouverte la prochaine boîte de confirmation ; rend le signal
    /// qui la libère.
    fn hold_next_confirm(&self) -> Arc<tokio::sync::Notify> {
        let hold = Arc::new(tokio::sync::Notify::new());
        *self.dialogs.confirm_hold.lock().unwrap() = Some(Arc::clone(&hold));
        hold
    }
}

/// Mutation M3 de la revue (second contrôle retiré) : un runtime créé
/// pendant que la confirmation de la suppression est ouverte la fait
/// refuser (`RUNTIMES_ACTIVE`) au moment de l'engager ; rien n'est
/// supprimé, l'application reste utilisable.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_runtime_created_while_delete_dialog_is_open_refuses_the_delete() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let hold = app.hold_next_confirm();
    let svc = Arc::clone(&app.svc);
    let deleting = tokio::spawn(async move { svc.data_delete_all("suppr").await });
    app.wait("confirmation de la suppression ouverte", |a| {
        a.dialogs.asked().len() == 1
    })
    .await;
    let created = app.svc.runtime_create(&key("T4"), "r").await.unwrap();
    app.dialogs.answer(true);
    hold.notify_one();
    let e = deleting.await.unwrap().unwrap_err();
    assert_eq!(e.code, ErrorCode::RuntimesActive, "{e:?}");
    assert_eq!(e.params.get("count").map(String::as_str), Some("1"));
    assert!(!app.svc.data_wiped());
    assert!(world.data_dir().join("collabview.sqlite3").exists());
    assert!(
        world
            .vault
            .value(collabview_auth::CLIENT_SECRET_KEY)
            .is_some()
    );
    // Admission rouverte : la suppression n'a pas eu lieu.
    assert!(app.state_of(&created.id).is_some());
    app.svc.runtime_list("r").await.unwrap();
}

/// Réservation en cours (admission faite, création pas encore validée :
/// confirmation de la création ouverte) : comptée comme runtime actif,
/// la suppression est refusée sans boîte ; la création aboutit ensuite.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_creation_awaiting_its_confirmation_counts_as_active_runtime() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let hold = app.hold_next_confirm();
    let svc = Arc::clone(&app.svc);
    let creating = tokio::spawn(async move { svc.runtime_create(&key("A100"), "creer").await });
    app.wait("confirmation de la création ouverte", |a| {
        a.dialogs.asked().len() == 1
    })
    .await;
    let e = app.svc.data_delete_all("suppr").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::RuntimesActive, "{e:?}");
    assert_eq!(e.params.get("count").map(String::as_str), Some("1"));
    assert_eq!(app.dialogs.asked().len(), 1, "aucune boîte de suppression");
    app.dialogs.answer(true);
    hold.notify_one();
    let v = creating.await.unwrap().unwrap();
    // Le `POST` part après l'enregistrement `requested`, en tâche de fond.
    app.wait("création envoyée", |_| {
        world.colab.requests_for(Route::CreateRuntime).len() == 1
    })
    .await;
    assert!(app.state_of(&v.id).is_some());
    assert!(!app.svc.data_wiped());
}

/// Décision A : une fois la suppression engagée, une création tentée est
/// refusée (`DATA_DELETE_IN_PROGRESS`), avant toute confirmation et sans
/// `POST` ; la suppression va à son terme. Coffre bloqué pendant la
/// suppression de ses entrées : la suppression est en cours, pas finie.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_creation_attempted_while_delete_is_under_way_is_refused() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let hold = app.hold_next_confirm();
    let svc = Arc::clone(&app.svc);
    let deleting = tokio::spawn(async move { svc.data_delete_all("suppr").await });
    app.wait("confirmation de la suppression ouverte", |a| {
        a.dialogs.asked().len() == 1
    })
    .await;
    world
        .vault
        .set_mode(collabview_testkit::vault::VaultMode::BlockUntilReleased);
    app.dialogs.answer(true);
    hold.notify_one();
    app.wait("suppression engagée", |a| a.svc.data_wiped())
        .await;
    let asked = app.dialogs.asked().len();
    let refused = app.svc.runtime_create(&key("T4"), "r").await;
    let asked_after = app.dialogs.asked().len();
    let under_way = !deleting.is_finished();
    // Coffre libéré avant toute assertion : un échec ne doit pas laisser
    // la suppression bloquée (le test ne finirait jamais).
    world.vault.release();
    let e = refused.unwrap_err();
    assert_eq!(e.code, ErrorCode::DataDeleteInProgress, "{e:?}");
    assert_eq!(asked_after, asked, "aucune confirmation");
    assert!(under_way, "suppression déjà finie");
    let out = deleting.await.unwrap().unwrap();
    assert!(out.complete, "{out:?}");
    let e = app.svc.runtime_create(&key("T4"), "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::DataDeleteInProgress, "{e:?}");
    assert_eq!(world.colab.requests_for(Route::CreateRuntime).len(), 0);
}

/// Mutation M1 (admission non rouverte quand le second contrôle refuse la
/// suppression) : une création **aboutit** après la suppression refusée.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_creation_succeeds_after_delete_refused_by_second_check() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let hold = app.hold_next_confirm();
    let svc = Arc::clone(&app.svc);
    let deleting = tokio::spawn(async move { svc.data_delete_all("suppr").await });
    app.wait("confirmation de la suppression ouverte", |a| {
        a.dialogs.asked().len() == 1
    })
    .await;
    let created = app.svc.runtime_create(&key("T4"), "r").await.unwrap();
    app.dialogs.answer(true);
    hold.notify_one();
    let e = deleting.await.unwrap().unwrap_err();
    assert_eq!(e.code, ErrorCode::RuntimesActive, "{e:?}");
    // Place libérée (un runtime au plus) : seule l'admission peut refuser.
    app.svc.runtime_stop(&created.id, "arret").await.unwrap();
    app.wait("runtime terminé", |a| {
        matches!(
            a.state_of(&created.id),
            Some(RuntimeState::Stopped | RuntimeState::Failed)
        )
    })
    .await;
    let again = app.svc.runtime_create(&key("T4"), "r2").await;
    assert!(
        again.is_ok(),
        "création refusée après la suppression refusée : {again:?}"
    );
}

/// Mutation M6 (admission non rouverte quand la base ne peut pas être
/// libérée) : un export tient la base pendant la suppression confirmée,
/// refusée `DB_LOCKED` ; ensuite une création **aboutit** (admission
/// rouverte, base en place, pilotage relancé).
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_creation_succeeds_after_delete_refused_by_held_base() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let svc = Arc::clone(&app.svc);
    let (e2, r2) = (Arc::clone(&entered), Arc::clone(&release));
    let exporting = tokio::spawn(async move {
        svc.data_export(
            move || async move {
                e2.notify_one();
                r2.notified().await;
                Ok(None)
            },
            "export",
        )
        .await
    });
    entered.notified().await;
    app.dialogs.answer(true);
    let e = app.svc.data_delete_all("suppr").await.unwrap_err();
    release.notify_one();
    exporting.await.unwrap().unwrap();
    assert_eq!(e.code, ErrorCode::DbLocked, "{e:?}");
    assert!(!app.svc.data_wiped());
    // Pilotage relancé sans attendre une commande (garde-fous de coût).
    app.wait("pilotage relancé", |a| a.svc.pilot_snapshot().is_some())
        .await;
    let created = app.svc.runtime_create(&key("T4"), "r").await;
    assert!(
        created.is_ok(),
        "création refusée après la suppression refusée : {created:?}"
    );
    app.svc.runtime_list("r").await.unwrap();
}

/// Suppression **annulée** (tâche abandonnée) pendant que la base est
/// attendue (`release_base`, export en cours) : la garde rouvre
/// l'admission et lève `wiped`, le store est remis en place ; une création
/// aboutit ensuite.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_delete_cancelled_while_releasing_base_leaves_app_usable() {
    let world = World::new().await;
    let app = world.launch_connected().await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let svc = Arc::clone(&app.svc);
    let (e2, r2) = (Arc::clone(&entered), Arc::clone(&release));
    let exporting = tokio::spawn(async move {
        svc.data_export(
            move || async move {
                e2.notify_one();
                r2.notified().await;
                Ok(None)
            },
            "export",
        )
        .await
    });
    entered.notified().await;
    app.dialogs.answer(true);
    let svc = Arc::clone(&app.svc);
    let deleting = tokio::spawn(async move { svc.data_delete_all("suppr").await });
    app.wait("suppression engagée", |a| a.svc.data_wiped())
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    deleting.abort();
    assert!(deleting.await.unwrap_err().is_cancelled());
    release.notify_one();
    exporting.await.unwrap().unwrap();
    assert!(!app.svc.data_wiped(), "wiped resté posé après l'annulation");
    // Pilotage relancé sans attendre une commande (garde-fous de coût).
    app.wait("pilotage relancé", |a| a.svc.pilot_snapshot().is_some())
        .await;
    let created = app.svc.runtime_create(&key("T4"), "r").await;
    assert!(
        created.is_ok(),
        "création refusée après la suppression annulée : {created:?}"
    );
}
