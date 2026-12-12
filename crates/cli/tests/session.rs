//! Composition complète : instance unique (ENF-CNC-006), jeton refusé
//! puis `invalid_grant` (ENF-RES-002), TLS non désactivable (ENF-SEC-002).

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

mod support;

use collabview_auth::REFRESH_TOKEN_KEY;
use collabview_core::auth::{AuthError, AuthState};
use collabview_core::colab::ColabError;
use collabview_core::ports::ColabControl;
use collabview_engine::config::DEFAULT_CONFIG_TOML;
use collabview_engine::instance;
use support::session;

#[test]
fn enf_cnc_006_cli_write_command_is_refused_with_app_running_while_app_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let config = tmp.path().join("config");
    collabview_engine::fs::create_private_dir_all(&data).unwrap();
    // L'application (ici le test) tient le verrou d'instance.
    let _app = instance::acquire(&data).unwrap();
    for command in [&["logout"][..], &["login", "--client-file", "absent.json"]] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_collabview-cli"))
            .arg("--config-dir")
            .arg(&config)
            .arg("--data-dir")
            .arg(&data)
            .args(command)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "{command:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("APP_RUNNING"), "{stderr}");
    }
    // Arrêt avant toute autre action : ni journaux, ni configuration
    // (donc ni coffre ni réseau, ouverts plus tard).
    let entries: Vec<_> = std::fs::read_dir(&data)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(entries, vec![instance::LOCK_FILE.to_owned()]);
    assert!(!config.exists());
}

#[test]
fn enf_sec_002_no_configuration_option_disables_tls_verification() {
    let text = DEFAULT_CONFIG_TOML.to_ascii_lowercase();
    let keys: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split('=').next())
        .collect();
    assert!(!keys.is_empty());
    for k in keys {
        for word in ["tls", "ssl", "cert", "verify", "insecure"] {
            assert!(!k.contains(word), "clé de configuration suspecte : {k}");
        }
    }
}

#[tokio::test]
async fn enf_res_002_colab_401_then_invalid_grant_sets_reauth_required() {
    let s = session().await;
    let rt_value = s.vault.value(REFRESH_TOKEN_KEY).unwrap();
    s.oauth.invalidate_refresh_token(&rt_value);
    // Le faux Colab n'accepte pas le jeton : 401, rafraîchissement forcé,
    // invalid_grant.
    let err = s.client.get_subscription().await.unwrap_err();
    assert_eq!(err, ColabError::Auth(AuthError::ReauthRequired));
    assert_eq!(s.svc.state(), AuthState::ReauthRequired);
    assert!(s.vault.value(REFRESH_TOKEN_KEY).is_none());
    assert_eq!(s.oauth.refresh_calls(), 1);
}
