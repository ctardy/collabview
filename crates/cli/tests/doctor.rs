//! `doctor` partagé (`collabview-engine::doctor`) avec le vrai `ColabClient`
//! contre le faux Colab (EXF-DIAG-001 à 003, ENF-RES-009 ligne `doctor`).
//!
//! EXF-DIAG-001 exige « cas OK et cas d'erreur de chaque ligne » : au
//! jalon 2, les lignes base de données, garde-fous, webview (CLI) et canal
//! de mise à jour sont sans objet ; d'où le préfixe `partial_`.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use collabview_colab::{ClientConfig, ColabClient, ColabEndpoint, HttpFactory, contract};
use collabview_core::auth::{AuthState, VaultUnavailableCause};
use collabview_core::ports::{ColabControl, TokenProvider};
use collabview_engine::config::{self, LoadedConfig};
use collabview_engine::doctor::{
    AuthSnapshot, CheckLine, CheckStatus, Connection, DoctorInputs, DoctorReport, mask_home,
    probe_data_dir, run,
};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, FakeColab, Fault, Route, test_epoch};
use collabview_testkit::logs::LogCapture;
use collabview_testkit::tokens::FakeTokens;

struct Env {
    fake: FakeColab,
    client: Arc<ColabClient>,
    tmp: tempfile::TempDir,
    config: LoadedConfig,
}

fn fast() -> ClientConfig {
    let mut c = ClientConfig::default();
    c.retry.base = Duration::from_millis(1);
    c.retry.cap = Duration::from_millis(5);
    c.retry.max_attempts = 2;
    c.limits.per_minute = 1_000_000;
    c
}

async fn env() -> Env {
    let clock = SimClock::new(test_epoch());
    let fake = FakeColab::start(clock.clone()).await;
    let tokens: Arc<dyn TokenProvider> = Arc::new(FakeTokens::constant(DEFAULT_ACCESS_TOKEN));
    let client = ColabClient::new(
        &HttpFactory::new(&fast().timeouts).unwrap(),
        ColabEndpoint::loopback(&fake.base_url()).unwrap(),
        tokens,
        Arc::new(clock),
        fast(),
    )
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("data")).unwrap();
    let config = config::load(&tmp.path().join("config.toml"), std::iter::empty()).unwrap();
    Env {
        fake,
        client: Arc::new(client),
        tmp,
        config,
    }
}

fn connected() -> AuthSnapshot {
    AuthSnapshot {
        state: AuthState::Connected,
        client_id_configured: true,
    }
}

fn inputs<'a>(e: &'a Env, auth: AuthSnapshot, data_dir: &'a Path) -> DoctorInputs<'a> {
    DoctorInputs {
        version: "0.1.0",
        webview: None,
        config: Ok(&e.config),
        data_dir,
        home: Some(e.tmp.path()),
        connect: Some(Box::pin(connection(e, auth))),
        data_dir_probe: probe_data_dir,
        contract_revision: contract::CONTRACT_REVISION,
        timeout: Duration::from_secs(10),
        database: None,
    }
}

async fn connection(e: &Env, auth: AuthSnapshot) -> Result<Connection, String> {
    let colab: Arc<dyn ColabControl> = e.client.clone();
    Ok(Connection {
        auth,
        colab: Some(colab),
        skew: e.client.clock_skew_cell(),
    })
}

fn status(r: &DoctorReport, id: &str) -> CheckStatus {
    r.line(id)
        .unwrap_or_else(|| panic!("ligne {id} absente : {r:?}"))
        .status
}

fn detail<'r>(r: &'r DoctorReport, id: &str) -> &'r str {
    &r.line(id).unwrap().detail
}

const ALL_LINES: &[&str] = &[
    "version",
    "config",
    "data_dir",
    "database",
    "vault",
    "oauth",
    "subscription",
    "runtime_specs",
    "contract",
    "clock_skew",
    "runtimes",
    "updates",
];

#[tokio::test]
async fn partial_diag_001_every_line_of_the_table_ok_case() {
    let e = env().await;
    e.fake.add_runtime("rt1");
    let data = e.tmp.path().join("data");
    let r = run(inputs(&e, connected(), &data)).await;
    let ids: Vec<&str> = r.checks.iter().map(|c| c.id).collect();
    assert_eq!(ids, ALL_LINES);
    for id in [
        "config",
        "data_dir",
        "vault",
        "oauth",
        "subscription",
        "runtime_specs",
        "clock_skew",
        "runtimes",
    ] {
        assert_eq!(status(&r, id), CheckStatus::Ok, "{id} : {}", detail(&r, id));
    }
    assert_eq!(status(&r, "version"), CheckStatus::Info);
    assert_eq!(status(&r, "contract"), CheckStatus::Info);
    assert!(detail(&r, "contract").contains(contract::CONTRACT_REVISION));
    assert!(detail(&r, "subscription").contains("SUBSCRIPTION_TIER_PRO"));
    // Les 11 types du jalon 0, dont H100 sans `eligible` (non éligible).
    assert!(
        detail(&r, "runtime_specs").contains("11 types, 10 éligibles"),
        "{}",
        detail(&r, "runtime_specs")
    );
    assert!(detail(&r, "runtimes").contains("1 actif"));
    assert_eq!(status(&r, "database"), CheckStatus::NotApplicable);
    assert_eq!(r.exit_code(), 0, "{}", r.to_text());
}

#[tokio::test]
async fn partial_diag_001_every_applicable_line_error_case() {
    let e = env().await;
    // Configuration refusée : la ligne nomme l'erreur et la clé.
    let bad = e.tmp.path().join("bad.toml");
    std::fs::write(&bad, "[guards]\nidle_timeout_min = \"x\"\n").unwrap();
    let cfg_err = config::load(&bad, std::iter::empty()).unwrap_err();
    let missing = e.tmp.path().join("absent");
    e.fake.inject(
        Route::Subscription,
        Fault::Status {
            http: 500,
            status: "INTERNAL",
            retry_after: None,
        },
        10,
    );
    e.fake.inject(
        Route::RuntimeSpecs,
        Fault::Status {
            http: 500,
            status: "INTERNAL",
            retry_after: None,
        },
        10,
    );
    e.fake.inject(
        Route::ListRuntimes,
        Fault::Status {
            http: 500,
            status: "INTERNAL",
            retry_after: None,
        },
        10,
    );
    let mut i = inputs(
        &e,
        AuthSnapshot {
            state: AuthState::VaultUnavailable(VaultUnavailableCause::Missing),
            client_id_configured: true,
        },
        &missing,
    );
    i.config = Err(&cfg_err);
    let r = run(i).await;
    for id in [
        "config",
        "data_dir",
        "vault",
        "oauth",
        "subscription",
        "runtime_specs",
        "runtimes",
    ] {
        assert_eq!(
            status(&r, id),
            CheckStatus::Error,
            "{id} : {}",
            detail(&r, id)
        );
    }
    assert!(
        detail(&r, "config").contains("guards.idle_timeout_min"),
        "{}",
        detail(&r, "config")
    );
    assert!(detail(&r, "vault").contains("VAULT_UNAVAILABLE"));
    assert!(
        detail(&r, "subscription").contains("COLAB_UNAVAILABLE"),
        "{}",
        detail(&r, "subscription")
    );
    assert_eq!(r.exit_code(), 2);
}

#[tokio::test]
async fn partial_diag_001_oauth_needing_action_is_a_warning() {
    let e = env().await;
    let data = e.tmp.path().join("data");
    for (snap, needle) in [
        (
            AuthSnapshot {
                state: AuthState::NotConfigured,
                client_id_configured: false,
            },
            "NOT_CONFIGURED",
        ),
        (
            AuthSnapshot {
                state: AuthState::Disconnected,
                client_id_configured: true,
            },
            "disconnected",
        ),
        (
            AuthSnapshot {
                state: AuthState::ReauthRequired,
                client_id_configured: true,
            },
            "reauth_required",
        ),
    ] {
        let r = run(inputs(&e, snap, &data)).await;
        assert_eq!(status(&r, "oauth"), CheckStatus::Warn);
        assert!(
            detail(&r, "oauth").contains(needle),
            "{}",
            detail(&r, "oauth")
        );
        assert!(r.exit_code() >= 1);
    }
}

#[tokio::test]
async fn partial_diag_001_each_check_is_bounded_by_its_timeout() {
    let e = env().await;
    e.fake.inject(
        Route::Subscription,
        Fault::Delay(Duration::from_secs(30)),
        1,
    );
    let data = e.tmp.path().join("data");
    let mut i = inputs(&e, connected(), &data);
    i.timeout = Duration::from_millis(300);
    let t0 = std::time::Instant::now();
    let r = run(i).await;
    assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    assert_eq!(status(&r, "subscription"), CheckStatus::Error);
    assert!(
        detail(&r, "subscription").contains("délai"),
        "{}",
        detail(&r, "subscription")
    );
    // Les lignes suivantes ont quand même été exécutées.
    assert_eq!(status(&r, "runtime_specs"), CheckStatus::Ok);
}

#[tokio::test]
async fn enf_res_009_doctor_reports_a_ten_minute_clock_skew_as_a_warning() {
    let e = env().await;
    e.fake.set_server_clock_offset(-600);
    let data = e.tmp.path().join("data");
    let r = run(inputs(&e, connected(), &data)).await;
    assert_eq!(status(&r, "clock_skew"), CheckStatus::Warn);
    assert!(
        detail(&r, "clock_skew").contains("600"),
        "{}",
        detail(&r, "clock_skew")
    );
    assert_eq!(r.exit_code(), 1);
}

#[tokio::test]
async fn exf_diag_002_report_has_no_token_and_paths_start_with_tilde() {
    let e = env().await;
    e.fake.add_runtime("rt1");
    let data = e.tmp.path().join("data");
    let r = run(inputs(&e, connected(), &data)).await;
    let json = r.to_json();
    let text = r.to_text();
    for out in [&json, &text] {
        assert!(
            !out.contains(DEFAULT_ACCESS_TOKEN),
            "jeton OAuth dans le rapport"
        );
        assert!(
            !out.contains("jeton-proxy-factice"),
            "jeton court dans le rapport"
        );
        let home = e.tmp.path().display().to_string();
        assert!(!out.contains(&home), "chemin personnel complet : {out}");
    }
    assert!(
        detail(&r, "data_dir").starts_with("~"),
        "{}",
        detail(&r, "data_dir")
    );
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["checks"].as_array().unwrap().len(), ALL_LINES.len());
    assert_eq!(v["exit_code"], 0);
}

#[tokio::test]
async fn exf_diag_003_doctor_never_creates_or_deletes_a_runtime() {
    let e = env().await;
    e.fake.add_runtime("rt1");
    let data = e.tmp.path().join("data");
    run(inputs(&e, connected(), &data)).await;
    assert!(e.fake.requests_for(Route::CreateRuntime).is_empty());
    assert!(e.fake.requests_for(Route::DeleteRuntime).is_empty());
    assert!(e.fake.requests_for(Route::ListRuntimes).len() == 1);
}

#[tokio::test]
async fn enf_res_009_doctor_reports_an_unmeasured_skew_as_a_warning() {
    let e = env().await;
    e.fake.omit_date_header();
    let data = e.tmp.path().join("data");
    let r = run(inputs(&e, connected(), &data)).await;
    assert_eq!(status(&r, "clock_skew"), CheckStatus::Warn);
    assert!(
        detail(&r, "clock_skew").contains("non mesuré"),
        "{}",
        detail(&r, "clock_skew")
    );
}

/// Point d'injection : sonde du dossier de données bloquée 3 s.
fn stuck_probe(_dir: std::path::PathBuf) -> CheckLine {
    std::thread::sleep(Duration::from_secs(5));
    CheckLine {
        id: "data_dir",
        status: CheckStatus::Ok,
        detail: "réponse tardive, jamais attendue".to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_diag_001_a_blocked_synchronous_line_times_out_and_the_others_still_run() {
    let e = env().await;
    let data = e.tmp.path().join("data");
    let mut i = inputs(&e, connected(), &data);
    // Délai d'1 s par ligne : 300 ms faisaient échouer la ligne
    // « subscription » (faux serveur HTTP) sur un runner CI chargé
    // (CI du 2026-12-12). La sonde bloquée dort 5 s : la borne de 4 s
    // prouve qu'elle n'est pas attendue.
    i.timeout = Duration::from_secs(1);
    i.data_dir_probe = stuck_probe;
    let t0 = std::time::Instant::now();
    let r = run(i).await;
    assert!(t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
    assert_eq!(status(&r, "data_dir"), CheckStatus::Error);
    assert!(
        detail(&r, "data_dir").contains("délai"),
        "{}",
        detail(&r, "data_dir")
    );
    assert_eq!(r.checks.len(), ALL_LINES.len());
    assert_eq!(status(&r, "subscription"), CheckStatus::Ok);
}

#[tokio::test]
async fn partial_diag_001_vault_and_oauth_opening_is_bounded_by_the_vault_line() {
    let (logs, _g) = LogCapture::install();
    let e = env().await;
    let data = e.tmp.path().join("data");
    let mut i = inputs(&e, connected(), &data);
    i.timeout = Duration::from_millis(300);
    i.connect = Some(Box::pin(async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        Err("jamais atteint".to_owned())
    }));
    let t0 = std::time::Instant::now();
    let r = run(i).await;
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    assert_eq!(status(&r, "vault"), CheckStatus::Error);
    assert!(
        detail(&r, "vault").contains("délai"),
        "{}",
        detail(&r, "vault")
    );
    assert_eq!(status(&r, "oauth"), CheckStatus::Error);
    assert_eq!(status(&r, "subscription"), CheckStatus::Error);
    assert_eq!(r.checks.len(), ALL_LINES.len());
    assert!(!logs.with_message("vérification en erreur").is_empty());
}

#[test]
fn exf_diag_002_home_is_masked_whatever_its_case() {
    let home = Path::new(r"c:\users\alice");
    assert_eq!(mask_home(r"C:\Users\Alice\AppData\x", home), r"~\AppData\x");
    assert_eq!(mask_home("C:/USERS/ALICE/y", home), "~/y");
    assert_eq!(mask_home(r"D:\autre", home), r"D:\autre");
}
