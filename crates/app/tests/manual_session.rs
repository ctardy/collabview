//! Session manuelle sur l'artefact instrumenté (ENF-TST-010) avec le faux
//! Colab (100 ms de latence) et le faux OAuth de `collabview-testkit`
//! (127.0.0.1, dans ce processus), coffre de test et dossiers temporaires.
//! Sert aux passages humains : clavier et lecteur d'écran (ENF-ACC-006,
//! procédure `docs/manual/acc-006-jalon2.md`). Jamais le vrai Google, le
//! vrai Colab ni `%APPDATA%\collabview`.
//!
//! Ce n'est pas un test : ignoré par défaut, il lance l'application, puis
//! attend qu'on ferme sa fenêtre (au plus 2 h). Exécution :
//! `cargo test --locked -p collabview-app --test manual_session -- --ignored --nocapture`
//! avec `E2E_COLLABVIEW_APP` (binaire construit avec `--features
//! test-fakes`) et `MANUAL_SCENARIO`, au choix :
//! - `connected` : client configuré, jeton au coffre, deux runtimes et
//!   trois types de GPU (dont un non éligible) ;
//! - `not_configured` : aucun client OAuth (assistant de démarrage) ;
//! - `vault_absent` : coffre indisponible (bandeau de mode dégradé) ;
//! - `offline` : client configuré, mais le faux Colab ferme toutes les
//!   connexions (bandeau hors ligne, vues d'erreur).
//!
//! Une valeur inconnue ou absente fait échouer le lancement (aucun scénario
//! par défaut).

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use collabview_engine::config::{self, ConfigEdit};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{FakeColab, Fault, Route};
use collabview_testkit::oauth::{FAKE_CLIENT_ID, FAKE_CLIENT_SECRET, FakeOAuth};
use serde_json::json;

const REFRESH_TOKEN: &str = "1//manual-refresh-token-0001";
/// Durée maximale d'une session.
const MAX_SESSION: Duration = Duration::from_secs(2 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Connected,
    NotConfigured,
    VaultAbsent,
    Offline,
}

fn scenario() -> Scenario {
    let v = std::env::var("MANUAL_SCENARIO").unwrap_or_else(|_| {
        panic!("MANUAL_SCENARIO absent : connected, not_configured, vault_absent ou offline")
    });
    match v.as_str() {
        "connected" => Scenario::Connected,
        "not_configured" => Scenario::NotConfigured,
        "vault_absent" => Scenario::VaultAbsent,
        "offline" => Scenario::Offline,
        other => panic!("MANUAL_SCENARIO inconnu : {other}"),
    }
}

fn write_config(cfg: &Path, client: bool) {
    std::fs::create_dir_all(cfg).unwrap();
    let file = cfg.join("config.toml");
    std::fs::write(&file, config::DEFAULT_CONFIG_TOML).unwrap();
    if client {
        config::save_edits(
            &file,
            &[ConfigEdit::ClientId(FAKE_CLIENT_ID.to_owned())],
            Vec::new(),
        )
        .unwrap();
    }
}

fn write_vault(vault: &Path, oauth: &FakeOAuth) {
    std::fs::write(
        vault,
        format!(
            "{}\t{FAKE_CLIENT_SECRET}\n{}\t{REFRESH_TOKEN}\n",
            collabview_auth::CLIENT_SECRET_KEY,
            collabview_auth::REFRESH_TOKEN_KEY
        ),
    )
    .unwrap();
    oauth.register_refresh_token(REFRESH_TOKEN, collabview_auth::SCOPE_COLAB);
}

#[test]
#[ignore = "session manuelle (ENF-ACC-006) : lancée à part, par un humain"]
fn manual_session_with_fakes() {
    let scenario = scenario();
    let app =
        PathBuf::from(std::env::var_os("E2E_COLLABVIEW_APP").expect("E2E_COLLABVIEW_APP absent"));
    assert!(app.is_file(), "{} : fichier absent", app.display());
    // Dossier temporaire gardé après la session : le journal sert au
    // compte rendu (à supprimer à la main ensuite).
    let dirs = tempfile::tempdir().unwrap().keep();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let clock = SimClock::following_real_time(time::UtcDateTime::now());
        let colab = FakeColab::start(clock).await;
        colab.accept_fake_oauth_tokens();
        colab.set_rest_latency(Some(Duration::from_millis(100)));
        colab.set_specs(vec![
            json!({"key": {"variant": "VARIANT_GPU", "accelerator": "T4", "shape": "SHAPE_STANDARD"}, "eligible": true}),
            json!({"key": {"variant": "VARIANT_GPU", "accelerator": "A100", "shape": "SHAPE_HIGHMEM"}, "eligible": true}),
            json!({"key": {"variant": "VARIANT_TPU", "accelerator": "V5E1", "shape": "SHAPE_STANDARD"}}),
        ]);
        colab.add_runtime("manual-runtime-1");
        colab.add_runtime("manual-runtime-2");
        let oauth = FakeOAuth::start().await;
        let cfg = dirs.as_path().join("cfg");
        let vault = dirs.as_path().join("coffre.txt");
        match scenario {
            Scenario::NotConfigured => write_config(&cfg, false),
            Scenario::Connected | Scenario::VaultAbsent | Scenario::Offline => {
                write_config(&cfg, true);
                write_vault(&vault, &oauth);
            }
        }
        if scenario == Scenario::VaultAbsent {
            // Témoin de panne du coffre de test (`TestVault`, voir e2e.rs).
            let mut marker = vault.as_os_str().to_owned();
            marker.push(".absent");
            std::fs::write(PathBuf::from(marker), "").unwrap();
        }
        if scenario == Scenario::Offline {
            for route in [Route::Subscription, Route::RuntimeSpecs, Route::ListRuntimes] {
                colab.inject(route, Fault::CloseConnection, 100_000);
            }
        }
        let mut cmd = Command::new(&app);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("COLLABVIEW_") {
                cmd.env_remove(name);
            }
        }
        cmd.arg(format!("--config-dir={}", cfg.display()))
            .arg(format!("--data-dir={}", dirs.as_path().join("data").display()))
            .arg(format!("--test-colab-url={}", colab.base_url()))
            .arg(format!("--test-oauth-url={}", oauth.base_url()))
            .arg(format!("--test-vault={}", vault.display()));
        println!(
            "Session manuelle ({scenario:?}) : dossiers {} ; fermez la fenêtre pour terminer.",
            dirs.as_path().display()
        );
        let mut child = cmd.spawn().expect("lancement de l'application");
        let waited = tokio::time::timeout(
            MAX_SESSION,
            tokio::task::spawn_blocking(move || child.wait()),
        )
        .await
        .expect("session de plus de 2 h : application laissée ouverte ?")
        .expect("attente de l'application")
        .expect("état de sortie de l'application");
        assert!(waited.success(), "l'application s'est terminée en erreur : {waited}");
        assert_eq!(colab.take_violations(), Vec::<String>::new());
        assert_eq!(oauth.take_violations(), Vec::<String>::new());
        println!(
            "Journal de l'application (dossier gardé) : {}",
            dirs.as_path().join("data").join("logs").display()
        );
    });
}
