//! Relances (ENF-COL-001), idempotence (ENF-COL-002), journal des relances
//! (ENF-COL-003), contre le faux Colab.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use collabview_core::colab::ColabError;
use collabview_core::gateway::{GatewayError, RemotePath};
use collabview_core::ports::ColabControl;
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, Fault, Route};
use collabview_testkit::logs::LogCapture;
use collabview_testkit::tokens::FakeTokens;
use support::{env, env_with, fast_config};
use tracing::Level;

fn status(http: u16, s: &'static str) -> Fault {
    Fault::Status {
        http,
        status: s,
        retry_after: None,
    }
}

#[tokio::test]
async fn enf_col_001_429_three_times_then_200_succeeds_in_four_calls() {
    let e = env().await;
    e.fake
        .inject(Route::Subscription, status(429, "RESOURCE_EXHAUSTED"), 3);
    e.client.get_subscription().await.unwrap();
    assert_eq!(e.fake.requests_for(Route::Subscription).len(), 4);
}

#[tokio::test]
async fn enf_col_001_at_most_six_attempts() {
    let e = env().await;
    e.fake
        .inject(Route::RuntimeSpecs, status(503, "UNAVAILABLE"), 20);
    let err = e.client.list_runtime_specs().await.unwrap_err();
    assert_eq!(
        err,
        ColabError::Unavailable {
            http_status: Some(503)
        }
    );
    assert_eq!(e.fake.requests_for(Route::RuntimeSpecs).len(), 6);
}

#[tokio::test]
async fn enf_col_001_retry_after_is_a_minimum() {
    let e = env().await;
    e.fake.inject(
        Route::Subscription,
        Fault::Status {
            http: 429,
            status: "RESOURCE_EXHAUSTED",
            retry_after: Some("1".to_owned()),
        },
        1,
    );
    let t0 = Instant::now();
    e.client.get_subscription().await.unwrap();
    assert!(
        t0.elapsed() >= Duration::from_secs(1),
        "Retry-After: 1 respecté"
    );
}

#[tokio::test]
async fn enf_col_001_global_deadline_stops_retries() {
    let mut cfg = fast_config();
    cfg.retry.base = Duration::from_millis(400);
    cfg.retry.cap = Duration::from_millis(400);
    cfg.retry.deadline = Duration::from_millis(300);
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    // Retry-After de 1 s > échéance globale de 300 ms : aucune relance possible.
    e.fake.inject(
        Route::Subscription,
        Fault::Status {
            http: 429,
            status: "RESOURCE_EXHAUSTED",
            retry_after: Some("1".to_owned()),
        },
        5,
    );
    let t0 = Instant::now();
    assert_eq!(
        e.client.get_subscription().await.unwrap_err(),
        ColabError::RateLimited
    );
    assert!(t0.elapsed() < Duration::from_millis(900));
    assert_eq!(e.fake.requests_for(Route::Subscription).len(), 1);
}

#[tokio::test]
async fn enf_col_002_503_on_non_idempotent_chunk_is_not_retried() {
    let mut cfg = fast_config();
    cfg.upload_chunk = 4;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0101").await;
    // 503 sur le 2e morceau seulement.
    e.fake
        .inject_after(Route::ContentsPut, 1, status(503, "UNAVAILABLE"), 1);
    let err = j
        .put_file(&RemotePath("content/a.bin".to_owned()), b"0123456789")
        .await
        .unwrap_err();
    assert_eq!(
        err,
        GatewayError::Unreachable {
            http_status: Some(503)
        }
    );
    let puts = e.fake.requests_for(Route::ContentsPut);
    let chunks: Vec<i64> = puts
        .iter()
        .map(|r| r.json().unwrap()["chunk"].as_i64().unwrap())
        .collect();
    assert_eq!(chunks, vec![1, 2], "morceau 2 jamais rejoué seul");
}

#[tokio::test]
async fn enf_col_002_idempotent_single_put_is_retried() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0102").await;
    e.fake
        .inject(Route::ContentsPut, status(502, "BAD_GATEWAY"), 1);
    j.put_file(&RemotePath("content/a.txt".to_owned()), b"AAAA")
        .await
        .unwrap();
    assert_eq!(e.fake.requests_for(Route::ContentsPut).len(), 2);
    assert_eq!(
        e.fake
            .runtime_file("cv-abcdefgh-0102", "content/a.txt")
            .unwrap(),
        b"AAAA"
    );
}

#[tokio::test]
async fn enf_col_002_delete_contents_is_not_retried() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0103").await;
    e.fake
        .put_runtime_file("cv-abcdefgh-0103", "content/x", b"x");
    e.fake
        .inject(Route::ContentsDelete, status(503, "UNAVAILABLE"), 1);
    assert!(j.delete(&RemotePath("content/x".to_owned())).await.is_err());
    assert_eq!(e.fake.requests_for(Route::ContentsDelete).len(), 1);
}

#[tokio::test]
async fn enf_col_003_each_retry_logged_warn_and_exhaustion_visible() {
    let (logs, _g) = LogCapture::install();
    let mut cfg = fast_config();
    cfg.retry.max_attempts = 3;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    e.fake
        .inject(Route::Subscription, status(429, "RESOURCE_EXHAUSTED"), 3);
    assert_eq!(
        e.client.get_subscription().await.unwrap_err(),
        ColabError::RateLimited
    );
    let retries = logs.with_message("relance");
    assert_eq!(retries.len(), 2, "{}", logs.text());
    let request_id = retries[0].field("request_id").unwrap().to_owned();
    for (i, r) in retries.iter().enumerate() {
        assert_eq!(r.level, Level::WARN);
        assert_eq!(r.field("request_id"), Some(request_id.as_str()));
        assert_eq!(r.field("attempt"), Some((i + 2).to_string().as_str()));
        assert!(r.field("wait_ms").is_some());
        assert_eq!(r.field("error_code"), Some("COLAB_RATE_LIMITED"));
        assert_eq!(r.field("op"), Some("get_subscription"));
    }
    let exhausted = logs.with_message("relances épuisées");
    assert_eq!(exhausted.len(), 1);
    assert_eq!(exhausted[0].level, Level::ERROR);
    assert_eq!(exhausted[0].field("request_id"), Some(request_id.as_str()));
    assert_eq!(exhausted[0].field("error_code"), Some("COLAB_RATE_LIMITED"));
}
