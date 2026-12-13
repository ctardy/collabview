//! ENF-OBS-010, partie du jalon 3 (10 §4, décision du 2026-12-12) : agrégation
//! des métriques locales à partir des événements `tracing` marqués du champ
//! `metric`. Chaque test installe son abonné pour le seul fil courant
//! (`with_default`) : aucun état global partagé.
//!
//! Ces tests ne prouvent que l'agrégation (vocabulaire, refus des libellés
//! hors règle, indépendance vis-à-vis du niveau de journal, percentiles) :
//! le scénario scripté de bout en bout est dans
//! `crates/app/tests/pilot_app.rs` (`enf_obs_010_…`).

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use collabview_engine::config::LogLevel;
use collabview_engine::metrics::{LatencySummary, MetricsSnapshot, latency_bucket};
use collabview_engine::telemetry;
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

/// Exécute `f` sous un abonné de production (niveau `level`) et rend les
/// métriques agrégées et le journal écrit.
fn run(level: LogLevel, f: impl FnOnce(&telemetry::TelemetryHandle)) -> (MetricsSnapshot, String) {
    let capture = Capture::default();
    let (subscriber, handle) = telemetry::build_subscriber(capture.clone(), level, "0.1.0-test");
    tracing::subscriber::with_default(subscriber, || f(&handle));
    (handle.metrics(), capture.text())
}

fn map<const N: usize>(pairs: [(&str, u64); N]) -> BTreeMap<String, u64> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
}

/// Vocabulaire de 10 §4 : chaque nature d'événement alimente sa métrique,
/// par libellé ; un événement sans champ `metric` n'est pas compté.
#[test]
fn partial_obs_010_metric_events_are_aggregated_by_label() {
    let (m, _) = run(LogLevel::Info, |_| {
        tracing::info!(
            metric = "call",
            op = "list_runtimes",
            http_status = 200_u16,
            duration_ms = 10_u64,
            "réponse reçue"
        );
        tracing::info!(
            metric = "call",
            op = "list_runtimes",
            http_status = 200_u16,
            duration_ms = 30_u64,
            "réponse reçue"
        );
        tracing::warn!(
            metric = "call",
            op = "list_runtimes",
            http_status = 429_u16,
            duration_ms = 20_u64,
            "réponse en échec"
        );
        tracing::warn!(
            metric = "call",
            op = "create_runtime",
            transport = "timeout",
            duration_ms = 40_u64,
            "réponse en échec"
        );
        tracing::warn!(
            metric = "retry",
            op = "list_runtimes",
            attempt = 2_u32,
            "relance"
        );
        tracing::info!(
            metric = "token_refresh",
            token_kind = "oauth",
            outcome = "ok",
            "rafraîchi"
        );
        tracing::warn!(
            metric = "token_refresh",
            token_kind = "runtime",
            outcome = "failed",
            "échec"
        );
        tracing::info!(metric = "runtime_created", "runtime créé");
        tracing::info!(metric = "runtime_stopped", stop_reason = "user", "arrêté");
        tracing::info!(
            metric = "runtime_stopped",
            stop_reason = "creation_failed",
            "arrêté"
        );
        tracing::debug!(
            metric = "cu_estimated",
            known_cu = 0.25_f64,
            unknown_rate_runtimes = 0_u32,
            minimum = false,
            "CU"
        );
        tracing::debug!(
            metric = "cu_estimated",
            known_cu = 0.5_f64,
            unknown_rate_runtimes = 1_u32,
            minimum = true,
            "CU"
        );
        tracing::debug!(
            metric = "cu_estimated",
            known_cu = 0.0_f64,
            unknown_rate_runtimes = 0_u32,
            minimum = false,
            "CU"
        );
        tracing::warn!(
            metric = "error",
            source = "ipc",
            error_code = "MAX_RUNTIMES",
            "appel IPC en échec"
        );
        tracing::warn!(
            metric = "error",
            source = "notice",
            error_code = "COLAB_RATE_LIMITED",
            "mode dégradé actif"
        );
        tracing::info!(
            op = "list_runtimes",
            http_status = 200_u16,
            duration_ms = 1_u64,
            "sans marque : ignoré"
        );
    });
    let calls: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::from([
        ("create_runtime".to_owned(), map([("timeout", 1)])),
        ("list_runtimes".to_owned(), map([("200", 2), ("429", 1)])),
    ]);
    assert_eq!(m.calls, calls);
    assert_eq!(m.retries, map([("list_runtimes", 1)]));
    assert_eq!(
        m.latency_ms.get("list_runtimes"),
        Some(&LatencySummary {
            count: 3,
            p50_ms: 20,
            p95_ms: 30
        })
    );
    assert_eq!(
        m.latency_ms.get("create_runtime"),
        Some(&LatencySummary {
            count: 1,
            p50_ms: 40,
            p95_ms: 40
        })
    );
    assert_eq!(
        m.token_refreshes,
        BTreeMap::from([
            ("oauth".to_owned(), map([("ok", 1)])),
            ("runtime".to_owned(), map([("failed", 1)])),
        ])
    );
    assert_eq!(m.runtimes_created, 1);
    assert_eq!(
        m.runtimes_stopped,
        map([("creation_failed", 1), ("user", 1)])
    );
    assert!(
        (m.session_cu.known_cu - 0.75).abs() < 1e-12,
        "{:?}",
        m.session_cu
    );
    assert_eq!(m.session_cu.unknown_rate_runtimes, 1, "maximum vu");
    assert!(m.session_cu.minimum);
    assert_eq!(
        m.errors,
        BTreeMap::from([
            ("ipc".to_owned(), map([("MAX_RUNTIMES", 1)])),
            ("notice".to_owned(), map([("COLAB_RATE_LIMITED", 1)])),
        ])
    );
    assert_eq!(m.rejected_events, 0);
}

/// Les métriques ne dépendent pas du niveau de journal (ENF-OBS-003) : au
/// niveau `ERROR`, les événements `INFO` et `DEBUG` marqués sont comptés,
/// mais n'apparaissent pas dans le journal ; le niveau reste modifiable.
#[test]
fn partial_obs_010_metrics_do_not_depend_on_the_log_level() {
    let (m, text) = run(LogLevel::Error, |h| {
        tracing::info!(
            metric = "call",
            op = "get_subscription",
            http_status = 200_u16,
            duration_ms = 5_u64,
            "réponse reçue"
        );
        tracing::debug!(
            metric = "cu_estimated",
            known_cu = 0.5_f64,
            unknown_rate_runtimes = 0_u32,
            minimum = false,
            "CU"
        );
        tracing::info!("ligne sans marque");
        h.set_level(LogLevel::Debug).unwrap();
        tracing::debug!(
            op = "visible",
            "détail visible après le changement de niveau"
        );
    });
    assert_eq!(m.calls["get_subscription"], map([("200", 1)]));
    assert!((m.session_cu.known_cu - 0.5).abs() < 1e-12);
    assert!(!text.contains("réponse reçue"), "{text}");
    assert!(!text.contains("ligne sans marque"), "{text}");
    assert!(text.contains("détail visible"), "{text}");
}

/// Aucune donnée personnelle dans une métrique : un libellé hors de sa
/// règle (adresse, `client_id`, identifiant de projet ou de runtime,
/// `gaiaID`, URL `*.colab.dev`) n'est jamais gardé ; l'événement est compté
/// dans `rejected_events`, jamais rangé sous un libellé voisin.
#[test]
fn partial_obs_010_labels_outside_their_rule_are_rejected_never_kept() {
    let personal = [
        "someone@example.com",
        "123456-abc.apps.googleusercontent.com",
        "projects/my-project-42",
        "gaiaID=1234567890",
        "https://abc.us-east1.prod.r.colab.dev/api",
        "cv-0a1b2c3d-01jz000000000000000000000a",
    ];
    let (m, _) = run(LogLevel::Info, |_| {
        for p in personal {
            tracing::info!(
                metric = "call",
                op = p,
                http_status = 200_u16,
                duration_ms = 1_u64,
                "x"
            );
            tracing::warn!(metric = "retry", op = p, "x");
            tracing::info!(metric = "runtime_stopped", stop_reason = p, "x");
            tracing::warn!(metric = "error", source = "ipc", error_code = p, "x");
            tracing::info!(
                metric = "token_refresh",
                token_kind = p,
                outcome = "ok",
                "x"
            );
        }
        // Valeurs hors des listes fermées, champs manquants ou invalides.
        tracing::info!(
            metric = "runtime_stopped",
            stop_reason = "bored",
            "motif hors liste"
        );
        tracing::info!(metric = "runtime_stopped", "sans motif");
        tracing::info!(
            metric = "call",
            op = "list_runtimes",
            duration_ms = 1_u64,
            "sans statut"
        );
        tracing::info!(
            metric = "call",
            op = "list_runtimes",
            http_status = 99_u16,
            duration_ms = 1_u64,
            "statut hors HTTP"
        );
        tracing::info!(
            metric = "call",
            op = "list_runtimes",
            http_status = 200_u16,
            "sans durée"
        );
        tracing::info!(
            metric = "call",
            op = "List_Runtimes",
            http_status = 200_u16,
            duration_ms = 1_u64,
            "majuscules"
        );
        tracing::warn!(
            metric = "error",
            source = "ipc",
            error_code = "max_runtimes",
            "minuscules"
        );
        tracing::warn!(
            metric = "error",
            source = "elsewhere",
            error_code = "MAX_RUNTIMES",
            "source hors liste"
        );
        tracing::info!(
            metric = "token_refresh",
            token_kind = "oauth",
            outcome = "maybe",
            "issue hors liste"
        );
        tracing::debug!(
            metric = "cu_estimated",
            known_cu = -0.1_f64,
            unknown_rate_runtimes = 0_u32,
            minimum = false,
            "négatif"
        );
        tracing::debug!(
            metric = "cu_estimated",
            known_cu = f64::NAN,
            unknown_rate_runtimes = 0_u32,
            minimum = false,
            "NaN"
        );
        tracing::info!(metric = "unknown_metric", "nature inconnue");
    });
    let shown = format!("{m:?}");
    for p in personal {
        assert!(!shown.contains(p), "{p} gardé : {shown}");
    }
    assert!(
        m.calls.is_empty() && m.retries.is_empty() && m.latency_ms.is_empty(),
        "{m:?}"
    );
    assert!(
        m.runtimes_stopped.is_empty() && m.errors.is_empty(),
        "{m:?}"
    );
    assert!(m.token_refreshes.is_empty(), "{m:?}");
    assert_eq!(m.session_cu.known_cu, 0.0);
    assert_eq!(m.rejected_events, 5 * 6 + 12);
}

/// Percentile au rang le plus proche (« nearest rank ») ; valeurs exactes
/// sous 128 ms, borne haute d'un intervalle de largeur relative < 1/64
/// au-delà ; jamais de dépassement.
#[test]
fn partial_obs_010_latency_percentiles_use_nearest_rank_and_bounded_buckets() {
    let (m, _) = run(LogLevel::Info, |_| {
        for d in 1_u64..=100 {
            tracing::info!(
                metric = "call",
                op = "list_runtimes",
                http_status = 200_u16,
                duration_ms = d,
                "x"
            );
        }
        tracing::info!(
            metric = "call",
            op = "create_runtime",
            http_status = 200_u16,
            duration_ms = 1000_u64,
            "x"
        );
    });
    assert_eq!(
        m.latency_ms["list_runtimes"],
        LatencySummary {
            count: 100,
            p50_ms: 50,
            p95_ms: 95
        }
    );
    assert_eq!(m.latency_ms["create_runtime"].p50_ms, latency_bucket(1000));
    for v in 0..128 {
        assert_eq!(latency_bucket(v), v);
    }
    for v in [
        128_u64,
        129,
        1000,
        1007,
        1008,
        65_535,
        3_600_000,
        u64::MAX / 3,
    ] {
        let b = latency_bucket(v);
        assert!(b >= v, "{v} → {b}");
        assert!((b - v) * 64 < v, "{v} → {b} : écart trop grand");
        assert_eq!(latency_bucket(b), b, "borne stable");
    }
    assert_eq!(latency_bucket(u64::MAX), u64::MAX);
}

/// Refus journalisé (décision du 2026-12-12, 10 §4) : un `WARN`
/// `op = "metrics"` par nature de métrique et par session, avec la nature
/// et la raison, **jamais la valeur refusée** ; les refus suivants de la
/// même nature sont comptés sans journal. La ligne ne porte pas `metric` :
/// elle n'est pas une mesure (aucune récursion). Au niveau `ERROR`, aucun
/// `WARN`, mais le refus est compté.
#[test]
fn partial_obs_010_rejections_warn_once_per_kind_without_the_refused_value() {
    let email = "someone@example.com";
    let (m, text) = run(LogLevel::Info, |_| {
        tracing::info!(
            metric = "call",
            op = email,
            http_status = 200_u16,
            duration_ms = 1_u64,
            "x"
        );
        tracing::info!(
            metric = "call",
            op = "list_runtimes",
            duration_ms = 1_u64,
            "x"
        );
        tracing::warn!(metric = "retry", op = email, "x");
        tracing::info!(metric = email, "nature hors vocabulaire");
        tracing::info!(metric = "runtime_stopped", stop_reason = email, "x");
    });
    assert_eq!(m.rejected_events, 5);
    let warns: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|l| l["op"] == "metrics")
        .collect();
    let seen: Vec<(String, String, String)> = warns
        .iter()
        .map(|l| {
            assert!(l.get("metric").is_none(), "ligne marquée : {l}");
            // L'événement d'origine est journalisé par son émetteur ; la
            // ligne du refus, elle, ne reprend jamais la valeur refusée.
            assert!(!l.to_string().contains(email), "valeur reprise : {l}");
            assert_eq!(l["msg"], telemetry::REJECTION_MSG);
            (
                l["level"].as_str().unwrap().to_owned(),
                l["metric_kind"].as_str().unwrap().to_owned(),
                l["reason"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let w = |k: &str, r: &str| ("WARN".to_owned(), k.to_owned(), r.to_owned());
    assert_eq!(
        seen,
        vec![
            w("call", "op"),
            w("retry", "op"),
            w("unknown", "unknown_metric"),
            w("runtime_stopped", "stop_reason"),
        ]
    );
    let (m, text) = run(LogLevel::Error, |_| {
        tracing::warn!(metric = "retry", op = email, "x");
    });
    assert_eq!(m.rejected_events, 1);
    assert!(text.is_empty(), "{text}");
}

/// Octets transférés (jalon 5, lot A) : somme par sens, quel que soit le
/// niveau de journal ; un sens hors de `upload`/`download` ou un événement
/// sans `bytes` est refusé, jamais compté.
#[test]
fn partial_obs_010_transferred_bytes_are_summed_by_direction() {
    let (m, _) = run(LogLevel::Error, |_| {
        for (direction, bytes) in [("upload", 8_u64), ("upload", 4), ("download", 5)] {
            tracing::debug!(
                metric = "transfer",
                op = "contents_put_chunk",
                direction,
                bytes,
                "octets transférés"
            );
        }
        tracing::debug!(
            metric = "transfer",
            op = "contents_put_chunk",
            direction = "sideways",
            bytes = 1_u64,
            "octets transférés"
        );
        tracing::debug!(
            metric = "transfer",
            op = "contents_put_chunk",
            direction = "upload",
            "octets transférés"
        );
    });
    assert_eq!(m.transferred_bytes, map([("upload", 12), ("download", 5)]));
    assert_eq!(m.rejected_events, 2);
}
