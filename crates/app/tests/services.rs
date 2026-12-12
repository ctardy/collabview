//! Services de l'application et commandes IPC du lot 2b-2a, côté Rust,
//! contre les faux de `collabview-testkit` (faux Colab, faux OAuth, faux
//! coffre, horloge simulée) : jamais le vrai Google ni le vrai Colab, et
//! rien d'écrit hors d'un dossier temporaire (ENF-TST-004).
//!
//! Les écrans et leurs tests de bout en bout viennent au lot 2b-2b : un
//! test qui ne prouve que la part Rust d'un critère d'écran est nommé
//! `partial_*` (12 §2) et ne compte pas comme preuve.

#![cfg(feature = "test-fakes")]
// ENF-ERR-001 : exception listée et justifiée (fichier de test : un échec
// d'aide fait échouer le test, rien n'est masqué).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use collabview_app::error::ErrorCode;
use collabview_app::external::SystemOpener;
use collabview_app::notices::Notices;
use collabview_app::services::{
    AdapterError, Adapters, AppServices, AuthSink, Backend, ServicesInit, backend_for,
    local_day_window,
};
use collabview_app::startup::Fakes;
use collabview_app::views::{
    AuthStateView, AuthStatus, CheckStatusView, ClientImportOutcome, ExpirySourceView,
    RateSourceView, SettingsSaveInput,
};
use collabview_auth::OAuthEndpoints;
use collabview_colab::{ClientConfig, ColabEndpoint, RetryPolicy};
use collabview_core::auth::VaultUnavailableCause;
use collabview_engine::config::{self, ConfigEdit};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{FakeColab, Fault, Route, test_epoch};
use collabview_testkit::oauth::{
    FAKE_ACCOUNT_EMAIL, FAKE_CLIENT_ID, FAKE_CLIENT_SECRET, FakeOAuth, RevokeFault, TokenFault,
};
use collabview_testkit::vault::{FakeVault, VaultMode};
use serde_json::json;

/// Faux navigateur du système : garde les URL ouvertes par Rust.
#[derive(Default)]
struct Browser {
    urls: Mutex<Vec<String>>,
    fail: bool,
}

impl SystemOpener for Browser {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.urls.lock().unwrap().push(url.to_owned());
        if self.fail {
            Err("aucun navigateur".to_owned())
        } else {
            Ok(())
        }
    }
    fn reveal_dir(&self, _path: &Path) -> Result<(), String> {
        Err("hors sujet".to_owned())
    }
}

impl Browser {
    fn last(&self) -> String {
        self.urls
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("aucune URL ouverte")
    }
}

/// `auth://state` capturé.
#[derive(Default)]
struct Events(Mutex<Vec<AuthStatus>>);

impl AuthSink for Events {
    fn emit(&self, status: &AuthStatus) -> Result<(), String> {
        self.0.lock().unwrap().push(status.clone());
        Ok(())
    }
}

impl Events {
    async fn wait_for(&self, n: usize) -> AuthStatus {
        for _ in 0..500 {
            if let Some(s) = self.0.lock().unwrap().get(n - 1) {
                return s.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("événement auth://state n° {n} jamais émis");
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
async fn browse(url: &str) -> u16 {
    let first = http().get(url).send().await.unwrap();
    assert_eq!(
        first.status().as_u16(),
        302,
        "autorisation sans redirection"
    );
    let location = first.headers()[reqwest::header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    http()
        .get(&location)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

struct Env {
    notices: Arc<Notices>,
    colab: FakeColab,
    oauth: FakeOAuth,
    vault: Arc<FakeVault>,
    clock: SimClock,
    dir: tempfile::TempDir,
}

impl Env {
    async fn new() -> Self {
        let clock = SimClock::new(test_epoch());
        let colab = FakeColab::start(clock.clone()).await;
        colab.accept_fake_oauth_tokens();
        let oauth = FakeOAuth::start().await;
        let vault = Arc::new(FakeVault::default());
        vault.insert(collabview_auth::CLIENT_SECRET_KEY, FAKE_CLIENT_SECRET);
        let dir = tempfile::tempdir().unwrap();
        Self {
            notices: Arc::new(Notices::new()),
            colab,
            oauth,
            vault,
            clock,
            dir,
        }
    }

    fn config_path(&self) -> std::path::PathBuf {
        self.dir.path().join("config.toml")
    }

    /// Fichier de configuration par défaut, avec le faux client si
    /// `configured`.
    fn write_config(&self, configured: bool, testing: bool) {
        let path = self.config_path();
        std::fs::write(&path, config::DEFAULT_CONFIG_TOML).unwrap();
        let mut edits = vec![ConfigEdit::TestingProject(testing)];
        if configured {
            edits.push(ConfigEdit::ClientId(FAKE_CLIENT_ID.to_owned()));
        }
        config::save_edits(&path, &edits, Vec::new()).unwrap();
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

    fn services_with(&self, backend: Backend) -> Arc<AppServices> {
        AppServices::new(self.init(backend))
    }

    /// Paramètres des services, à ajuster par un test avant `new`.
    fn init(&self, backend: Backend) -> ServicesInit {
        let path = self.config_path();
        // Aucune relance : une panne programmée est vue tout de suite.
        let colab_config = ClientConfig {
            retry: RetryPolicy {
                base: Duration::from_millis(1),
                cap: Duration::from_millis(1),
                max_attempts: 1,
                deadline: Duration::from_secs(5),
            },
            ..ClientConfig::default()
        };
        ServicesInit {
            config: config::load(&path, Vec::new()),
            config_path: path,
            data_dir: self.dir.path().join("data"),
            home: None,
            env: Vec::new,
            backend,
            clock: Arc::new(self.clock.clone()),
            colab_config,
            doctor_timeout: Duration::from_secs(10),
            local_offset_at: |_| Ok(time::UtcOffset::UTC),
            config_rename: Arc::new(|from: &Path, to: &Path| std::fs::rename(from, to)),
            notices: Arc::clone(&self.notices),
            pilot: None,
        }
    }

    fn services(&self) -> Arc<AppServices> {
        self.services_with(self.backend())
    }

    /// Services connectés par une connexion complète.
    async fn connected(&self) -> (Arc<AppServices>, Arc<Events>) {
        self.write_config(true, false);
        let svc = self.services();
        self.connect(svc).await
    }

    /// Connexion complète sur des services déjà construits (configuration
    /// écrite par l'appelant).
    async fn connect(&self, svc: Arc<AppServices>) -> (Arc<AppServices>, Arc<Events>) {
        let events = Arc::new(Events::default());
        svc.attach_sink(events.clone()).unwrap();
        let browser = Browser::default();
        svc.auth_start_login(&browser, "r1").await.unwrap();
        assert_eq!(browse(&browser.last()).await, 200);
        let status = events.wait_for(1).await;
        assert_eq!(status.state, AuthStateView::Connected, "{status:?}");
        (svc, events)
    }
}

/// (accélérateur, éligible, taux et provenance).
type Row<'a> = (&'a str, bool, Option<(f64, RateSourceView)>);

fn three_specs() -> Vec<serde_json::Value> {
    vec![
        json!({"key": {"variant": "VARIANT_GPU", "accelerator": "T4", "shape": "SHAPE_STANDARD"}, "eligible": true}),
        json!({"key": {"variant": "VARIANT_GPU", "accelerator": "A100", "shape": "SHAPE_HIGHMEM"}, "eligible": true}),
        // `eligible` absent : non éligible (CONNAISSANCES).
        json!({"key": {"variant": "VARIANT_TPU", "accelerator": "V5E1", "shape": "SHAPE_STANDARD"}}),
    ]
}

// --- Connexion ---

/// Fichier JSON d'un client « Desktop », tel que le donne la console.
fn client_file(env: &Env, name: &str, client_id: &str, secret: &str) -> std::path::PathBuf {
    let path = env.dir.path().join(name);
    let body = json!({"installed": {"client_id": client_id, "client_secret": secret,
        "redirect_uris": ["http://localhost"]}});
    std::fs::write(&path, body.to_string()).unwrap();
    path
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_auth_008_without_client_the_state_is_not_configured_and_the_native_import_configures_it()
 {
    let env = Env::new().await;
    env.write_config(false, false);
    env.vault.remove(collabview_auth::CLIENT_SECRET_KEY);
    let svc = env.services();
    let status = svc.auth_status("r").await.unwrap();
    assert_eq!(status.state, AuthStateView::NotConfigured);
    // `auth_start_login` sans client : refus explicite, rien d'ouvert.
    let browser = Browser::default();
    let e = svc.auth_start_login(&browser, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfigured);
    assert!(browser.urls.lock().unwrap().is_empty());
    // Sélecteur natif fermé sans choix : pas une erreur, rien ne change.
    let before = std::fs::read(env.config_path()).unwrap();
    let out = svc.auth_import_client_file(None, "r").await.unwrap();
    assert_eq!(out.outcome, ClientImportOutcome::Cancelled);
    assert_eq!(out.status.state, AuthStateView::NotConfigured);
    assert_eq!(std::fs::read(env.config_path()).unwrap(), before);
    assert_eq!(env.vault.value(collabview_auth::CLIENT_SECRET_KEY), None);
    // Fichier du client choisi : secret au coffre, `client_id` écrit.
    let file = client_file(&env, "client.json", FAKE_CLIENT_ID, FAKE_CLIENT_SECRET);
    let out = svc.auth_import_client_file(Some(&file), "r").await.unwrap();
    assert_eq!(out.outcome, ClientImportOutcome::Imported);
    assert_eq!(out.status.state, AuthStateView::Disconnected);
    assert_eq!(
        env.vault
            .value(collabview_auth::CLIENT_SECRET_KEY)
            .as_deref(),
        Some(FAKE_CLIENT_SECRET)
    );
    assert_eq!(svc.settings_get("r").unwrap().client_id, FAKE_CLIENT_ID);
    let text = std::fs::read_to_string(env.config_path()).unwrap();
    assert!(text.contains("# fourni par l'utilisateur"), "{text}");
    // Le secret ne traverse pas l'IPC.
    let wire = serde_json::to_string(&out).unwrap();
    assert!(!wire.contains(FAKE_CLIENT_SECRET), "{wire}");
    // La connexion aboutit avec le client importé.
    let events = Arc::new(Events::default());
    svc.attach_sink(events.clone()).unwrap();
    svc.auth_start_login(&browser, "r").await.unwrap();
    assert_eq!(browse(&browser.last()).await, 200);
    assert_eq!(events.wait_for(1).await.state, AuthStateView::Connected);
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_auth_008_invalid_client_file_is_refused_without_echoing_its_content() {
    let (logs, _guard) = collabview_testkit::logs::LogCapture::install();
    let env = Env::new().await;
    env.write_config(false, false);
    env.vault.remove(collabview_auth::CLIENT_SECRET_KEY);
    let svc = env.services();
    let marker = "MARQUEUR-CONTENU-7f3a";
    let not_json = env.dir.path().join("pas-json.json");
    std::fs::write(&not_json, format!("{{ {marker} ")).unwrap();
    let web_client = env.dir.path().join("web.json");
    std::fs::write(
        &web_client,
        json!({"web": {"client_id": marker, "client_secret": marker}}).to_string(),
    )
    .unwrap();
    let bad_suffix = client_file(
        &env,
        "suffixe.json",
        &format!("{marker}.example.com"),
        marker,
    );
    let no_secret = client_file(&env, "sans-secret.json", FAKE_CLIENT_ID, "");
    let huge = env.dir.path().join("enorme.json");
    std::fs::write(&huge, marker.repeat(10_000)).unwrap();
    let missing = env.dir.path().join("absent.json");
    let before = std::fs::read(env.config_path()).unwrap();
    for file in [
        &not_json,
        &web_client,
        &bad_suffix,
        &no_secret,
        &huge,
        &missing,
    ] {
        let e = svc
            .auth_import_client_file(Some(file), "r")
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ClientFileInvalid, "{}", file.display());
        let wire = serde_json::to_string(&e).unwrap();
        assert!(!wire.contains(marker), "contenu repris : {wire}");
        assert!(
            !wire.contains(&*env.dir.path().to_string_lossy()),
            "chemin repris : {wire}"
        );
    }
    assert_eq!(
        std::fs::read(env.config_path()).unwrap(),
        before,
        "configuration modifiée"
    );
    assert_eq!(env.vault.value(collabview_auth::CLIENT_SECRET_KEY), None);
    assert!(!logs.text().contains(marker), "contenu journalisé");
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_auth_004_client_import_with_unavailable_vault_changes_nothing() {
    let env = Env::new().await;
    env.write_config(false, false);
    let file = client_file(&env, "client.json", FAKE_CLIENT_ID, FAKE_CLIENT_SECRET);
    let before = std::fs::read(env.config_path()).unwrap();
    // Coffre du système absent : refusé avant le sélecteur.
    let svc = env.services_with(Backend::Live(Box::new(|| {
        Err(AdapterError::Vault(VaultUnavailableCause::Missing))
    })));
    assert_eq!(
        svc.ensure_services("r").await.unwrap_err().code,
        ErrorCode::VaultUnavailable
    );
    let e = svc
        .auth_import_client_file(Some(&file), "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::VaultUnavailable);
    // Coffre verrouillé après l'ouverture : secret non écrit, configuration
    // inchangée.
    env.vault.remove(collabview_auth::CLIENT_SECRET_KEY);
    let svc = env.services();
    svc.ensure_services("r").await.unwrap();
    env.vault.set_mode(VaultMode::Locked);
    let e = svc
        .auth_import_client_file(Some(&file), "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::VaultLocked);
    assert_eq!(std::fs::read(env.config_path()).unwrap(), before);
    env.vault.set_mode(VaultMode::Available);
    assert_eq!(env.vault.value(collabview_auth::CLIENT_SECRET_KEY), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_during_code_exchange_ends_disconnected_without_any_token_in_the_vault() {
    let env = Env::new().await;
    env.write_config(true, false);
    // Le point de jeton répond lentement : l'annulation arrive pendant
    // l'échange du code.
    env.oauth
        .fail_token(TokenFault::Delay(Duration::from_millis(600)), 1);
    let svc = env.services();
    let browser = Browser::default();
    svc.auth_start_login(&browser, "r").await.unwrap();
    assert_eq!(browse(&browser.last()).await, 200);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(env.oauth.token_requests().len(), 1, "échange non commencé");
    let status = svc.auth_cancel_login("r").await.unwrap();
    assert!(!status.login_pending);
    assert_eq!(status.state, AuthStateView::Disconnected);
    assert_eq!(status.account_email, None);
    assert_eq!(
        env.vault.value(collabview_auth::REFRESH_TOKEN_KEY),
        None,
        "jeton laissé au coffre"
    );
    // Le jeton obtenu trop tard a été révoqué, pas abandonné vivant.
    assert!(env.oauth.live_refresh_tokens().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_ipc_005_start_login_opens_the_url_from_rust_and_never_returns_it() {
    let env = Env::new().await;
    env.write_config(true, false);
    let svc = env.services();
    let events = Arc::new(Events::default());
    svc.attach_sink(events.clone()).unwrap();
    let browser = Browser::default();
    let status = svc.auth_start_login(&browser, "r1").await.unwrap();
    assert!(status.login_pending);
    assert_eq!(status.state, AuthStateView::Disconnected);
    let url = browser.last();
    assert!(url.starts_with(&env.oauth.base_url()), "{url}");
    // L'URL (et son `state`) ne traverse pas l'IPC.
    let wire = serde_json::to_string(&status).unwrap();
    assert!(!wire.contains("state="), "{wire}");
    assert!(!wire.contains(&env.oauth.base_url()), "{wire}");
    // `open_external(google_authorize)` la retrouve côté Rust.
    assert_eq!(
        svc.authorize_url("r").unwrap().as_deref(),
        Some(url.as_str())
    );
    assert_eq!(browse(&url).await, 200);
    let done = events.wait_for(1).await;
    assert_eq!(done.state, AuthStateView::Connected);
    assert!(!done.login_pending);
    assert_eq!(done.login_error, None);
    assert_eq!(done.account_email.as_deref(), Some(FAKE_ACCOUNT_EMAIL));
    let scopes = done.scopes.clone().unwrap();
    assert!(
        scopes.iter().any(|s| s == collabview_auth::SCOPE_COLAB),
        "{scopes:?}"
    );
    assert_eq!(
        svc.authorize_url("r").unwrap(),
        None,
        "URL gardée après la fin"
    );
    // Aucun jeton dans l'état rendu (EXF-IPC-002).
    let wire = serde_json::to_string(&done).unwrap();
    for secret in ["ya29.", "1//", "4/fake", FAKE_CLIENT_SECRET] {
        assert!(!wire.contains(secret), "{secret} dans {wire}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn start_login_with_a_browser_that_fails_to_open_stays_pending_with_a_warning() {
    let env = Env::new().await;
    env.write_config(true, false);
    let svc = env.services();
    let browser = Browser {
        fail: true,
        ..Browser::default()
    };
    let status = svc.auth_start_login(&browser, "r").await.unwrap();
    assert!(status.login_pending);
    assert_eq!(status.warnings, vec![ErrorCode::OpenExternalFailed]);
    assert!(svc.authorize_url("r").unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_login_closes_the_listener_and_reports_no_login_in_progress() {
    let env = Env::new().await;
    env.write_config(true, false);
    let svc = env.services();
    let browser = Browser::default();
    svc.auth_start_login(&browser, "r").await.unwrap();
    let redirect = reqwest::Url::parse(&browser.last())
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "redirect_uri")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    let status = svc.auth_cancel_login("r").await.unwrap();
    assert!(!status.login_pending);
    assert_eq!(status.state, AuthStateView::Disconnected);
    assert_eq!(svc.authorize_url("r").unwrap(), None);
    // L'écoute est fermée (EXF-AUTH-003) : connexion refusée.
    let mut closed = false;
    for _ in 0..100 {
        if http().get(&redirect).send().await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(closed, "écoute toujours ouverte après l'annulation");
    // Sans connexion en cours : sans effet.
    assert!(!svc.auth_cancel_login("r").await.unwrap().login_pending);
}

#[tokio::test(flavor = "multi_thread")]
async fn login_failure_is_reported_in_the_status_with_its_code() {
    let env = Env::new().await;
    env.write_config(true, false);
    env.oauth.set_granted_scope(Some("openid"));
    let svc = env.services();
    let events = Arc::new(Events::default());
    svc.attach_sink(events.clone()).unwrap();
    let browser = Browser::default();
    svc.auth_start_login(&browser, "req-9").await.unwrap();
    browse(&browser.last()).await;
    let status = events.wait_for(1).await;
    let e = status.login_error.expect("échec non rendu");
    assert_eq!(e.code, ErrorCode::ScopeDenied);
    assert_eq!(e.correlation_id, "req-9");
    assert!(!status.login_pending);
    assert_eq!(status.state, AuthStateView::Disconnected);
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_auth_013_logout_with_failed_revocation_warns_and_disconnects() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    env.oauth.fail_revoke(RevokeFault::Server(503), 1);
    let status = svc.auth_logout("r").await.unwrap();
    assert_eq!(status.state, AuthStateView::Disconnected);
    assert_eq!(status.warnings, vec![ErrorCode::RevokeFailed]);
    assert_eq!(status.account_email, None);
    assert_eq!(status.scopes, None);
    assert!(
        env.vault
            .value(collabview_auth::REFRESH_TOKEN_KEY)
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_auth_017_expiry_comes_from_the_token_response_else_is_unknown() {
    let env = Env::new().await;
    env.write_config(true, true);
    let svc = env.services();
    let before = svc.auth_status("r").await.unwrap();
    assert_eq!(before.testing_expiry, None, "inconnue avant la connexion");
    drop(svc);
    let (svc, _events) = env.connected().await;
    let status = svc.auth_status("r").await.unwrap();
    let expiry = status
        .testing_expiry
        .expect("échéance connue après la connexion");
    // Réponse du point de jeton : prime sur la déclaration « Testing ».
    assert_eq!(expiry.source, ExpirySourceView::TokenResponse);
    assert_eq!(
        expiry.at,
        collabview_app::services::epoch_ms(
            test_epoch()
                + Duration::from_secs(collabview_testkit::oauth::REFRESH_TOKEN_EXPIRES_IN_S)
        )
    );
    // « Redémarrage » : ni réponse relue ni heure de connexion → inconnue.
    let restarted = env.services();
    let status = restarted.auth_status("r").await.unwrap();
    assert_eq!(status.state, AuthStateView::Connected);
    assert_eq!(status.testing_expiry, None);
    assert_eq!(
        status.account_email, None,
        "e-mail inconnu après redémarrage"
    );
    assert_eq!(status.scopes, None, "scopes inconnus après redémarrage");
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_auth_012_expiry_banner_from_24_hours_before_not_earlier() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    // Échéance : connexion + 604 799 s (J+7 moins 1 s).
    env.clock
        .jump_wall(time::Duration::days(6) - time::Duration::seconds(2));
    assert!(
        !svc.auth_status("r").await.unwrap().expiry_banner,
        "bandeau avant J+6"
    );
    env.clock.jump_wall(time::Duration::seconds(2));
    assert!(
        svc.auth_status("r").await.unwrap().expiry_banner,
        "pas de bandeau à J+6"
    );
}

/// Cas limites du bandeau d'échéance (EXF-AUTH-012), échéance donnée par
/// Google à un rafraîchissement : 25 h → pas de bandeau ; 24 h pile → bandeau.
#[tokio::test(flavor = "multi_thread")]
async fn partial_auth_012_expiry_banner_at_25_hours_no_then_at_exactly_24_hours_yes() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    env.oauth.set_refresh_token_expires_in(Some(25 * 3600));
    // Jeton court expiré (horloges murale et monotone avancées) : la
    // lecture suivante rafraîchit, l'échéance est relue.
    env.clock.advance(Duration::from_secs(2 * 3600));
    svc.catalog_get(true, "r").await.unwrap();
    let status = svc.auth_status("r").await.unwrap();
    assert!(status.testing_expiry.is_some(), "{status:?}");
    assert!(!status.expiry_banner, "bandeau à 25 h de l'échéance");
    // Une seconde avant 24 h : toujours rien ; à 24 h pile : bandeau.
    env.clock
        .jump_wall(time::Duration::hours(1) - time::Duration::seconds(1));
    assert!(
        !svc.auth_status("r").await.unwrap().expiry_banner,
        "bandeau à 24 h + 1 s"
    );
    env.clock.jump_wall(time::Duration::seconds(1));
    assert!(
        svc.auth_status("r").await.unwrap().expiry_banner,
        "pas de bandeau à 24 h pile"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_auth_004_unusable_system_vault_is_a_state_not_an_error() {
    let env = Env::new().await;
    env.write_config(true, false);
    let svc = env.services_with(Backend::Live(Box::new(|| {
        Err(AdapterError::Vault(VaultUnavailableCause::Locked))
    })));
    let status = svc.auth_status("r").await.unwrap();
    assert_eq!(status.state, AuthStateView::VaultUnavailable);
    assert_eq!(
        status.vault_cause,
        Some(collabview_app::views::VaultCauseView::Locked)
    );
    let e = svc.catalog_get(true, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::VaultLocked);
}

// --- Artefact instrumenté sans doublure (ENF-TST-010) ---

#[tokio::test(flavor = "multi_thread")]
async fn partial_tst_010_instrumented_build_without_fakes_starts_without_any_service() {
    let env = Env::new().await;
    env.write_config(true, false);
    let svc = env.services_with(backend_for(&Fakes::default()));
    for e in [
        svc.auth_status("r").await.unwrap_err(),
        svc.auth_start_login(&Browser::default(), "r")
            .await
            .unwrap_err(),
        svc.auth_logout("r").await.unwrap_err(),
        svc.catalog_get(true, "r").await.unwrap_err(),
        svc.runtime_list("r").await.unwrap_err(),
    ] {
        assert_eq!(e.code, ErrorCode::TestBuildNoServices);
    }
    // Aucun appel réseau, aucun accès au coffre.
    assert!(env.colab.requests().is_empty());
    assert!(env.oauth.calls().is_empty());
    assert_eq!(env.vault.calls(), 0);
    // Ce qui n'en a pas besoin fonctionne.
    assert_eq!(svc.settings_get("r").unwrap().client_id, FAKE_CLIENT_ID);
    let report = svc.doctor_run(Ok("120.0"), "r").await.unwrap();
    let vault = report.checks.iter().find(|c| c.id == "vault").unwrap();
    assert_eq!(vault.status, CheckStatusView::Error);
    assert!(
        vault.detail.contains("TEST_BUILD_NO_SERVICES"),
        "{}",
        vault.detail
    );
}

// --- Lecture seule de Colab ---

#[tokio::test(flavor = "multi_thread")]
async fn partial_rtm_001_catalog_has_three_types_one_not_eligible_with_rate_and_source() {
    let env = Env::new().await;
    env.colab.set_tier("SUBSCRIPTION_TIER_PRO");
    env.colab.set_specs(three_specs());
    let (svc, _events) = env.connected().await;
    let cat = svc.catalog_get(false, "r").await.unwrap();
    assert_eq!(cat.subscription, "SUBSCRIPTION_TIER_PRO");
    assert_eq!(cat.stale, None);
    let rows: Vec<Row<'_>> = cat
        .specs
        .iter()
        .map(|s| {
            (
                s.accelerator.as_str(),
                s.eligible,
                s.rate.as_ref().map(|r| (r.cu_per_hour, r.source)),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("T4", true, Some((1.24, RateSourceView::UnverifiedDefault))),
            (
                "A100",
                true,
                Some((8.16, RateSourceView::UnverifiedDefault))
            ),
            ("V5E1", false, None),
        ]
    );
    assert_eq!(cat.specs[2].variant, "VARIANT_TPU");
    assert_eq!(cat.specs[1].shape, "SHAPE_HIGHMEM");
    // Sans `refresh` : le catalogue en mémoire, sans nouvel appel.
    let calls = env.colab.requests_for(Route::RuntimeSpecs).len();
    svc.catalog_get(false, "r").await.unwrap();
    assert_eq!(env.colab.requests_for(Route::RuntimeSpecs).len(), calls);
    // Aucune écriture sur Colab.
    assert!(env.colab.requests_for(Route::CreateRuntime).is_empty());
    assert!(env.colab.requests_for(Route::DeleteRuntime).is_empty());
}

fn unavailable() -> Fault {
    Fault::Status {
        http: 503,
        status: "UNAVAILABLE",
        retry_after: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn enf_res_001_offline_data_is_served_with_its_age_and_the_error() {
    let env = Env::new().await;
    env.colab.set_specs(three_specs());
    env.colab.add_runtime("rt-1");
    let (svc, _events) = env.connected().await;
    let fresh = svc.catalog_get(true, "r").await.unwrap();
    let listed = svc.runtime_list("r").await.unwrap();
    assert_eq!(listed.items.len(), 1);
    env.clock.advance(Duration::from_secs(120));
    env.colab.inject(Route::Subscription, unavailable(), 10);
    env.colab.inject(Route::ListRuntimes, unavailable(), 10);
    let stale = svc.catalog_get(true, "r2").await.unwrap();
    assert_eq!(stale.fetched_at, fresh.fetched_at, "âge perdu");
    assert_eq!(stale.specs, fresh.specs);
    let e = stale.stale.expect("hors ligne non signalé");
    assert_eq!(e.code, ErrorCode::ColabUnavailable);
    assert_eq!(e.correlation_id, "r2");
    let stale = svc.runtime_list("r3").await.unwrap();
    assert_eq!(stale.fetched_at, listed.fetched_at);
    assert_eq!(
        stale.items, listed.items,
        "coût compté au-delà de la dernière lecture"
    );
    assert_eq!(stale.stale.unwrap().code, ErrorCode::ColabUnavailable);
    // Jamais lu : l'erreur, sans données inventées.
    let cold = env.services();
    let e = cold.catalog_get(true, "r4").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ColabUnavailable);
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_cst_001_runtimes_and_daily_usage_carry_minimum_and_rate_source() {
    let env = Env::new().await;
    env.colab.add_runtime("rt-1");
    let (svc, _events) = env.connected().await;
    let first = svc.runtime_list("r").await.unwrap();
    let rt = &first.items[0];
    assert_eq!(rt.id, "rt-1");
    assert!(rt.minimum, "coût d'un runtime découvert : minimum");
    assert_eq!(rt.estimated_cu, Some(0.0));
    // Une heure plus tard, au taux de son accélérateur (runtime CPU du faux
    // Colab : `NONE`, 0,08 CU/h, défaut non vérifié).
    env.clock.advance(Duration::from_secs(3600));
    let later = svc.runtime_list("r").await.unwrap();
    let rt = &later.items[0];
    assert_eq!(rt.accelerator, "NONE");
    assert_eq!(rt.first_seen_at, first.items[0].first_seen_at);
    let rate = rt.rate.as_ref().unwrap();
    assert_eq!(
        (rate.cu_per_hour, rate.source),
        (0.08, RateSourceView::UnverifiedDefault)
    );
    let cu = rt.estimated_cu.unwrap();
    assert!((cu - 0.08).abs() < 1e-9, "{cu}");
    // Consommation du jour (UTC ici) : même estimation, « ≥ ».
    let day = format!("{}", test_epoch().date());
    let summary = svc.usage_summary(&day, "r").await.unwrap();
    assert!(
        (summary.consumed.known_cu - 0.08).abs() < 1e-9,
        "{summary:?}"
    );
    assert!(summary.consumed.minimum);
    assert_eq!(
        summary.rate_sources,
        vec![RateSourceView::UnverifiedDefault]
    );
    // Sans base (services sans pilotage) : aucun solde ; le solde saisi et
    // historisé en base est prouvé par `exf_cst_005_*` (tests/data.rs).
    assert_eq!(summary.balance, None);
}

/// Boîtes natives jamais attendues par ces tests.
struct NoDialogs;

#[async_trait::async_trait]
impl collabview_app::pilot_host::DialogPresenter for NoDialogs {
    async fn confirm(&self, _: collabview_app::pilot_host::DialogText) -> Result<bool, String> {
        Err("hors sujet".to_owned())
    }
    async fn choose_exit(
        &self,
        _: collabview_app::pilot_host::DialogText,
    ) -> Result<collabview_app::pilot_host::ExitChoice, String> {
        Err("hors sujet".to_owned())
    }
    async fn inform(&self, _: collabview_app::pilot_host::DialogText) -> Result<(), String> {
        Err("hors sujet".to_owned())
    }
}

/// EXF-CST-005 (jalon 4) : deux saisies → deux `usage_sample` `manual` en
/// base, gardées après un redémarrage ; solde estimé = dernière saisie −
/// CU estimés depuis sa date (runtime CPU du faux Colab, 0,08 CU/h).
#[tokio::test(flavor = "multi_thread")]
async fn exf_cst_005_two_entries_give_two_manual_samples_and_balance_from_latest() {
    use collabview_app::pilot_host::{DialogLang, DialogPresenter, NativeConfirm, SharedLang};
    let env = Env::new().await;
    env.write_config(true, false);
    std::fs::create_dir_all(env.dir.path().join("data")).unwrap();
    let with_base = || {
        let mut init = env.init(env.backend());
        let presenter: Arc<dyn DialogPresenter> = Arc::new(NoDialogs);
        let lang = SharedLang::new(DialogLang::Fr);
        init.pilot = Some(collabview_app::services::PilotInit {
            config_dir: env.dir.path().to_path_buf(),
            data_dir: env.dir.path().join("data"),
            confirm: Arc::new(NativeConfirm::new(Arc::clone(&presenter), lang.clone())),
            presenter,
            lang,
        });
        AppServices::new(init)
    };
    env.colab.add_runtime("rt-1");
    let (svc, _events) = env.connect(with_base()).await;
    svc.runtime_list("r").await.unwrap();
    let day = format!("{}", test_epoch().date());
    assert_eq!(svc.usage_summary(&day, "r").await.unwrap().balance, None);
    let first = svc.usage_record_balance(80.0, "r").await.unwrap();
    env.clock.advance(Duration::from_secs(1800));
    let second = svc.usage_record_balance(50.0, "r").await.unwrap();
    assert!(second.recorded_at > first.recorded_at);
    env.clock.advance(Duration::from_secs(3600));
    svc.runtime_list("r").await.unwrap();
    let balance = svc.usage_summary(&day, "r").await.unwrap().balance.unwrap();
    assert_eq!(balance.entered_cu, 50.0, "dernière saisie");
    assert_eq!(balance.entered_at, second.recorded_at);
    assert!(
        (balance.remaining_cu - (50.0 - 0.08)).abs() < 1e-9,
        "{balance:?}"
    );
    drop(svc);
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Historisées : deux lignes `manual` en base.
    let c = rusqlite::Connection::open(
        env.dir
            .path()
            .join("data")
            .join(collabview_store::MAIN_FILE),
    )
    .unwrap();
    let rows: Vec<(f64, String)> = c
        .prepare("SELECT balance_cu, source FROM usage_sample ORDER BY taken_at")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![(80.0, "manual".to_owned()), (50.0, "manual".to_owned())]
    );
}

/// EXF-CST-004, partie du jalon 3 (critère découpé le 2026-12-12) : sur
/// des données construites (deux runtimes CPU du faux Colab, 0,08 CU/h,
/// fuseau fixe UTC+10, horloge simulée), la consommation estimée est rendue
/// par runtime (`runtime_list`) et par **jour local** (`usage_summary`) :
/// un runtime qui passe minuit local est réparti entre les deux jours, et
/// la somme des jours vaut la somme des runtimes. Partie « par run » : jalon 5.
#[tokio::test(flavor = "multi_thread")]
async fn exf_cst_004_estimated_usage_per_runtime_and_per_local_day_on_constructed_data() {
    let env = Env::new().await;
    env.write_config(true, false);
    let mut init = env.init(env.backend());
    init.local_offset_at = |_| Ok(time::UtcOffset::from_hms(10, 0, 0).unwrap());
    let (svc, _events) = env.connect(AppServices::new(init)).await;
    // 2026-12-11 08:00 UTC = 18:00 locale : rt-1 vu.
    assert_eq!(test_epoch().hour(), 8);
    env.colab.add_runtime("rt-1");
    svc.runtime_list("r").await.unwrap();
    // 21:00 locale : rt-2 vu.
    env.clock.advance(Duration::from_secs(3 * 3600));
    env.colab.add_runtime("rt-2");
    svc.runtime_list("r").await.unwrap();
    // 02:00 locale le lendemain.
    env.clock.advance(Duration::from_secs(5 * 3600));
    let list = svc.runtime_list("r").await.unwrap();
    let cu = |id: &str| {
        list.items
            .iter()
            .find(|i| i.id == id)
            .and_then(|i| i.estimated_cu)
            .unwrap()
    };
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(close(cu("rt-1"), 8.0 * 0.08), "rt-1 : {}", cu("rt-1"));
    assert!(close(cu("rt-2"), 5.0 * 0.08), "rt-2 : {}", cu("rt-2"));
    // Jour local du 11 : 6 h de rt-1 et 3 h de rt-2 ; du 12 : 2 h chacun.
    let d11 = svc.usage_summary("2026-12-11", "r").await.unwrap();
    let d12 = svc.usage_summary("2026-12-12", "r").await.unwrap();
    assert!(close(d11.consumed.known_cu, 9.0 * 0.08), "{d11:?}");
    assert!(close(d12.consumed.known_cu, 4.0 * 0.08), "{d12:?}");
    assert!(close(
        d11.consumed.known_cu + d12.consumed.known_cu,
        cu("rt-1") + cu("rt-2")
    ));
    assert_eq!(d11.day, "2026-12-11");
    // Veille locale : rien.
    let d10 = svc.usage_summary("2026-12-10", "r").await.unwrap();
    assert_eq!(d10.consumed.known_cu, 0.0, "{d10:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_ipc_001_usage_inputs_out_of_bounds_are_invalid_input() {
    let env = Env::new().await;
    env.write_config(true, false);
    let svc = env.services();
    for bad in [-1.0, f64::NAN, f64::INFINITY, 1_000_000.5] {
        let e = svc.usage_record_balance(bad, "r").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput, "{bad}");
    }
    for bad in [
        "2026-13-01",
        "2026-02-30",
        "26-01-01",
        "2026-1-01",
        "x",
        "2026-01-01T00",
    ] {
        let e = svc.usage_summary(bad, "r").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput, "{bad}");
    }
    let e = svc
        .settings_save(
            &SettingsSaveInput {
                testing_project: None,
            },
            "r",
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
}

// --- Diagnostic ---

#[tokio::test(flavor = "multi_thread")]
async fn exf_diag_001_app_reports_the_webview_version_ok_and_unreadable() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    let report = svc.doctor_run(Ok("143.0.3650.75"), "r").await.unwrap();
    let version = &report.checks[0];
    assert_eq!(version.id, "version");
    assert_eq!(version.status, CheckStatusView::Info);
    assert!(
        version.detail.contains("webview 143.0.3650.75"),
        "{}",
        version.detail
    );
    let oauth = report.checks.iter().find(|c| c.id == "oauth").unwrap();
    assert_eq!(oauth.status, CheckStatusView::Ok, "{}", oauth.detail);
    // Lecture impossible : avertissement, jamais une version supposée.
    let report = svc.doctor_run(Err("WebView2 absent"), "r").await.unwrap();
    let version = &report.checks[0];
    assert_eq!(version.status, CheckStatusView::Warn);
    assert!(
        version.detail.contains("illisible (WebView2 absent)"),
        "{}",
        version.detail
    );
    assert!(report.exit_code >= 1);
    // Aucune donnée personnelle dans le rapport copiable.
    let wire = serde_json::to_string(&report).unwrap();
    assert!(!wire.contains(FAKE_ACCOUNT_EMAIL));
}

// --- Relecture du lot 2b-2a (Reviewer/Réfuteur) ---

fn redirect_of(url: &str) -> String {
    reqwest::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "redirect_uri")
        .map(|(_, v)| v.into_owned())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn client_file_over_64_kib_is_refused_even_if_valid_json() {
    let env = Env::new().await;
    env.write_config(false, false);
    env.vault.remove(collabview_auth::CLIENT_SECRET_KEY);
    let svc = env.services();
    let path = env.dir.path().join("gros.json");
    // JSON valide d'un client « Desktop », rembourré au-delà de 64 Kio :
    // seule la borne de taille peut le refuser.
    let body = json!({"installed": {"client_id": FAKE_CLIENT_ID,
        "client_secret": FAKE_CLIENT_SECRET, "pad": "x".repeat(70 * 1024)}});
    std::fs::write(&path, body.to_string()).unwrap();
    let before = std::fs::read(env.config_path()).unwrap();
    let e = svc
        .auth_import_client_file(Some(&path), "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::ClientFileInvalid);
    assert!(e.params["detail"].contains("64 Kio"), "{e:?}");
    assert_eq!(std::fs::read(env.config_path()).unwrap(), before);
    assert_eq!(env.vault.value(collabview_auth::CLIENT_SECRET_KEY), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_save_is_written_and_replaces_the_config_in_memory() {
    let env = Env::new().await;
    env.write_config(true, false);
    let svc = env.services();
    assert!(!svc.settings_get("r").unwrap().testing_project);
    let saved = svc
        .settings_save(
            &SettingsSaveInput {
                testing_project: Some(true),
            },
            "r",
        )
        .await
        .unwrap();
    assert!(saved.testing_project);
    assert!(
        svc.settings_get("r").unwrap().testing_project,
        "configuration en mémoire non remplacée"
    );
    let text = std::fs::read_to_string(env.config_path()).unwrap();
    assert!(text.contains("testing_project = true"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn importing_another_client_while_connected_revokes_the_old_clients_token() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    assert_eq!(env.oauth.live_refresh_tokens().len(), 1);
    let file = client_file(
        &env,
        "autre.json",
        "999-autre.apps.googleusercontent.com",
        "autre-secret",
    );
    let out = svc.auth_import_client_file(Some(&file), "r").await.unwrap();
    assert_eq!(out.status.state, AuthStateView::Disconnected, "{out:?}");
    assert_eq!(env.vault.value(collabview_auth::REFRESH_TOKEN_KEY), None);
    assert!(
        env.oauth.live_refresh_tokens().is_empty(),
        "jeton de l'ancien client abandonné vivant"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_start_logins_leave_a_single_listener_open() {
    let env = Env::new().await;
    env.write_config(true, false);
    let svc = env.services();
    let (b1, b2) = (Browser::default(), Browser::default());
    let (r1, r2) = tokio::join!(
        svc.auth_start_login(&b1, "a"),
        svc.auth_start_login(&b2, "b")
    );
    r1.unwrap();
    r2.unwrap();
    let current = svc.authorize_url("r").unwrap().unwrap();
    let stale = if current == b1.last() {
        b2.last()
    } else {
        b1.last()
    };
    let stale_redirect = redirect_of(&stale);
    // Fermée : plus aucune réponse de l'écoute de rappel (page « Requête
    // refusée » à une requête sans code). Le port libéré peut être repris
    // par un autre serveur de la suite (tests en parallèle) : une réponse
    // d'un autre serveur, ou une erreur de connexion, prouvent la fermeture.
    let mut closed = false;
    for _ in 0..100 {
        let from_callback = match http().get(&stale_redirect).send().await {
            Err(_) => false,
            Ok(r) => r.text().await.is_ok_and(|b| b.contains("Requête refusée")),
        };
        if !from_callback {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(closed, "écoute de la connexion remplacée toujours ouverte");
}

// --- Passe 2 : import en deux phases, jour local, concurrence ---

fn other_client(env: &Env) -> std::path::PathBuf {
    client_file(
        env,
        "autre.json",
        "999-autre.apps.googleusercontent.com",
        "autre-secret",
    )
}

/// Import en deux phases : le renommage de `config.toml` échoue après
/// l'écriture du coffre ; l'ancien secret est remis, la configuration
/// est inchangée et l'ancien client reste utilisable.
#[tokio::test(flavor = "multi_thread")]
async fn import_with_failed_config_rename_restores_the_old_secret_and_keeps_the_old_client() {
    let env = Env::new().await;
    env.write_config(true, false);
    let mut init = env.init(env.backend());
    init.config_rename = Arc::new(|_: &Path, _: &Path| Err(std::io::Error::other("disque plein")));
    let (svc, _events) = env.connect(AppServices::new(init)).await;
    let before = std::fs::read(env.config_path()).unwrap();
    let e = svc
        .auth_import_client_file(Some(&other_client(&env)), "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::ConfigIo, "{e:?}");
    let detail = e.params.get("detail").cloned().unwrap_or_default();
    assert!(
        !detail.contains("autre-secret") && !detail.contains("GOCSPX"),
        "{detail}"
    );
    assert_eq!(
        env.vault
            .value(collabview_auth::CLIENT_SECRET_KEY)
            .as_deref(),
        Some(FAKE_CLIENT_SECRET)
    );
    assert_eq!(std::fs::read(env.config_path()).unwrap(), before);
    let status = svc.auth_status("r").await.unwrap();
    assert_eq!(status.state, AuthStateView::Connected, "{status:?}");
    assert_eq!(env.oauth.live_refresh_tokens().len(), 1);
    // L'ancien client sert encore : appel Colab avec rafraîchissement.
    env.clock.advance(Duration::from_secs(2 * 3600));
    svc.runtime_list("r").await.unwrap();
}

/// Renommage en échec puis restauration impossible (coffre verrouillé
/// entre-temps) : l'erreur le dit explicitement, sans secret.
#[tokio::test(flavor = "multi_thread")]
async fn import_whose_secret_restore_also_fails_says_so_explicitly() {
    let env = Env::new().await;
    env.write_config(true, false);
    let mut init = env.init(env.backend());
    let vault = env.vault.clone();
    init.config_rename = Arc::new(move |_: &Path, _: &Path| {
        vault.set_mode(VaultMode::Locked);
        Err(std::io::Error::other("disque plein"))
    });
    let (svc, _events) = env.connect(AppServices::new(init)).await;
    let e = svc
        .auth_import_client_file(Some(&other_client(&env)), "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::ConfigIo, "{e:?}");
    let detail = e.params.get("detail").cloned().unwrap_or_default();
    assert!(detail.contains("non restauré"), "{detail}");
    assert!(!detail.contains("autre-secret"), "{detail}");
}

/// Paris : passage à l'heure d'été le 2026-03-29 à 01:00 UTC, retour le
/// 2026-10-25 à 01:00 UTC.
fn utc(month: time::Month, day: u8, hour: u8) -> time::UtcDateTime {
    time::UtcDateTime::new(
        time::Date::from_calendar_date(2026, month, day).unwrap(),
        time::Time::from_hms(hour, 0, 0).unwrap(),
    )
}

fn paris(at: time::OffsetDateTime) -> Result<time::UtcOffset, String> {
    let summer_from = utc(time::Month::March, 29, 1);
    let summer_to = utc(time::Month::October, 25, 1);
    let at = at.to_utc();
    let hours = if at >= summer_from && at < summer_to {
        2
    } else {
        1
    };
    Ok(time::UtcOffset::from_hms(hours, 0, 0).unwrap())
}

#[test]
fn local_day_spans_23_hours_on_spring_dst_and_25_hours_on_autumn_dst() {
    let hours = |day: &str| {
        let (from, to) = local_day_window(day, paris).unwrap();
        (to - from).whole_hours()
    };
    assert_eq!(hours("2026-03-29"), 23);
    assert_eq!(hours("2026-10-25"), 25);
    assert_eq!(hours("2026-06-01"), 24);
    let (from, _) = local_day_window("2026-03-29", paris).unwrap();
    assert_eq!(from, utc(time::Month::March, 28, 23));
    let (from, to) = local_day_window("2026-10-25", paris).unwrap();
    assert_eq!(from, utc(time::Month::October, 24, 22));
    assert_eq!(to, utc(time::Month::October, 25, 23));
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_summary_with_unknown_local_offset_is_local_offset_unknown() {
    let env = Env::new().await;
    env.write_config(true, false);
    let mut init = env.init(env.backend());
    init.local_offset_at = |_| Err("fuseau illisible".to_owned());
    let svc = AppServices::new(init);
    let e = svc.usage_summary("2026-06-01", "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::LocalOffsetUnknown, "{e:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_summary_of_a_future_day_is_zero() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    env.colab.add_runtime("rt-1");
    svc.runtime_list("r").await.unwrap();
    env.clock.advance(Duration::from_secs(3600));
    let tomorrow = format!(
        "{}",
        test_epoch().date().next_day().unwrap().next_day().unwrap()
    );
    let summary = svc.usage_summary(&tomorrow, "r").await.unwrap();
    assert_eq!(summary.consumed.known_cu, 0.0, "{summary:?}");
    assert_eq!(summary.consumed.unknown_rate_runtimes, 0, "{summary:?}");
}

/// `settings_save` et import en même temps : aucune écriture perdue.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_settings_save_and_import_lose_no_write() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    let file = other_client(&env);
    let input = SettingsSaveInput {
        testing_project: Some(false),
    };
    let (saved, imported) = tokio::join!(
        svc.settings_save(&input, "a"),
        svc.auth_import_client_file(Some(&file), "b")
    );
    saved.unwrap();
    imported.unwrap();
    let loaded = config::load(&env.config_path(), Vec::new()).unwrap();
    assert_eq!(
        loaded.config.oauth.client_id,
        "999-autre.apps.googleusercontent.com"
    );
    assert!(!loaded.config.oauth.testing_project);
    let settings = svc.settings_get("r").unwrap();
    assert_eq!(settings.client_id, "999-autre.apps.googleusercontent.com");
    assert!(!settings.testing_project);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_doctor_runs_give_the_same_lines() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    std::fs::create_dir_all(env.dir.path().join("data")).unwrap();
    let (a, b) = tokio::join!(
        svc.doctor_run(Ok("130.0"), "a"),
        svc.doctor_run(Ok("130.0"), "b")
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let lines = |r: &collabview_app::views::DoctorReport| {
        r.checks
            .iter()
            .map(|l| (l.id.clone(), l.status))
            .collect::<Vec<_>>()
    };
    assert_eq!(lines(&a), lines(&b));
    assert!(
        lines(&a).iter().all(|(_, s)| *s != CheckStatusView::Error),
        "{a:?}"
    );
}

/// `runtime_list` en vol pendant un import qui change le client : l'appel
/// finit proprement sans rien garder de l'ancien compte ; ensuite, ni
/// runtimes ni catalogue de l'ancien client ne sont servis hors ligne (un
/// nouveau client peut être un autre compte).
#[tokio::test(flavor = "multi_thread")]
async fn runtime_list_in_flight_during_an_import_ends_cleanly() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    env.colab.set_specs(three_specs());
    svc.catalog_get(false, "r").await.unwrap();
    env.colab.add_runtime("rt-1");
    svc.runtime_list("r").await.unwrap();
    env.colab.inject(
        Route::ListRuntimes,
        Fault::Delay(Duration::from_millis(1500)),
        1,
    );
    let file = other_client(&env);
    let listing = {
        let svc = Arc::clone(&svc);
        tokio::spawn(async move { svc.runtime_list("a").await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let out = svc.auth_import_client_file(Some(&file), "b").await.unwrap();
    assert_eq!(out.status.state, AuthStateView::Disconnected);
    let e = listing.await.unwrap().unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConnected, "{e:?}");
    let e = svc.runtime_list("r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConnected, "{e:?}");
    let e = svc.catalog_get(false, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConnected, "{e:?}");
}

/// `auth_logout` garde le même client : les données hors ligne restent
/// servies, marquées `stale` (EXF-RES-001).
#[tokio::test(flavor = "multi_thread")]
async fn logout_keeps_offline_runtimes_and_catalog_of_the_same_client() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    env.colab.set_specs(three_specs());
    svc.catalog_get(false, "r").await.unwrap();
    env.colab.add_runtime("rt-1");
    svc.runtime_list("r").await.unwrap();
    svc.auth_logout("r").await.unwrap();
    let list = svc.runtime_list("r").await.unwrap();
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.stale.unwrap().code, ErrorCode::NotConnected);
    let catalog = svc.catalog_get(true, "r").await.unwrap();
    assert_eq!(catalog.stale.unwrap().code, ErrorCode::NotConnected);
}

// --- Lot 2b-2b : bandeaux et événements des écrans ---

fn notice_codes(env: &Env) -> Vec<ErrorCode> {
    env.notices.snapshot().iter().map(|n| n.code).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn enf_res_002_app_emits_auth_state_and_raises_its_banner_on_reauth_required() {
    let env = Env::new().await;
    let (svc, events) = env.connected().await;
    let before = events.0.lock().unwrap().len();
    // Jeton d'accès expiré, jeton de rafraîchissement refusé : `invalid_grant`.
    for token in env.oauth.live_refresh_tokens() {
        env.oauth.invalidate_refresh_token(&token);
    }
    env.clock.advance(Duration::from_secs(2 * 3600));
    let e = svc.runtime_list("r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ReauthRequired, "{e:?}");
    let status = events.wait_for(before + 1).await;
    assert_eq!(status.state, AuthStateView::ReauthRequired, "{status:?}");
    assert_eq!(notice_codes(&env), vec![ErrorCode::ReauthRequired]);
    let n = &env.notices.snapshot()[0];
    assert_eq!(n.message_key, "notice.REAUTH_REQUIRED");
}

#[tokio::test(flavor = "multi_thread")]
async fn enf_res_001_offline_banner_is_raised_by_a_failed_read_and_cleared_by_a_success() {
    let env = Env::new().await;
    let (svc, _events) = env.connected().await;
    svc.catalog_get(true, "r").await.unwrap();
    assert!(notice_codes(&env).is_empty());
    env.colab.inject(Route::Subscription, unavailable(), 10);
    let stale = svc.catalog_get(true, "r2").await.unwrap();
    assert!(stale.stale.is_some());
    assert_eq!(notice_codes(&env), vec![ErrorCode::ColabUnavailable]);
    // Une erreur sans rapport avec le réseau ne lève ni n'active le bandeau.
    env.colab.inject(
        Route::ListRuntimes,
        Fault::Status {
            http: 403,
            status: "PERMISSION_DENIED",
            retry_after: None,
        },
        1,
    );
    svc.runtime_list("r3").await.unwrap_err();
    assert_eq!(notice_codes(&env), vec![ErrorCode::ColabUnavailable]);
    // Réseau revenu : lecture réussie, bandeau retiré.
    svc.runtime_list("r4").await.unwrap();
    assert!(notice_codes(&env).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_ui_004_vault_banner_stays_while_the_vault_is_absent_and_goes_when_it_returns() {
    let env = Env::new().await;
    env.write_config(true, false);
    let file = env.dir.path().join("coffre.txt");
    std::fs::write(&file, "").unwrap();
    let marker = env.dir.path().join("coffre.txt.absent");
    std::fs::write(&marker, "").unwrap();
    let fakes = Fakes {
        colab_url: Some(env.colab.base_url()),
        oauth_url: Some(env.oauth.base_url()),
        vault: Some(file.to_str().unwrap().to_owned()),
    };
    let svc = env.services_with(backend_for(&fakes));
    let status = svc.auth_status("r").await.unwrap();
    assert_eq!(status.state, AuthStateView::VaultUnavailable);
    assert_eq!(notice_codes(&env), vec![ErrorCode::VaultUnavailable]);
    // Toujours absent : un seul bandeau, jamais dupliqué.
    svc.auth_status("r").await.unwrap();
    assert_eq!(notice_codes(&env), vec![ErrorCode::VaultUnavailable]);
    // Composant revenu : nouvelle ouverture, bandeau retiré.
    std::fs::remove_file(&marker).unwrap();
    let status = svc.auth_status("r").await.unwrap();
    assert_eq!(status.state, AuthStateView::Disconnected, "{status:?}");
    assert!(notice_codes(&env).is_empty());
}

#[test]
fn partial_ui_007_colab_error_carries_reason_masked_message_and_http_status() {
    use collabview_core::colab::{ColabError, ColabMessage};
    let e = collabview_app::services::colab_error(
        &ColabError::FailedPrecondition {
            reason: Some("NO_RUNTIMES".to_owned()),
            message: Some(ColabMessage::new(
                "assign quota exhausted (gaiaID=123456789 variant=DEFAULT)".to_owned(),
            )),
        },
        "r",
    );
    assert_eq!(e.code, ErrorCode::ColabFailedPrecondition);
    assert_eq!(e.params["reason"], "NO_RUNTIMES");
    assert_eq!(
        e.params["message"],
        "assign quota exhausted (gaiaID=<masqué> variant=DEFAULT)"
    );
    let all = serde_json::to_string(&e).unwrap();
    assert!(!all.contains("123456789"), "{all}");
    let e = collabview_app::services::colab_error(
        &ColabError::Unavailable {
            http_status: Some(503),
        },
        "r",
    );
    assert_eq!(e.params["http_status"], "503");
    let e = collabview_app::services::colab_error(
        &ColabError::Rejected {
            http_status: Some(400),
            rpc_code: None,
            status: Some("INVALID_ARGUMENT".to_owned()),
            reason: None,
        },
        "r",
    );
    assert_eq!(e.params["status"], "INVALID_ARGUMENT");
    assert_eq!(e.params["http_status"], "400");
    assert!(!e.params.contains_key("reason"));
}
