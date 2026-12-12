//! Délais (ENF-COL-004) et limiteur REST (ENF-COL-005) contre le faux Colab.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use collabview_colab::{ClientConfig, RestLimits, RetryPolicy, Timeouts};
use collabview_core::colab::{ColabError, CreateRuntime, RuntimeSpecKey, Shape, Variant};
use collabview_core::gateway::{GatewayError, RemotePath};
use collabview_core::ports::Clock;
use collabview_core::ports::ColabControl;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, Fault, Route};
use collabview_testkit::tokens::FakeTokens;
use support::{env, env_with, env_with_clock, fast_config, name};
use uuid::Uuid;

#[test]
fn enf_col_004_default_timeouts_match_spec() {
    let t = Timeouts::default();
    assert_eq!(t.connect, Duration::from_secs(10));
    assert_eq!(t.rest, Duration::from_secs(30));
    assert_eq!(t.wait_call, Duration::from_secs(30));
    assert_eq!(t.creation_total, Duration::from_secs(15 * 60));
    assert_eq!(t.transfer, Duration::from_secs(120));
}

#[test]
fn enf_col_001_default_retry_policy_matches_spec() {
    let r = RetryPolicy::default();
    assert_eq!(r.base, Duration::from_secs(1));
    assert_eq!(r.cap, Duration::from_secs(60));
    assert_eq!(r.max_attempts, 6);
    assert_eq!(r.deadline, Duration::from_secs(300));
}

#[test]
fn enf_col_005_default_limits_match_spec() {
    let l = RestLimits::default();
    assert_eq!(l.max_in_flight, 4);
    assert_eq!(l.per_minute, 30);
    assert_eq!(ClientConfig::default().upload_chunk, 8 * 1024 * 1024);
}

fn slow_config() -> ClientConfig {
    let mut c = fast_config();
    c.retry.max_attempts = 1;
    c.timeouts.rest = Duration::from_millis(150);
    c.timeouts.wait_call = Duration::from_millis(50);
    c.timeouts.transfer = Duration::from_millis(150);
    c.timeouts.runtime = Duration::from_millis(150);
    c
}

#[tokio::test]
async fn enf_col_004_rest_request_timeout() {
    let e = env_with(slow_config(), FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    e.fake.inject(
        Route::Subscription,
        Fault::Delay(Duration::from_millis(600)),
        1,
    );
    let t0 = Instant::now();
    assert_eq!(
        e.client.get_subscription().await.unwrap_err(),
        ColabError::Timeout
    );
    assert!(t0.elapsed() < Duration::from_millis(550));
}

#[tokio::test]
async fn enf_col_004_create_timeout_then_replay_keeps_request_id() {
    let mut cfg = slow_config();
    cfg.retry.max_attempts = 2;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    e.fake.inject(
        Route::CreateRuntime,
        Fault::Delay(Duration::from_millis(600)),
        1,
    );
    let req = CreateRuntime {
        name: name("cv-abcdefgh-0201"),
        request_id: Uuid::new_v4(),
        spec: RuntimeSpecKey {
            variant: Variant::Cpu,
            accelerator: "NONE".to_owned(),
            shape: Shape::Standard,
        },
        version: None,
    };
    let rid = req.request_id.to_string();
    e.client.create_runtime(req).await.unwrap();
    let calls = e.fake.requests_for(Route::CreateRuntime);
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|c| c.param("requestId") == Some(rid.as_str()))
    );
}

#[tokio::test]
async fn enf_col_004_wait_call_timeout() {
    let e = env_with(slow_config(), FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    e.fake.set_creation_polls(1_000);
    let op = e
        .client
        .create_runtime(CreateRuntime {
            name: name("cv-abcdefgh-0202"),
            request_id: Uuid::new_v4(),
            spec: RuntimeSpecKey {
                variant: Variant::Cpu,
                accelerator: "NONE".to_owned(),
                shape: Shape::Standard,
            },
            version: None,
        })
        .await
        .unwrap();
    // Délai HTTP de :wait = wait_call (50 ms) + rest (150 ms) = 200 ms.
    e.fake.inject(
        Route::WaitOperation,
        Fault::Delay(Duration::from_millis(700)),
        1,
    );
    let err = e
        .client
        .wait_operation(&op, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert_eq!(err, ColabError::Timeout);
}

#[tokio::test]
async fn enf_col_004_creation_total_timeout() {
    let mut cfg = fast_config();
    cfg.timeouts.creation_total = Duration::from_millis(100);
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    e.fake.set_creation_polls(1_000_000);
    let n = name("cv-abcdefgh-0203");
    let op = e
        .client
        .create_runtime(CreateRuntime {
            name: n.clone(),
            request_id: Uuid::new_v4(),
            spec: RuntimeSpecKey {
                variant: Variant::Cpu,
                accelerator: "NONE".to_owned(),
                shape: Shape::Standard,
            },
            version: None,
        })
        .await
        .unwrap();
    assert_eq!(
        e.client.await_runtime(&op, &n).await.unwrap_err(),
        ColabError::Timeout
    );
}

#[tokio::test]
async fn enf_col_004_creation_deadline_bounds_retries_with_injected_clock() {
    // Échéance de la spec (15 min) sur une horloge injectée : chaque appel
    // `:wait` coûte 4 min simulées et échoue en 503. Les relances, pourtant
    // permises par la politique, s'arrêtent à l'échéance : TIMEOUT.
    let mut cfg = fast_config();
    assert_eq!(cfg.timeouts.creation_total, Duration::from_secs(15 * 60));
    cfg.retry.max_attempts = 50;
    let clock = SimClock::new(test_epoch());
    let e = env_with_clock(
        cfg,
        FakeTokens::constant(DEFAULT_ACCESS_TOKEN),
        clock.clone(),
    )
    .await;
    e.fake.set_creation_polls(1_000_000);
    let n = name("cv-abcdefgh-0208");
    let op = e
        .client
        .create_runtime(CreateRuntime {
            name: n.clone(),
            request_id: Uuid::new_v4(),
            spec: RuntimeSpecKey {
                variant: Variant::Cpu,
                accelerator: "NONE".to_owned(),
                shape: Shape::Standard,
            },
            version: None,
        })
        .await
        .unwrap();
    e.fake.advance_clock_on(
        Route::WaitOperation,
        clock.clone(),
        Duration::from_secs(4 * 60),
    );
    e.fake.inject(
        Route::WaitOperation,
        Fault::Status {
            http: 503,
            status: "UNAVAILABLE",
            retry_after: None,
        },
        1_000,
    );
    let t0 = clock.monotonic();
    assert_eq!(
        e.client.await_runtime(&op, &n).await.unwrap_err(),
        ColabError::Timeout
    );
    // Appels à 0, 4, 8 et 12 min ; à 16 min l'échéance est dépassée.
    assert_eq!(e.fake.requests_for(Route::WaitOperation).len(), 4);
    assert!(clock.monotonic().since_origin() - t0.since_origin() <= Duration::from_secs(16 * 60));
    // Le délai demandé à `:wait` ne dépasse jamais l'échéance restante.
    let last = e.fake.requests_for(Route::WaitOperation).pop().unwrap();
    assert_eq!(last.param("timeout"), Some("30s"));
}

#[tokio::test]
async fn enf_col_004_transfer_chunk_timeout() {
    let mut cfg = slow_config();
    cfg.upload_chunk = 4;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0204").await;
    e.fake.inject_after(
        Route::ContentsPut,
        1,
        Fault::Delay(Duration::from_millis(700)),
        1,
    );
    let err = j
        .put_file(&RemotePath("content/b.bin".to_owned()), b"0123456789")
        .await
        .unwrap_err();
    assert_eq!(err, GatewayError::Timeout);
}

#[tokio::test]
async fn enf_col_004_read_range_timeout() {
    let e = env_with(slow_config(), FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0205").await;
    e.fake
        .put_runtime_file("cv-abcdefgh-0205", "content/output.log", b"abc");
    e.fake
        .inject(Route::FilesGet, Fault::Delay(Duration::from_millis(700)), 1);
    let err = j
        .read_range(&RemotePath("content/output.log".to_owned()), 0, 10)
        .await
        .unwrap_err();
    assert_eq!(err, GatewayError::Timeout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enf_col_005_hundred_concurrent_requests_never_more_than_four_in_flight() {
    let e = env().await;
    e.fake.set_rest_latency(Some(Duration::from_millis(15)));
    let client = Arc::new(e.client);
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..100 {
        let c = client.clone();
        set.spawn(async move { c.get_subscription().await });
    }
    while let Some(r) = set.join_next().await {
        r.unwrap().unwrap();
    }
    assert_eq!(e.fake.requests_for(Route::Subscription).len(), 100);
    assert_eq!(
        e.fake.max_in_flight_rest(),
        4,
        "jamais plus de 4 en vol, et 4 atteint"
    );
}

#[tokio::test]
async fn enf_col_005_runtime_reads_consume_no_limiter_token() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0206").await;
    let after_get = e.client.limiter_tokens_consumed();
    assert_eq!(after_get, 1, "le get_runtime consomme un jeton");
    e.fake.put_runtime_file(
        "cv-abcdefgh-0206",
        "content/collabview/output.log",
        b"ligne\n",
    );
    let p = RemotePath("content/collabview/output.log".to_owned());
    for _ in 0..1000 {
        j.read_range(&p, 0, 6).await.unwrap();
    }
    assert_eq!(e.client.limiter_tokens_consumed(), after_get);
}

#[tokio::test]
async fn enf_col_005_rate_limit_spaces_requests_but_not_creation() {
    let mut cfg = fast_config();
    // 60/min = 1 jeton par seconde, seau de 60 : on le vide d'abord.
    cfg.limits = RestLimits {
        max_in_flight: 4,
        per_minute: 60,
    };
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    for _ in 0..60 {
        e.client.list_runtimes().await.unwrap();
    }
    assert_eq!(e.client.limiter_tokens_consumed(), 60);
    // Création hors limiteur : immédiate, aucun jeton consommé.
    let t0 = Instant::now();
    e.client
        .create_runtime(CreateRuntime {
            name: name("cv-abcdefgh-0207"),
            request_id: Uuid::new_v4(),
            spec: RuntimeSpecKey {
                variant: Variant::Cpu,
                accelerator: "NONE".to_owned(),
                shape: Shape::Standard,
            },
            version: None,
        })
        .await
        .unwrap();
    assert!(t0.elapsed() < Duration::from_millis(300));
    assert_eq!(e.client.limiter_tokens_consumed(), 60);
    // Seau vide : la requête suivante attend un jeton (jusqu'à ~1 s).
    let t1 = Instant::now();
    e.client.list_runtimes().await.unwrap();
    assert!(
        t1.elapsed() >= Duration::from_millis(400),
        "{:?}",
        t1.elapsed()
    );
}

/// EXF-CST-020 : les suppressions passent par la file prioritaire : hors
/// seau du limiteur (vide ici), devant les requêtes qui attendent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exf_cst_020_deletes_skip_the_empty_bucket_and_waiting_reads() {
    let mut cfg = fast_config();
    cfg.limits = RestLimits {
        max_in_flight: 4,
        per_minute: 60,
    };
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    for _ in 0..60 {
        e.client.list_runtimes().await.unwrap();
    }
    for id in ["cv-abcdefgh-0301", "cv-abcdefgh-0302", "cv-abcdefgh-0303"] {
        e.fake.add_runtime(id);
    }
    let client = Arc::new(e.client);
    // 20 lectures en attente d'un jeton (1 par seconde).
    let mut readers = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let c = client.clone();
        readers.spawn(async move { c.list_runtimes().await });
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let consumed = client.limiter_tokens_consumed();
    let t0 = Instant::now();
    let mut deletes = tokio::task::JoinSet::new();
    for id in ["cv-abcdefgh-0301", "cv-abcdefgh-0302", "cv-abcdefgh-0303"] {
        let c = client.clone();
        deletes.spawn(async move { c.delete_runtime(&name(id)).await });
    }
    while let Some(r) = deletes.join_next().await {
        r.unwrap().unwrap();
    }
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    assert_eq!(e.fake.requests_for(Route::DeleteRuntime).len(), 3);
    assert!(
        client.limiter_tokens_consumed() <= consumed + 2,
        "les suppressions ne consomment aucun jeton"
    );
    readers.abort_all();
}

/// EXF-CST-020 et ENF-COL-005 : quatre requêtes lentes en vol, 76 en
/// attente ; une suppression prend une des places libérées par la première
/// vague (au plus 4 + 3 lectures parties avant elle), et la limite de 4 en
/// vol tient toujours.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exf_cst_020_delete_takes_the_first_free_slot_within_four_in_flight() {
    let e = env().await;
    e.fake.add_runtime("cv-abcdefgh-0304");
    e.fake.set_rest_latency(Some(Duration::from_millis(100)));
    let client = Arc::new(e.client);
    let mut readers = tokio::task::JoinSet::new();
    for _ in 0..80 {
        let c = client.clone();
        readers.spawn(async move { c.get_subscription().await });
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    client
        .delete_runtime(&name("cv-abcdefgh-0304"))
        .await
        .unwrap();
    // Lectures reçues par le faux Colab à la fin de la suppression : la
    // première vague (4), les places voisines de la sienne (3) et la vague
    // qui part pendant qu'elle s'exécute (au plus 4).
    let reads_before = e.fake.requests_for(Route::Subscription).len();
    assert!(reads_before <= 11, "{reads_before} lectures passées devant");
    while let Some(r) = readers.join_next().await {
        r.unwrap().unwrap();
    }
    assert_eq!(e.fake.max_in_flight_rest(), 4, "jamais plus de 4 en vol");
}

/// EXF-CST-020, ordre exact : une place, une lecture en attente depuis
/// avant la suppression ; la place libérée va à la suppression, la lecture
/// attend (exécuteur à un fil : réveils dans l'ordre d'inscription). Une
/// suppression abandonnée ne bloque plus les autres requêtes.
#[tokio::test(flavor = "current_thread")]
async fn exf_cst_020_freed_slot_goes_to_the_delete_before_an_earlier_read() {
    use collabview_colab::limiter::{LimitKind, RestLimiter};
    let limiter = Arc::new(RestLimiter::new(RestLimits {
        max_in_flight: 1,
        per_minute: 60,
    }));
    let held = limiter.acquire(LimitKind::Counted).await.unwrap();
    let l = limiter.clone();
    let read = tokio::spawn(async move { l.acquire(LimitKind::Counted).await.map(|_| ()) });
    tokio::task::yield_now().await;
    let l = limiter.clone();
    let delete = tokio::spawn(async move { l.acquire(LimitKind::Priority).await });
    tokio::task::yield_now().await;
    drop(held);
    let delete_permit = tokio::time::timeout(Duration::from_secs(1), delete)
        .await
        .expect("la suppression prend la place libérée")
        .unwrap()
        .unwrap();
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(
        !read.is_finished(),
        "la lecture attend derrière la suppression"
    );
    drop(delete_permit);
    tokio::time::timeout(Duration::from_secs(1), read)
        .await
        .expect("la lecture passe ensuite")
        .unwrap()
        .unwrap();

    // Suppression abandonnée pendant son attente : son inscription est
    // retirée, la lecture suivante n'attend pas pour rien.
    let held = limiter.acquire(LimitKind::Counted).await.unwrap();
    let l = limiter.clone();
    let abandoned = tokio::spawn(async move { l.acquire(LimitKind::Priority).await.map(|_| ()) });
    tokio::task::yield_now().await;
    abandoned.abort();
    assert!(abandoned.await.unwrap_err().is_cancelled());
    drop(held);
    tokio::time::timeout(Duration::from_secs(1), limiter.acquire(LimitKind::Counted))
        .await
        .expect("aucune place retenue par la suppression abandonnée")
        .unwrap();
}
