//! ENF-OBS-003 et ENF-OBS-004 (10 §2). Chaque test installe son abonné
//! pour le seul fil courant (`with_default`) : aucun état global partagé.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io;
use std::sync::{Arc, Mutex};

use collabview_core::SecretString;
use collabview_engine::config::LogLevel;
use collabview_engine::telemetry::{self, REDACTED};
use serde_json::Value;
use tracing_subscriber::fmt::MakeWriter;

/// Destination en mémoire des lignes de journal.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
    fn lines(&self) -> Vec<Value> {
        self.text()
            .lines()
            .map(|l| serde_json::from_str(l).expect("chaque ligne est un objet JSON"))
            .collect()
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

fn with_logs(level: LogLevel, f: impl FnOnce(&telemetry::TelemetryHandle)) -> Capture {
    let capture = Capture::default();
    let (subscriber, handle) = telemetry::build_subscriber(capture.clone(), level, "0.1.0-test");
    tracing::subscriber::with_default(subscriber, || f(&handle));
    capture
}

const FAKE_JWT: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJmYWtlIn0.ZmFrZS1zaWduYXR1cmU";

#[test]
fn enf_obs_004_secret_string_is_never_written() {
    let logs = with_logs(LogLevel::Debug, |_| {
        let secret = SecretString::new("valeur-secrete-1234".to_owned());
        tracing::info!(secret = ?secret, "structure avec secret");
        tracing::info!("dans le message : {:?}", secret);
    });
    let text = logs.text();
    assert!(!text.contains("valeur-secrete-1234"), "{text}");
    assert!(text.contains(REDACTED), "{text}");
}

#[test]
fn enf_obs_004_sensitive_field_names_are_redacted() {
    let logs = with_logs(LogLevel::Debug, |_| {
        tracing::info!(
            authorization = "Bearer opaque-access-1",
            x_colab_runtime_proxy_token = "opaque-proxy-2",
            token = "opaque-token-3",
            access_token = "opaque-access-4",
            refresh_token = "opaque-refresh-5",
            client_secret = "opaque-client-6",
            "requête"
        );
    });
    let text = logs.text();
    for value in [
        "opaque-access-1",
        "opaque-proxy-2",
        "opaque-token-3",
        "opaque-access-4",
        "opaque-refresh-5",
        "opaque-client-6",
    ] {
        assert!(!text.contains(value), "{value} présent : {text}");
    }
    let line = &logs.lines()[0];
    assert_eq!(line["token"], REDACTED);
    assert_eq!(line["authorization"], REDACTED);
}

#[test]
fn enf_obs_004_request_headers_and_bodies_are_redacted() {
    let logs = with_logs(LogLevel::Debug, |_| {
        let headers = vec![
            ("Authorization", "Bearer opaque-hdr-1"),
            ("X-Colab-Runtime-Proxy-Token", "opaque-hdr-2"),
            ("Accept", "application/json"),
        ];
        tracing::debug!(headers = ?headers, "en-têtes");
        let body =
            r#"{"access_token":"opaque-body-3","expires_in":3599,"refresh_token":"opaque-body-4"}"#;
        tracing::debug!(body = %body, "réponse du point de jeton");
        tracing::warn!("jeton du proxy {FAKE_JWT} refusé");
        tracing::info!(connection = %format!("connectionInfo {{ token: {FAKE_JWT} }}"), "runtime");
    });
    let text = logs.text();
    for value in [
        "opaque-hdr-1",
        "opaque-hdr-2",
        "opaque-body-3",
        "opaque-body-4",
        FAKE_JWT,
        "ZmFrZS1zaWduYXR1cmU",
    ] {
        assert!(!text.contains(value), "{value} présent : {text}");
    }
    assert!(
        text.contains("application/json"),
        "valeur non sensible conservée : {text}"
    );
    assert!(
        text.contains("3599"),
        "valeur non sensible conservée : {text}"
    );
}

#[test]
fn enf_obs_004_lines_are_json_with_required_and_correlation_fields() {
    let logs = with_logs(LogLevel::Info, |handle| {
        let span = tracing::info_span!("appel", request_id = "req-42", op = "get_subscription");
        let _guard = span.enter();
        tracing::info!(http_status = 200u16, duration_ms = 12u64, "appel terminé");
        assert!(!handle.session_id().is_empty());
    });
    let lines = logs.lines();
    assert_eq!(lines.len(), 1);
    let l = &lines[0];
    for key in ["ts", "level", "target", "msg", "app_version", "session_id"] {
        assert!(l.get(key).is_some(), "champ {key} absent : {l}");
    }
    assert_eq!(l["level"], "INFO");
    assert_eq!(l["msg"], "appel terminé");
    assert_eq!(l["app_version"], "0.1.0-test");
    assert_eq!(l["request_id"], "req-42");
    assert_eq!(l["op"], "get_subscription");
    assert_eq!(l["http_status"], 200);
    assert_eq!(l["duration_ms"], 12);
    let ts = l["ts"].as_str().unwrap();
    assert_eq!(ts.len(), "2026-12-11T10:00:00.000Z".len(), "{ts}");
    assert!(ts.ends_with('Z'), "{ts}");
}

#[test]
fn enf_obs_003_default_level_is_info() {
    let logs = with_logs(LogLevel::Info, |_| {
        tracing::debug!("détail invisible");
        tracing::info!("changement d'état");
    });
    let lines = logs.lines();
    assert_eq!(lines.len(), 1, "{}", logs.text());
    assert_eq!(lines[0]["msg"], "changement d'état");
}

#[test]
fn enf_obs_003_level_change_applies_without_restart() {
    let logs = with_logs(LogLevel::Info, |handle| {
        tracing::debug!("avant");
        handle.set_level(LogLevel::Debug).unwrap();
        tracing::debug!("après passage en debug");
        handle.set_level(LogLevel::Error).unwrap();
        tracing::warn!("masqué en error");
        tracing::error!("visible en error");
    });
    let msgs: Vec<String> = logs
        .lines()
        .iter()
        .map(|l| l["msg"].as_str().unwrap().to_owned())
        .collect();
    // Le changement de niveau est lui-même journalisé (INFO, changement
    // d'état) ; le second, vers ERROR, est filtré par le nouveau niveau.
    assert_eq!(
        msgs,
        [
            "niveau de journal modifié",
            "après passage en debug",
            "visible en error"
        ]
    );
}

#[test]
fn enf_obs_004_redact_text_examples() {
    assert_eq!(telemetry::redact_text("rien de secret"), "rien de secret");
    let out = telemetry::redact_text(&format!("a {FAKE_JWT} b"));
    assert_eq!(out, format!("a {REDACTED} b"));
    let out = telemetry::redact_text("Authorization: Bearer abc.def-ghi");
    assert!(!out.contains("abc.def-ghi"), "{out}");
    let out = telemetry::redact_text("token=xyz&state=ok");
    assert_eq!(out, format!("token={REDACTED}&state=ok"));
    assert!(telemetry::is_sensitive_key("X-Colab-Runtime-Proxy-Token"));
    assert!(telemetry::is_sensitive_key("connection.token"));
    assert!(!telemetry::is_sensitive_key("request_id"));
    assert!(!telemetry::is_sensitive_key("token_expires_in"));
}

#[test]
fn enf_obs_004_reserved_keys_are_never_overwritten() {
    let logs = with_logs(LogLevel::Debug, |handle| {
        let span = tracing::info_span!("s", session_id = "faux-session", ts = 1u64);
        let _g = span.enter();
        tracing::info!(
            level = "Debug",
            target = "faux",
            app_version = "9.9",
            msg = "faux",
            "vrai message"
        );
        handle.set_level(LogLevel::Debug).unwrap();
    });
    let lines = logs.lines();
    let l = &lines[0];
    assert_eq!(l["level"], "INFO", "{l}");
    assert_eq!(l["msg"], "vrai message", "{l}");
    assert_eq!(l["app_version"], "0.1.0-test", "{l}");
    assert_ne!(l["session_id"], "faux-session", "{l}");
    assert!(l["ts"].is_string(), "{l}");
    assert_eq!(l["field.level"], "Debug", "{l}");
    assert_eq!(l["field.target"], "faux", "{l}");
    assert_eq!(l["field.app_version"], "9.9", "{l}");
    assert_eq!(l["field.msg"], "faux", "{l}");
    assert_eq!(l["field.session_id"], "faux-session", "{l}");
    assert_eq!(l["field.ts"], 1, "{l}");
    // `set_level` ne doit pas écraser `level` (défaut relevé en revue).
    let changed = &lines[1];
    assert_eq!(changed["level"], "INFO", "{changed}");
    assert_eq!(changed["new_level"], "Debug", "{changed}");
}

#[test]
fn enf_obs_004_oauth_and_credential_fields_are_redacted() {
    let logs = with_logs(LogLevel::Debug, |_| {
        tracing::info!(
            code = "4/0Aopaque-code-1",
            code_verifier = "opaque-verifier-2",
            password = "opaque-pass-3",
            api_key = "opaque-key-4",
            client_secret = "opaque-secret-5",
            refresh_token = "opaque-refresh-6",
            "échange"
        );
        tracing::info!(
            "retour : code=opaque-code-7&state=s ; password: opaque-pass-8 ; \"api_key\": \"opaque-key-9\" ; code_verifier=opaque-verifier-10"
        );
    });
    let text = logs.text();
    for v in [
        "opaque-code-1",
        "opaque-verifier-2",
        "opaque-pass-3",
        "opaque-key-4",
        "opaque-secret-5",
        "opaque-refresh-6",
        "opaque-code-7",
        "opaque-pass-8",
        "opaque-key-9",
        "opaque-verifier-10",
    ] {
        assert!(!text.contains(v), "{v} présent : {text}");
    }
    assert!(text.contains("state=s"), "{text}");
}

#[test]
fn enf_obs_004_google_opaque_tokens_are_redacted_in_free_text() {
    let access = "ya29.a0AfB_opaque-Access_Token-123";
    let secret = "GOCSPX-opaque_Client-Secret42";
    let logs = with_logs(LogLevel::Debug, |_| {
        tracing::warn!("jeton {access} refusé, client {secret}");
        tracing::debug!(detail = %format!("[{access}] ({secret})"), "brut");
    });
    let text = logs.text();
    assert!(!text.contains("a0AfB_opaque"), "{text}");
    assert!(!text.contains("opaque_Client"), "{text}");
    assert!(!text.contains("ya29."), "{text}");
    assert!(!text.contains("GOCSPX-"), "{text}");
}

#[test]
fn enf_obs_004_runtime_url_keeps_only_masked_host_and_path() {
    let url = "https://8080-gpu-t4-s-abc123def-a.us-west1-0.prod.colab.dev/api/contents/content?colab-runtime-proxy-token=opaque-proxy-11&x=1";
    let logs = with_logs(LogLevel::Debug, |_| {
        tracing::info!(url = %url, "appel runtime");
        tracing::info!("GET {url} terminé");
    });
    let text = logs.text();
    assert!(!text.contains("abc123def"), "hôte non masqué : {text}");
    assert!(!text.contains("opaque-proxy-11"), "{text}");
    assert!(
        text.contains("colab.dev/api/contents/content"),
        "chemin attendu : {text}"
    );
    // Une URL hors runtime reste lisible.
    let logs = with_logs(LogLevel::Debug, |_| {
        tracing::info!("appel https://colaboratory.googleapis.com/v1beta/runtimes");
    });
    assert!(
        logs.text()
            .contains("https://colaboratory.googleapis.com/v1beta/runtimes")
    );
}

/// Reliquat du lot 1b (ENF-SEC-001) : jeton de rafraîchissement Google
/// (`1//…`) dans un texte libre.
#[test]
fn enf_sec_001_google_refresh_token_is_redacted_in_free_text() {
    let rt = "1//0gFAKE-refresh_token-Example-123";
    let out = telemetry::redact_text(&format!("échec avec {rt} puis fin"));
    assert!(!out.contains("0gFAKE"), "{out}");
    assert!(out.contains(REDACTED), "{out}");
    // Pas de faux positif sur un schéma d'URL ni sur un chemin ordinaire.
    for keep in ["http://127.0.0.1:8080/x", "v1//a", "a/1//b"] {
        assert_eq!(telemetry::redact_text(keep), keep);
    }
    let capture = with_logs(LogLevel::Debug, |_| {
        tracing::warn!(detail = %format!("jeton {rt}"), "refus");
    });
    assert!(!capture.text().contains("0gFAKE"), "{}", capture.text());
}

/// Reliquat du lot 1b (CONNAISSANCES, « Hôte de `connectionInfo.url` ») :
/// un hôte de runtime seul (sans schéma), dans un champ ou un texte, est
/// masqué comme dans une URL.
#[test]
fn enf_sec_001_bare_runtime_host_is_masked() {
    let host = "abc123def.us-east1.prod.r.colab.dev";
    let out = telemetry::redact_text(&format!("hôte {host}, fin"));
    assert!(!out.contains("abc123def"), "{out}");
    assert!(!out.contains("us-east1"), "{out}");
    assert!(out.contains(&format!("{REDACTED}.colab.dev")), "{out}");
    assert_eq!(telemetry::redact_text("127.0.0.1:4000"), "127.0.0.1:4000");
    let capture = with_logs(LogLevel::Debug, |_| {
        tracing::info!(host, "appel");
    });
    assert!(!capture.text().contains("abc123def"), "{}", capture.text());
}
