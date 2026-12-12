//! ENF-ERR-004 : une panique est journalisée (`ERROR`, sans secret) par un
//! hook avant la fin du processus. Fichier de test à part : l'abonné global
//! et le hook de panique sont propres au processus.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io;
use std::sync::{Arc, Mutex};

use collabview_engine::config::LogLevel;
use collabview_engine::telemetry;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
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

#[test]
fn enf_err_004_panic_is_logged_as_error_without_secret() {
    let capture = Capture::default();
    let _handle = telemetry::init_global(capture.clone(), LogLevel::Info, "0.1.0-test").unwrap();
    telemetry::install_panic_hook();

    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJmYWtlIn0.ZmFrZS1zaWduYXR1cmU";
    let result = std::thread::spawn(move || {
        panic!("panique provoquée, jeton {jwt}");
    })
    .join();
    assert!(result.is_err(), "le fil devait paniquer");

    let text = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    let line = text
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["level"] == "ERROR")
        .unwrap_or_else(|| panic!("aucune entrée ERROR : {text}"));
    let payload = line["panic_payload"].as_str().unwrap();
    assert!(payload.contains("panique provoquée"), "{line}");
    assert!(
        line["panic_location"]
            .as_str()
            .unwrap()
            .contains("enf_err_004_panic_hook.rs"),
        "{line}"
    );
    assert!(!text.contains(jwt), "secret présent : {text}");

    // Un second abonné global est refusé explicitement.
    let second = telemetry::init_global(Capture::default(), LogLevel::Info, "x");
    assert!(matches!(
        second,
        Err(telemetry::TelemetryError::AlreadyInstalled(_))
    ));
}
