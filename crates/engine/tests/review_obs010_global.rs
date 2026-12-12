//! Relecture indépendante ENF-OBS-010 (non commité) : abonné **global**
//! (`init_global`, comme l'application et la CLI) avec le filtre du journal
//! désormais propre à sa couche. Le niveau rechargé doit valoir pour les
//! sites d'appel déjà enregistrés (cache d'intérêt), dans les deux sens.
//! Un seul test : l'abonné global est unique par processus.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io;
use std::sync::{Arc, Mutex};

use collabview_engine::config::LogLevel;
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

fn debug_line(tag: &str) {
    tracing::debug!(tag, "ligne debug");
}

fn info_line(tag: &str) {
    tracing::info!(tag, "ligne info");
}

fn metric_line() {
    tracing::debug!(
        metric = "cu_estimated",
        known_cu = 0.5_f64,
        unknown_rate_runtimes = 0_u32,
        minimum = false,
        "CU"
    );
}

#[test]
fn review_global_subscriber_level_reload_applies_to_registered_callsites() {
    let capture = Capture::default();
    let handle = telemetry::init_global(capture.clone(), LogLevel::Info, "0.1.0-test").unwrap();
    debug_line("d_info");
    info_line("i_info");
    metric_line();
    handle.set_level(LogLevel::Debug).unwrap();
    debug_line("d_debug");
    info_line("i_debug");
    handle.set_level(LogLevel::Error).unwrap();
    debug_line("d_error");
    info_line("i_error");
    metric_line();
    handle.set_level(LogLevel::Info).unwrap();
    info_line("i_info2");
    let text = capture.text();
    let has = |tag: &str| text.contains(&format!("\"tag\":\"{tag}\""));
    assert!(!has("d_info"), "{text}");
    assert!(has("i_info"), "{text}");
    assert!(has("d_debug"), "DEBUG absent après rechargement : {text}");
    assert!(has("i_debug"), "{text}");
    assert!(!has("d_error") && !has("i_error"), "{text}");
    assert!(has("i_info2"), "{text}");
    assert!(
        !text.contains("CU estimés") && !text.contains("\"msg\":\"CU\""),
        "{text}"
    );
    let m = handle.metrics();
    assert!((m.session_cu.known_cu - 1.0).abs() < 1e-12, "{m:?}");
}
