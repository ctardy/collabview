//! ENF-SEC-003 : aucune écoute réseau hors de la fenêtre de connexion.
//! Ports en écoute du processus lus par l'outil de l'OS
//! (`Get-NetTCPConnection`, indépendant de la langue de Windows).
//!
//! Seul test de ce binaire : un autre test en parallèle ouvrirait ses
//! propres ports (faux OAuth) dans le même processus.

#![cfg(target_os = "windows")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::BTreeSet;

use support::{Env, browse, port_closed};

/// Ports TCP en écoute de ce processus.
fn listening_ports() -> BTreeSet<u16> {
    let script = format!(
        "Get-NetTCPConnection -State Listen -OwningProcess {} -ErrorAction SilentlyContinue | ForEach-Object {{ $_.LocalPort }}",
        std::process::id()
    );
    let out = std::process::Command::new("powershell")
        // Voir crates/engine/src/fs.rs : jamais le PSModulePath hérité.
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().parse().unwrap())
        .collect()
}

fn port_of(url: &str) -> u16 {
    reqwest::Url::parse(url).unwrap().port().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enf_sec_003_no_port_listens_outside_the_login_window() {
    let env = Env::new().await;
    // Seule écoute attendue hors connexion : le faux OAuth du test.
    let baseline = BTreeSet::from([port_of(&env.oauth.base_url())]);
    assert_eq!(listening_ports(), baseline, "avant le démarrage");

    let svc = env.service().await;
    assert_eq!(listening_ports(), baseline, "après le démarrage");

    // Fenêtre de connexion : une écoute de plus, sur 127.0.0.1.
    let pending = svc.begin_login().await.unwrap();
    let port = pending.port();
    let mut during = baseline.clone();
    during.insert(port);
    assert_eq!(listening_ports(), during, "pendant la connexion");
    let (status, _) = browse(pending.authorization_url()).await.unwrap();
    assert_eq!(status, 200);
    pending.finish().await.unwrap();
    assert!(
        port_closed(port).await,
        "connexion acceptée après le callback"
    );
    assert_eq!(listening_ports(), baseline, "après le callback");

    // Annulation : libération de la connexion en cours.
    let pending = svc.begin_login().await.unwrap();
    let port = pending.port();
    drop(pending);
    assert!(
        port_closed(port).await,
        "connexion acceptée après l'annulation"
    );
    assert_eq!(listening_ports(), baseline, "après l'annulation");
}
