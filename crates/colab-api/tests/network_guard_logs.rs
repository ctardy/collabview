//! Garde réseau (ENF-COL-011), journal de chaque appel sortant
//! (ENF-OBS-001) sans secret, copie épinglée du contrat (04 §1).

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use collabview_colab::contract::CONTRACT_REVISION;
use collabview_colab::endpoint::{PRODUCTION_API, check_api_base, check_runtime_url};
use collabview_colab::{
    BuildKind, ClientBuildError, ColabClient, ColabEndpoint, HttpFactory, JupyterClient,
};
use collabview_core::SecretString;
use collabview_core::colab::ConnectionInfo;
use collabview_core::gateway::RemotePath;
use collabview_core::ports::ColabControl;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::logs::LogCapture;
use collabview_testkit::tokens::FakeTokens;
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use support::{env, fast_config};
use tracing::Level;

fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}

#[test]
fn enf_col_011_test_build_is_test_fakes() {
    assert_eq!(BuildKind::current(), BuildKind::TestFakes);
}

#[test]
fn enf_col_011_test_build_refuses_any_host_but_loopback() {
    let k = BuildKind::TestFakes;
    assert!(check_api_base(k, &url("http://127.0.0.1:8123/")).is_ok());
    for bad in [
        PRODUCTION_API,
        "http://localhost:8123/",
        "http://127.0.0.2:8123/",
        "http://[::1]:8123/",
        "https://example.com/",
    ] {
        assert!(
            matches!(
                check_api_base(k, &url(bad)),
                Err(ClientBuildError::HostRefused { .. })
            ),
            "{bad} doit être refusé en build de test"
        );
    }
    assert!(check_runtime_url(k, &url("http://127.0.0.1:9/rt/x")).is_ok());
    assert!(check_runtime_url(k, &url("https://8080-abc.prod.colab.dev/")).is_err());
}

#[test]
fn enf_col_011_test_build_factory_refuses_real_colab() {
    let http = HttpFactory::new(&fast_config().timeouts).unwrap();
    let tokens = Arc::new(FakeTokens::constant("t"));
    let clock = Arc::new(collabview_testkit::clock::SimClock::new(
        collabview_testkit::fake::test_epoch(),
    ));
    let err = ColabClient::new(
        &http,
        ColabEndpoint::production(),
        tokens,
        clock,
        fast_config(),
    )
    .err();
    assert!(
        matches!(err, Some(ClientBuildError::HostRefused { .. })),
        "{err:?}"
    );
    assert!(ColabEndpoint::loopback("http://example.com/").is_err());
    let conn = ConnectionInfo {
        url: SecretString::new("https://8080-abc.prod.colab.dev".to_owned()),
        token: SecretString::new("t".to_owned()),
        expire_time: test_epoch(),
    };
    assert!(matches!(
        JupyterClient::new(&http, &conn, fast_config()).err(),
        Some(ClientBuildError::HostRefused { .. })
    ));
}

#[test]
fn enf_col_011_published_build_allows_only_real_colab() {
    let k = BuildKind::Published;
    assert!(check_api_base(k, &url(PRODUCTION_API)).is_ok());
    for bad in [
        "http://127.0.0.1:8123/",
        "http://colaboratory.googleapis.com/",
        "https://colaboratory.googleapis.com.evil.example/",
        "https://example.com/",
    ] {
        assert!(
            check_api_base(k, &url(bad)).is_err(),
            "{bad} doit être refusé dans le binaire publié"
        );
    }
    // URL du runtime : fournie par l'API ; HTTPS et hôte en `*.colab.dev`
    // exigés (CONNAISSANCES du 2026-12-11 : la région varie).
    for good in [
        "https://8080-abc.prod.colab.dev/",
        "https://sous-domaine.us-east1.prod.r.colab.dev/",
        "https://sous-domaine.us-central1.prod.r.colab.dev/",
    ] {
        assert!(check_runtime_url(k, &url(good)).is_ok(), "{good}");
    }
    for bad in [
        "http://8080-abc.prod.colab.dev/",
        "http://127.0.0.1:9/",
        "https://colab.dev.evil.com/",
        "https://sous-domaine.us-east1.prod.r.colab.dev.evil.com/",
        "https://xcolab.dev/",
        "https://colab.dev/",
        "https://evil.example/",
        "https://127.0.0.1/",
    ] {
        assert!(
            check_runtime_url(k, &url(bad)).is_err(),
            "{bad} doit être refusé dans le binaire publié"
        );
    }
}

#[tokio::test]
async fn enf_obs_001_outgoing_call_has_debug_departure_and_info_arrival() {
    let (logs, _g) = LogCapture::install();
    let e = env().await;
    e.client.get_subscription().await.unwrap();
    let depart = logs.with_message("appel sortant");
    let arrive = logs.with_message("réponse reçue");
    assert_eq!(depart.len(), 1, "{}", logs.text());
    assert_eq!(arrive.len(), 1, "{}", logs.text());
    assert_eq!(depart[0].level, Level::DEBUG);
    assert_eq!(arrive[0].level, Level::INFO);
    let rid = depart[0].field("request_id").unwrap();
    assert_eq!(rid.len(), 36, "UUID");
    assert_eq!(arrive[0].field("request_id"), Some(rid));
    assert_eq!(depart[0].field("op"), Some("get_subscription"));
    assert_eq!(arrive[0].field("op"), Some("get_subscription"));
    assert_eq!(arrive[0].field("http_status"), Some("200"));
    assert!(arrive[0].field("duration_ms").is_some());
}

#[tokio::test]
async fn enf_obs_001_runtime_calls_logged_without_secrets() {
    let (logs, _g) = LogCapture::install();
    let e = env().await;
    let (rt, j) = e.runtime("cv-abcdefgh-0301").await;
    j.make_dir(&RemotePath("content/collabview".to_owned()))
        .await
        .unwrap();
    let failed = j
        .read_range(&RemotePath("content/absent.txt".to_owned()), 0, 5)
        .await;
    assert!(failed.is_err());
    let text = logs.text();
    assert!(
        !text.contains(rt.connection.token.expose_secret()),
        "jeton du proxy jamais journalisé"
    );
    assert!(
        !text.contains("/rt/cv-abcdefgh-0301"),
        "URL authentifiée jamais journalisée en entier"
    );
    assert!(
        !text.contains("jeton-oauth-factice"),
        "jeton OAuth jamais journalisé"
    );
    let arrivals: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|l| l.field("op") == Some("contents_put_dir") && l.message == "réponse reçue")
        .collect();
    assert_eq!(arrivals.len(), 1, "{text}");
    assert_eq!(arrivals[0].field("host"), Some("127.0.0.1"));
    let fail: Vec<_> = logs.with_message("réponse en échec");
    assert_eq!(fail.len(), 1, "{text}");
    assert_eq!(fail[0].field("http_status"), Some("404"));
    assert!(fail[0].level == Level::WARN || fail[0].level == Level::ERROR);
}

#[test]
fn pinned_contract_sha256_and_revision_match() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("contract");
    let sums = std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    let mut n = 0;
    for line in sums.lines().filter(|l| !l.trim().is_empty()) {
        let (hash, file) = line.split_once("  ").unwrap();
        let bytes = std::fs::read(dir.join(file)).unwrap();
        let actual: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(actual, hash, "empreinte de {file}");
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["revision"], CONTRACT_REVISION, "révision de {file}");
        n += 1;
    }
    assert_eq!(n, 2);
}

/// Reliquat du lot 1b (CONNAISSANCES, « Hôte de `connectionInfo.url` ») :
/// le sous-domaine (et la région) d'un runtime ne sont jamais journalisés.
#[test]
fn enf_sec_001_runtime_log_host_masks_subdomain() {
    use collabview_colab::endpoint::log_host;
    let real = url("https://abc123def.us-east1.prod.r.colab.dev/tree?x=1");
    assert_eq!(log_host(&real), "[REDACTED].colab.dev");
    assert_eq!(log_host(&url("http://127.0.0.1:4100/rt/x")), "127.0.0.1");
    // Hôte qui n'est pas un runtime : rendu tel quel (refusé par la garde).
    assert_eq!(log_host(&url("https://example.org/")), "example.org");
}
