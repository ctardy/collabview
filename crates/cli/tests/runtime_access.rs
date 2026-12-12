//! Accès au runtime par le `RuntimeSupervisor` de `collabview-engine`, avec
//! les adaptateurs réels contre le faux Colab, horloge simulée :
//! EXF-COL-002 (rafraîchissement anticipé du jeton court), EXF-COL-003
//! (jetons courts en mémoire seulement), EXF-COL-006 (404 à corps vide ou
//! HTML), ENF-RES-009 (écart d'horloge mesuré sur l'en-tête `Date`).

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use collabview_colab::{
    ClientConfig, ColabClient, ColabEndpoint, HttpFactory, JupyterSessionFactory,
};
use collabview_core::gateway::{GatewayError, RemotePath};
use collabview_core::ports::{ColabControl, TokenProvider};
use collabview_engine::runtime::{RuntimeAccessError, RuntimeSupervisor};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{
    DEFAULT_ACCESS_TOKEN, DateHeader, FakeColab, Fault, Route, test_epoch,
};
use collabview_testkit::logs::LogCapture;
use collabview_testkit::tokens::FakeTokens;

const MIN: u64 = 60;

struct Env {
    clock: SimClock,
    fake: FakeColab,
    client: Arc<ColabClient>,
    factory: Arc<JupyterSessionFactory>,
}

fn config() -> ClientConfig {
    let mut c = ClientConfig::default();
    c.retry.base = Duration::from_millis(1);
    c.retry.cap = Duration::from_millis(5);
    c.limits.per_minute = 1_000_000;
    c
}

async fn env(server_offset_s: i64) -> Env {
    let clock = SimClock::new(test_epoch());
    let fake = FakeColab::start(clock.clone()).await;
    fake.set_server_clock_offset(server_offset_s);
    fake.add_runtime("rt1");
    let http = HttpFactory::new(&config().timeouts).unwrap();
    let tokens: Arc<dyn TokenProvider> = Arc::new(FakeTokens::constant(DEFAULT_ACCESS_TOKEN));
    let client = ColabClient::new(
        &http,
        ColabEndpoint::loopback(&fake.base_url()).unwrap(),
        tokens,
        Arc::new(clock.clone()),
        config(),
    )
    .unwrap();
    Env {
        clock,
        fake,
        client: Arc::new(client),
        factory: Arc::new(JupyterSessionFactory::new(&http, config())),
    }
}

async fn supervisor(e: &Env) -> RuntimeSupervisor {
    let remote = e.client.list_runtimes().await.unwrap().remove(0);
    RuntimeSupervisor::new(
        remote,
        e.client.clone(),
        e.factory.clone(),
        Arc::new(e.clock.clone()),
        e.client.clock_skew_cell(),
    )
}

fn root() -> RemotePath {
    RemotePath(String::new())
}

fn count(e: &Env, r: Route) -> usize {
    e.fake.requests_for(r).len()
}

#[tokio::test]
async fn exf_col_002_sixty_minute_token_is_refreshed_at_fifty_minutes() {
    let e = env(0).await;
    let sup = supervisor(&e).await;
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 0);
    e.clock.advance(Duration::from_secs(49 * MIN));
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 0, "rafraîchi avant 50 min");
    e.clock.advance(Duration::from_secs(MIN));
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 1, "non rafraîchi à 50 min");
    // Le jeton neuf sert aux requêtes suivantes, sans nouveau rafraîchissement.
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 1);
    // Aucune requête n'a reçu de 404 de jeton : une requête par appel.
    assert_eq!(count(&e, Route::ContentsGet), 4);
}

#[tokio::test]
async fn exf_col_002_expired_token_is_refreshed_before_any_request() {
    let e = env(0).await;
    let sup = supervisor(&e).await;
    e.clock.advance(Duration::from_secs(61 * MIN));
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 1);
    assert_eq!(
        count(&e, Route::ContentsGet),
        1,
        "requête envoyée avec le jeton expiré"
    );
}

#[tokio::test]
async fn exf_col_006_html_404_is_file_not_found_without_refresh_or_status_call() {
    let e = env(0).await;
    let sup = supervisor(&e).await;
    let err = sup
        .read_range(&RemotePath("absent.txt".to_owned()), 0, 10)
        .await
        .unwrap_err();
    assert_eq!(err, RuntimeAccessError::Gateway(GatewayError::FileNotFound));
    assert_eq!(count(&e, Route::GetRuntime), 0);
    assert_eq!(count(&e, Route::JupyterStatus), 0);
    assert_eq!(count(&e, Route::FilesGet), 1);
}

#[tokio::test]
async fn exf_col_006_empty_404_refreshes_by_get_runtime_then_replays_once() {
    let e = env(0).await;
    let sup = supervisor(&e).await;
    e.fake.expire_proxy_tokens("rt1");
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 1);
    assert_eq!(count(&e, Route::ContentsGet), 2, "un seul rejeu attendu");
    assert_eq!(count(&e, Route::JupyterStatus), 0);
}

#[tokio::test]
async fn exf_col_006_second_empty_404_after_refresh_is_unreachable() {
    let e = env(0).await;
    let sup = supervisor(&e).await;
    e.fake.inject(Route::ContentsGet, Fault::ProxyNotFound, 5);
    let err = sup.list_dir(&root()).await.unwrap_err();
    assert_eq!(
        err,
        RuntimeAccessError::Gateway(GatewayError::Unreachable {
            http_status: Some(404)
        })
    );
    assert_eq!(count(&e, Route::GetRuntime), 1);
    assert_eq!(count(&e, Route::ContentsGet), 2, "un seul rejeu attendu");
}

#[tokio::test]
async fn enf_res_009_ten_minute_skew_is_warned_and_used_for_short_token_expiry() {
    let (logs, _g) = LogCapture::install();
    // L'horloge de Google avance de 10 min sur l'horloge locale.
    let e = env(10 * 60).await;
    let sup = supervisor(&e).await;
    let warns = logs.with_message("horloge locale décalée de plus de 2 min par rapport à Google");
    assert_eq!(warns.len(), 1, "{}", logs.text());
    assert_eq!(warns[0].level, tracing::Level::WARN);
    assert_eq!(warns[0].field("skew_s"), Some("600"));
    // Jeton reçu à 10:10 (heure de Google), échéance 11:10. À 10:50 locales
    // (11:00 chez Google), il reste 10 min : rafraîchi. Sans l'écart, il
    // resterait 20 min et rien ne serait fait.
    e.clock.advance(Duration::from_secs(49 * MIN));
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 0);
    e.clock.advance(Duration::from_secs(MIN));
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 1, "écart mesuré non utilisé");
    assert_eq!(count(&e, Route::ContentsGet), 2);
    let skew = e.client.clock_skew_cell().get().unwrap();
    assert_eq!(skew.0.whole_seconds(), 600);
}

#[tokio::test]
async fn exf_col_003_short_tokens_stay_in_memory_never_in_logs_or_vault() {
    let (logs, _g) = LogCapture::install();
    let s = support::session().await;
    s.colab.accept_fake_oauth_tokens();
    s.colab.add_runtime("rt9");
    let client = Arc::new(s.client);
    let http = HttpFactory::new(&config().timeouts).unwrap();
    let remote = client.list_runtimes().await.unwrap().remove(0);
    let sup = RuntimeSupervisor::new(
        remote,
        client.clone(),
        Arc::new(JupyterSessionFactory::new(&http, config())),
        Arc::new(s.clock.clone()),
        client.clock_skew_cell(),
    );
    sup.list_dir(&root()).await.unwrap();
    // Rafraîchissement forcé : un second jeton court passe par l'application.
    s.colab.expire_proxy_tokens("rt9");
    sup.list_dir(&root()).await.unwrap();
    assert!(s.colab.requests_for(Route::GetRuntime).len() == 1);
    let marker = "jeton-proxy-factice-rt9";
    assert!(!logs.text().contains(marker), "jeton court journalisé");
    for key in s.vault.keys() {
        let value = s.vault.value(&key).unwrap_or_default();
        assert!(
            !value.contains(marker),
            "jeton court dans le coffre ({key})"
        );
    }
    // Pas de base au jalon 2 (SQLite au jalon 4) : rien d'autre n'est écrit.
}

const UNREADABLE: &str = "en-tête Date absent ou illisible : écart d'horloge non mesuré";

#[tokio::test]
async fn enf_res_009_missing_or_unreadable_date_is_one_warn_and_no_skew_until_a_valid_date() {
    let (logs, _g) = LogCapture::install();
    let e = env(0).await;
    e.fake.omit_date_header();
    for _ in 0..2 {
        e.client.list_runtimes().await.unwrap();
    }
    e.fake
        .set_date_header(DateHeader::Raw("pas une date".to_owned()));
    e.client.list_runtimes().await.unwrap();
    let warns = logs.with_message(UNREADABLE);
    assert_eq!(warns.len(), 1, "{}", logs.text());
    assert_eq!(warns[0].level, tracing::Level::WARN);
    assert_eq!(e.client.clock_skew_cell().get(), None);
    // Une réponse suivante avec un `Date` valide remplace l'écart nul.
    e.fake.set_server_clock_offset(600);
    e.fake.set_date_header(DateHeader::Clock);
    e.client.list_runtimes().await.unwrap();
    assert_eq!(
        e.client.clock_skew_cell().get().unwrap().0.whole_seconds(),
        600
    );
}

#[tokio::test]
async fn enf_res_009_date_in_9999_is_treated_as_unreadable() {
    let (logs, _g) = LogCapture::install();
    let e = env(0).await;
    e.fake
        .set_date_header(DateHeader::Raw("Fri, 31 Dec 9999 23:59:59 GMT".to_owned()));
    e.client.list_runtimes().await.unwrap();
    assert_eq!(e.client.clock_skew_cell().get(), None);
    assert_eq!(logs.with_message(UNREADABLE).len(), 1, "{}", logs.text());
}

#[tokio::test]
async fn enf_res_009_date_in_1970_does_not_panic_and_empty_404_is_still_replayed() {
    let (logs, _g) = LogCapture::install();
    let e = env(0).await;
    e.fake
        .set_date_header(DateHeader::Raw("Thu, 01 Jan 1970 00:00:00 GMT".to_owned()));
    let sup = supervisor(&e).await;
    assert_eq!(e.client.clock_skew_cell().get(), None);
    assert_eq!(logs.with_message(UNREADABLE).len(), 1, "{}", logs.text());
    e.fake.inject(Route::ContentsGet, Fault::ProxyNotFound, 1);
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 1);
    assert_eq!(count(&e, Route::ContentsGet), 2);
}

#[tokio::test]
async fn exf_col_006_two_concurrent_empty_404_refresh_only_once() {
    let e = env(0).await;
    let sup = supervisor(&e).await;
    sup.list_dir(&root()).await.unwrap();
    e.fake.inject(Route::ContentsGet, Fault::ProxyNotFound, 2);
    let p = root();
    let (a, b) = tokio::join!(sup.list_dir(&p), sup.list_dir(&p));
    a.unwrap();
    b.unwrap();
    assert_eq!(
        count(&e, Route::GetRuntime),
        1,
        "un seul rafraîchissement attendu"
    );
    assert_eq!(count(&e, Route::ContentsGet), 5);
}

#[tokio::test]
async fn exf_col_002_two_concurrent_requests_at_fifty_minutes_refresh_only_once() {
    let e = env(0).await;
    let sup = supervisor(&e).await;
    sup.list_dir(&root()).await.unwrap();
    e.clock.advance(Duration::from_secs(50 * MIN));
    let p = root();
    let (a, b) = tokio::join!(sup.list_dir(&p), sup.list_dir(&p));
    a.unwrap();
    b.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 1);
}

#[tokio::test]
async fn exf_col_002_refreshed_token_already_expired_does_not_loop() {
    let e = env(0).await;
    e.fake.set_proxy_token_lifetime(Duration::ZERO);
    let sup = supervisor(&e).await;
    let r = tokio::time::timeout(Duration::from_secs(10), sup.list_dir(&root()))
        .await
        .expect("boucle de rafraîchissement");
    // Jeton de durée nulle : expiré dès sa réception. Depuis ENF-RES-013
    // (décision du 2026-12-12), une seule nouvelle tentative, puis une
    // erreur explicite, sans requête envoyée avec un jeton expiré.
    assert!(matches!(
        r.unwrap_err(),
        RuntimeAccessError::ClockSkewTooLarge { .. }
    ));
    assert_eq!(count(&e, Route::GetRuntime), 1);
    assert_eq!(count(&e, Route::ContentsGet), 0);
}

#[tokio::test]
async fn exf_col_006_get_runtime_failure_during_replay_is_a_refresh_error_without_second_replay() {
    let e = env(0).await;
    let sup = supervisor(&e).await;
    e.fake.inject(Route::ContentsGet, Fault::ProxyNotFound, 1);
    e.fake.inject(
        Route::GetRuntime,
        Fault::Status {
            http: 500,
            status: "INTERNAL",
            retry_after: None,
        },
        100,
    );
    let err = sup.list_dir(&root()).await.unwrap_err();
    assert!(matches!(err, RuntimeAccessError::Refresh(_)), "{err:?}");
    assert_eq!(
        count(&e, Route::ContentsGet),
        1,
        "aucun rejeu sans jeton neuf"
    );
}

/// ENF-RES-013 (décision du 2026-12-12) : l'horloge de Google retarde de
/// 25 h sur l'horloge locale. L'écart dépasse `SKEW_MAX` : il n'est pas
/// mesuré (ENF-RES-009), et tout jeton court neuf paraît déjà expiré.
/// Une seule nouvelle tentative, puis `CLOCK_SKEW_TOO_LARGE` et un `WARN` :
/// jamais de rafale silencieuse de `get_runtime`.
#[tokio::test]
async fn enf_res_013_token_expired_on_arrival_gets_one_retry_then_explicit_error() {
    let (logs, _g) = LogCapture::install();
    let e = env(-25 * 3600).await;
    let sup = supervisor(&e).await;
    assert_eq!(e.client.clock_skew_cell().get(), None, "écart non mesuré");

    let err = sup.list_dir(&root()).await.unwrap_err();
    assert!(
        matches!(err, RuntimeAccessError::ClockSkewTooLarge { .. }),
        "{err:?}"
    );
    assert_eq!(err.code(), Some("CLOCK_SKEW_TOO_LARGE"));
    assert_eq!(err.kind(), collabview_core::ErrorKind::UserAction);
    assert_eq!(
        count(&e, Route::GetRuntime),
        1,
        "une seule nouvelle tentative"
    );
    assert_eq!(count(&e, Route::ContentsGet), 0, "aucune requête envoyée");
    let warns: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|c| c.field("error_code") == Some("CLOCK_SKEW_TOO_LARGE"))
        .collect();
    assert_eq!(warns.len(), 1, "{}", logs.text());
    assert_eq!(warns[0].level, tracing::Level::WARN);

    // Requête suivante : le jeton gardé est expiré, rafraîchi une fois, puis
    // une seule nouvelle tentative ; toujours une erreur explicite.
    let err = sup.list_dir(&root()).await.unwrap_err();
    assert!(matches!(err, RuntimeAccessError::ClockSkewTooLarge { .. }));
    assert_eq!(count(&e, Route::GetRuntime), 3);
    assert_eq!(count(&e, Route::ContentsGet), 0);
}

/// ENF-RES-013, concurrence (revue du lot B, borne écrite en 10 §1) : N
/// requêtes concurrentes sur un runtime dont chaque jeton paraît expiré à
/// sa réception sont sérialisées par le verrou de la session ; chacune
/// rend `CLOCK_SKEW_TOO_LARGE`, aucune n'atteint le runtime, et le total
/// des `get_runtime` est borné : exactement 2N − 1 (1 pour la première,
/// partie de la `connectionInfo` initiale, puis 2 par requête), jamais de
/// rafale.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enf_res_013_concurrent_requests_stay_bounded_to_two_get_runtime_each() {
    const N: usize = 8;
    let e = env(-25 * 3600).await;
    let sup = Arc::new(supervisor(&e).await);
    let calls: Vec<_> = (0..N)
        .map(|_| {
            let sup = Arc::clone(&sup);
            tokio::spawn(async move { sup.list_dir(&root()).await })
        })
        .collect();
    for c in calls {
        let r = tokio::time::timeout(Duration::from_secs(10), c)
            .await
            .expect("boucle de rafraîchissement")
            .unwrap();
        assert!(
            matches!(r, Err(RuntimeAccessError::ClockSkewTooLarge { .. })),
            "{r:?}"
        );
    }
    assert_eq!(count(&e, Route::GetRuntime), 2 * N - 1);
    assert_eq!(count(&e, Route::ContentsGet), 0, "aucune requête envoyée");
}

/// ENF-RES-013 : un jeton valide à sa réception n'est jamais concerné
/// (écart de 10 min mesuré, jeton expiré plus tard puis rafraîchi).
#[tokio::test]
async fn enf_res_013_token_valid_on_arrival_is_not_an_error() {
    let e = env(10 * 60).await;
    let sup = supervisor(&e).await;
    e.clock.advance(Duration::from_secs(61 * MIN));
    sup.list_dir(&root()).await.unwrap();
    assert_eq!(count(&e, Route::GetRuntime), 1);
}
