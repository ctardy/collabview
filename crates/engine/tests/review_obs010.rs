//! Relecture indépendante ENF-OBS-010 (jalon 3) : réfutation des métriques
//! et de la séparation des filtres journal / métriques (non commité).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use collabview_core::state::RuntimeState;
use collabview_engine::config::LogLevel;
use collabview_engine::metrics::{LatencySummary, MetricsSnapshot};
use collabview_engine::telemetry;
use pilot_support::{Bench, settings, t4};
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);
impl io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl<'a> MakeWriter<'a> for Capture {
    type Writer = CaptureWriter;
    fn make_writer(&'a self) -> Self::Writer {
        CaptureWriter(Arc::clone(&self.0))
    }
}

fn run(level: LogLevel, f: impl FnOnce()) -> (MetricsSnapshot, String) {
    let capture = Capture::default();
    let (subscriber, handle) = telemetry::build_subscriber(capture.clone(), level, "0.1.0-test");
    tracing::subscriber::with_default(subscriber, f);
    (handle.metrics(), capture.text())
}

fn call(ms: u64) {
    tracing::info!(
        metric = "call",
        op = "list_runtimes",
        http_status = 200_u16,
        duration_ms = ms,
        "x"
    );
}

/// Percentiles au rang le plus proche pour n = 1 et n = 2.
#[test]
fn review_percentiles_for_one_and_two_samples() {
    let (m, _) = run(LogLevel::Info, || call(7));
    assert_eq!(
        m.latency_ms["list_runtimes"],
        LatencySummary {
            count: 1,
            p50_ms: 7,
            p95_ms: 7
        }
    );
    let (m, _) = run(LogLevel::Info, || {
        call(20);
        call(10);
    });
    assert_eq!(
        m.latency_ms["list_runtimes"],
        LatencySummary {
            count: 2,
            p50_ms: 10,
            p95_ms: 20
        }
    );
}

/// `unknown_rate_runtimes` de la session : plus grand nombre vu, jamais la
/// somme des mesures (un seul runtime au taux inconnu mesuré à chaque
/// message reste « 1 »).
#[test]
fn review_session_unknown_rate_runtimes_is_a_maximum_not_a_sum() {
    let (m, _) = run(LogLevel::Info, || {
        for _ in 0..3 {
            tracing::debug!(
                metric = "cu_estimated",
                known_cu = 0.0_f64,
                unknown_rate_runtimes = 1_u32,
                minimum = false,
                "CU"
            );
        }
    });
    assert_eq!(m.session_cu.unknown_rate_runtimes, 1);
    assert_eq!(m.rejected_events, 0);
}

/// Injection : URL, message brut de Colab, chemin Windows, identifiant de
/// runtime Colab, jeton porteur : refusés et comptés, jamais gardés.
#[test]
fn review_injected_personal_or_raw_labels_are_rejected_and_counted() {
    let raw = [
        "https://8080-gpu-t4-s-abc.us-east1-0.prod.colab.dev/api/sessions",
        "Quota exceeded for quota metric 'Requests' of service colab",
        "C:\\Users\\alice\\AppData\\Roaming\\collabview",
        "gpu-t4-s-2abcdefghijk",
        "Bearer ya29.a0AfH6SM",
        "MAX_RUNTIMES ",
        "",
    ];
    let (m, _) = run(LogLevel::Info, || {
        for r in raw {
            tracing::info!(
                metric = "call",
                op = r,
                http_status = 200_u16,
                duration_ms = 1_u64,
                "x"
            );
            tracing::warn!(metric = "error", source = "notice", error_code = r, "x");
        }
        // Statut HTTP sous forme de texte : refusé, jamais deviné.
        tracing::info!(
            metric = "call",
            op = "list_runtimes",
            http_status = "200",
            duration_ms = 1_u64,
            "x"
        );
        // Durée négative : refusée.
        tracing::info!(
            metric = "call",
            op = "list_runtimes",
            http_status = 200_u16,
            duration_ms = -1_i64,
            "x"
        );
        // Libellé de 65 caractères : refusé.
        let long = "a".repeat(65);
        tracing::warn!(metric = "retry", op = long.as_str(), "x");
    });
    let shown = format!("{m:?}");
    for r in raw.iter().filter(|r| !r.is_empty()) {
        assert!(!shown.contains(r), "{r} gardé : {shown}");
    }
    assert!(m.calls.is_empty() && m.errors.is_empty() && m.retries.is_empty());
    assert_eq!(m.rejected_events, 2 * raw.len() as u64 + 3);
}

/// Journal inchangé pour une ligne marquée : le champ `code` (code OAuth)
/// reste masqué, un jeton porteur glissé dans `error_code` aussi ; la
/// mesure correspondante est refusée.
#[test]
fn review_metric_marked_lines_keep_journal_redaction() {
    let (m, text) = run(LogLevel::Info, || {
        tracing::warn!(
            metric = "error",
            source = "ipc",
            code = "4/0AbCdEfGhIjKlMnOp",
            error_code = "Bearer ya29.a0AfH6SMsecretsecret",
            "fuite ?"
        );
    });
    assert!(!text.contains("4/0AbCdEfGhIjKlMnOp"), "{text}");
    assert!(!text.contains("ya29.a0AfH6SMsecretsecret"), "{text}");
    assert!(text.contains("\"metric\":\"error\""), "{text}");
    assert_eq!(m.rejected_events, 1);
}

/// Coût : 8 fils × 20 000 mesures sous un même abonné ; comptes exacts,
/// histogramme borné, durée raisonnable (verrou unique).
#[test]
fn review_concurrent_metric_events_are_counted_exactly() {
    let capture = Capture::default();
    let (subscriber, handle) =
        telemetry::build_subscriber(capture.clone(), LogLevel::Error, "0.1.0-test");
    let dispatch = tracing::Dispatch::new(subscriber);
    let started = Instant::now();
    let threads: Vec<_> = (0..8_u64)
        .map(|t| {
            let d = dispatch.clone();
            std::thread::spawn(move || {
                tracing::dispatcher::with_default(&d, || {
                    for i in 0..20_000_u64 {
                        call(t * 1_000_000 + i);
                    }
                });
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let elapsed = started.elapsed();
    let m = handle.metrics();
    assert_eq!(m.calls["list_runtimes"]["200"], 160_000);
    assert_eq!(m.latency_ms["list_runtimes"].count, 160_000);
    assert!(capture.text().is_empty(), "INFO écrit au niveau ERROR");
    eprintln!("160 000 mesures en {elapsed:?}");
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
}

/// CU de la session = somme du pilotage, période `lost` comprise (le
/// runtime réapparu a tourné pendant qu'il était `lost`, 06 §3).
#[tokio::test(flavor = "current_thread")]
async fn review_session_cu_equals_pilot_daily_sum_including_lost_period() {
    let capture = Capture::default();
    let (subscriber, handle) =
        telemetry::build_subscriber(capture.clone(), LogLevel::Error, "0.1.0-test");
    let scoped = tracing::subscriber::set_default(subscriber);
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    clock.advance(Duration::from_secs(600));
    b.pilot.tick().await.unwrap();
    b.colab.kill_runtime(id.as_str());
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Lost);
    clock.advance(Duration::from_secs(3600));
    b.pilot.tick().await.unwrap();
    b.colab.add_runtime(id.as_str(), t4());
    b.pilot.reconcile().await.unwrap();
    b.pilot.tick().await.unwrap();
    let daily = b.pilot.snapshot().daily;
    b.shutdown().await;
    drop(scoped);
    let m = handle.metrics();
    assert!(
        daily.known_cu >= 1.24 * (4200.0 / 3600.0) * 0.99,
        "somme du jour : {daily:?}"
    );
    assert!(
        (m.session_cu.known_cu - daily.known_cu).abs() < 1e-9,
        "session {:?} ≠ jour {daily:?}",
        m.session_cu
    );
    assert_eq!(m.runtimes_created, 1);
    assert_eq!(m.runtimes_stopped.values().sum::<u64>(), 1, "{m:?}");
    assert_eq!(m.rejected_events, 0, "{m:?}");
}
