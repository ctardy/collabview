//! ENF-SEC-001, ENF-AUTH-001 : aucun secret dans les journaux, les
//! messages et le dossier de données après une session complète.
//!
//! Seul test de ce binaire : l'abonné de journal est local au fil
//! (`with_default`) et le cache d'intérêt des points de journal de
//! `tracing` est global au processus ; un autre test en parallèle pourrait
//! faire taire des événements et rendre la preuve vide.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

mod support;

use std::path::Path;

use collabview_auth::REFRESH_TOKEN_KEY;
use collabview_core::ports::{ColabControl, TokenProvider};
use collabview_engine::config::LogLevel;
use collabview_engine::telemetry;
use support::session;

fn all_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            all_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

/// Session complète (connexion, appel Colab, 401 et rafraîchissement,
/// `invalid_grant`, déconnexion) avec journaux JSON réels dans le dossier
/// de données : aucun jeton factice nulle part.
#[test]
fn enf_sec_001_enf_auth_001_full_session_leaves_no_secret_in_logs_messages_or_data_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    collabview_engine::fs::create_private_dir_all(&data).unwrap();
    let writer = telemetry::file_writer(&data.join("logs")).unwrap();
    let (subscriber, _h) = telemetry::build_subscriber(writer, LogLevel::Debug, "test");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut messages = Vec::new();
    let secrets = tracing::subscriber::with_default(subscriber, || {
        rt.block_on(async {
            let s = session().await;
            let token = s.svc.access_token().await.unwrap();
            s.colab.accept_access_token(token.0.expose_secret());
            s.client.get_subscription().await.unwrap();
            // Jeton refusé : rafraîchissement, puis rejeu.
            s.colab.revoke_access_token(token.0.expose_secret());
            let fresh = s.svc.refresh_after_rejection(&token).await.unwrap();
            s.colab.accept_access_token(fresh.0.expose_secret());
            s.client.list_runtimes().await.unwrap();
            messages.push(format!("{:?} {:?}", s.svc, s.vault.keys()));
            // invalid_grant : messages d'erreur.
            let rt_value = s.vault.value(REFRESH_TOKEN_KEY).unwrap();
            s.oauth.invalidate_refresh_token(&rt_value);
            s.colab.revoke_access_token(fresh.0.expose_secret());
            let e = s.client.list_runtimes().await.unwrap_err();
            messages.push(format!("{e} {e:?}"));
            let report = s.svc.logout().await.unwrap();
            messages.push(format!("{report:?}"));
            s.oauth.secrets_seen()
        })
    });
    assert!(!secrets.is_empty());
    let mut files = Vec::new();
    all_files(&data, &mut files);
    let mut logged = false;
    for f in &files {
        let bytes = std::fs::read(f).unwrap();
        logged |= contains(&bytes, "oauth_token_exchange");
        for secret in &secrets {
            assert!(!contains(&bytes, secret), "{secret} dans {}", f.display());
        }
    }
    assert!(logged, "journal JSON vide : le test ne prouverait rien");
    for m in &messages {
        for secret in &secrets {
            assert!(!m.contains(secret.as_str()), "{secret} dans « {m} »");
        }
    }
}
