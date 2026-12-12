//! Coffre : sonde, délai de 30 s, contenu, affichage des secrets
//! (ENF-AUTH-001 à 003, 005, 006 ; ENF-RES-008).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use collabview_auth::{
    CLIENT_SECRET_KEY, KeyringVault, LoginError, REFRESH_TOKEN_KEY, VAULT_TIMEOUT, VaultService,
};
use collabview_core::SecretString;
use collabview_core::auth::{AccessToken, AuthState, VaultError, VaultUnavailableCause};
use collabview_core::ports::{SecretVault, TokenProvider};
use collabview_testkit::vault::{FakeVault, VaultMode};
use support::Env;

#[test]
fn enf_auth_003_secrets_are_redacted_in_debug() {
    let t = AccessToken(SecretString::new("ya29.fake-access-debug".to_owned()));
    let shown = format!("{t:?}");
    assert!(shown.contains("[REDACTED]"), "{shown}");
    assert!(!shown.contains("fake-access"), "{shown}");
}

#[tokio::test]
async fn enf_auth_003_login_objects_never_show_state_verifier_or_tokens() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let state = support::param(pending.authorization_url(), "state").unwrap();
    let shown = format!("{pending:?} {svc:?}");
    assert!(!shown.contains(&state), "{shown}");
    support::browse(pending.authorization_url()).await.unwrap();
    let outcome = pending.finish().await.unwrap();
    let shown = format!("{outcome:?} {svc:?}");
    for secret in env.oauth.secrets_seen() {
        assert!(!shown.contains(&secret), "{shown}");
    }
}

#[tokio::test]
async fn enf_auth_001_vault_holds_only_refresh_token_and_client_secret() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    svc.access_token().await.unwrap();
    assert_eq!(
        env.vault.keys(),
        vec![CLIENT_SECRET_KEY.to_owned(), REFRESH_TOKEN_KEY.to_owned()]
    );
    let rt = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    assert!(rt.starts_with("1//fake-refresh-"), "{rt}");
    // Jeton d'accès en mémoire seulement.
    assert!(
        env.vault
            .keys()
            .iter()
            .all(|k| !env.vault.value(k).unwrap().starts_with("ya29."))
    );
}

#[tokio::test]
async fn enf_auth_002_startup_probe_writes_reads_and_deletes() {
    let vault = Arc::new(FakeVault::default());
    let service = VaultService::new(vault.clone(), VAULT_TIMEOUT);
    service.probe().await.unwrap();
    assert_eq!(vault.calls(), 3, "écriture, lecture, suppression");
    assert!(
        vault.keys().is_empty(),
        "entrée sonde laissée dans le coffre"
    );
}

/// Le temps suspendu de tokio ne s'applique pas ici : il n'avance pas
/// pendant qu'une tâche `spawn_blocking` tourne. Le mécanisme est donc
/// vérifié en temps réel avec un délai court injecté ; la valeur de 30 s
/// est vérifiée à part (constante et défaut de `AuthSettings`).
const SHORT: Duration = Duration::from_millis(300);

#[test]
fn enf_auth_006_production_vault_timeout_is_30_s() {
    assert_eq!(VAULT_TIMEOUT, Duration::from_secs(30));
    let s = collabview_auth::AuthSettings::new(
        collabview_auth::OAuthEndpoints::production(),
        "x",
        collabview_auth::ScopeChoice::Full,
    );
    assert_eq!(s.vault_timeout, VAULT_TIMEOUT);
}

#[tokio::test]
async fn enf_auth_006_blocking_vault_fails_at_the_timeout_with_vault_locked_and_stays_responsive() {
    let vault = Arc::new(FakeVault::new(VaultMode::BlockUntilReleased));
    let service = VaultService::new(vault.clone(), SHORT);
    let ticks = Arc::new(AtomicU32::new(0));
    let ticker = {
        let ticks = ticks.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                ticks.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    let t0 = std::time::Instant::now();
    let err = service.get(REFRESH_TOKEN_KEY).await.unwrap_err();
    let elapsed = t0.elapsed();
    assert_eq!(err, VaultError::Locked);
    assert!(elapsed >= SHORT && elapsed < SHORT * 5, "{elapsed:?}");
    // L'exécuteur (fil unique du test) n'a pas été bloqué pendant l'attente.
    assert!(
        ticks.load(Ordering::SeqCst) >= 10,
        "{}",
        ticks.load(Ordering::SeqCst)
    );
    ticker.abort();
    vault.release();
}

#[tokio::test]
async fn enf_auth_006_enf_res_008_blocking_vault_at_startup_gives_vault_locked() {
    let mut env = Env::with_vault(FakeVault::new(VaultMode::BlockUntilReleased)).await;
    env.settings.vault_timeout = SHORT;
    let svc = env.bare_service().await;
    assert_eq!(
        svc.state(),
        AuthState::VaultUnavailable(VaultUnavailableCause::Locked)
    );
    let err = svc.begin_login().await.unwrap_err();
    assert_eq!(err.code(), "VAULT_LOCKED");
    env.vault.release();
}

#[tokio::test]
async fn enf_res_008_absent_vault_gives_vault_unavailable() {
    let env = Env::with_vault(FakeVault::new(VaultMode::Absent)).await;
    let svc = env.bare_service().await;
    assert_eq!(svc.state().as_str(), "vault_unavailable");
    assert_eq!(
        svc.save_client_secret(SecretString::new("x".to_owned()))
            .await
            .unwrap_err(),
        LoginError::Vault(VaultError::Unavailable)
    );
}

/// Service distinct de `collabview` : le test ne lit jamais les entrées
/// réelles de l'utilisateur.
const TEST_SERVICE: &str = "collabview-test-enf-auth-005";
const TEST_KEY: &str = "persistence";
/// Valeur fixe, sans secret : le second processus la reconnaît sans
/// passer par l'environnement (ENF-TST-004).
const TEST_VALUE: &str = "valeur-de-test-enf-auth-005";

/// ENF-AUTH-005 : persistance réelle entre deux processus. Coffre RÉEL
/// (Windows : Gestionnaire d'identification), service de test distinct :
/// lancé seulement à la demande (`--ignored`), jamais par `cargo test`
/// ordinaire. Le premier processus écrit et lance le second (test
/// `…_second_process`), qui relit puis supprime ; le premier vérifie
/// l'absence.
#[test]
#[ignore = "coffre réel du système : à lancer explicitement (--ignored)"]
fn enf_auth_005_real_vault_persists_across_two_processes() {
    let vault = KeyringVault::open_service(TEST_SERVICE).unwrap();
    let key = collabview_auth::vault_key(TEST_KEY);
    vault
        .put(&key, &SecretString::new(TEST_VALUE.to_owned()))
        .unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "enf_auth_005_second_process",
            "--ignored",
            "--nocapture",
        ])
        .status()
        .unwrap();
    let left = vault.get(&key).unwrap().is_some();
    if left {
        vault.delete(&key).unwrap();
    }
    assert!(status.success(), "second processus en échec");
    assert!(!left, "entrée non supprimée par le second processus");
}

/// Second processus de ENF-AUTH-005 (lancé par le premier) : relit puis
/// supprime.
#[test]
#[ignore = "lancé par enf_auth_005_real_vault_persists_across_two_processes"]
fn enf_auth_005_second_process() {
    let vault = KeyringVault::open_service(TEST_SERVICE).unwrap();
    let key = collabview_auth::vault_key(TEST_KEY);
    let got = vault
        .get(&key)
        .unwrap()
        .expect("entrée absente dans le second processus");
    assert_eq!(got.expose_secret(), TEST_VALUE);
    vault.delete(&key).unwrap();
}

/// ENF-AUTH-002 : hors de Windows (cible actuelle, 00-index §9), aucun
/// magasin n'est lié : ouverture refusée explicitement, sans repli.
#[cfg(not(target_os = "windows"))]
#[test]
fn enf_auth_002_without_native_store_open_is_vault_unavailable() {
    assert_eq!(
        KeyringVault::open_service(TEST_SERVICE).unwrap_err(),
        VaultError::Unavailable
    );
}
