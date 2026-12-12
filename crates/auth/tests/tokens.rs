//! Jeton d'accès en mémoire et rafraîchissement (EXF-AUTH-010, 011),
//! déconnexion (EXF-AUTH-013), jeton expiré ou révoqué (ENF-RES-002),
//! journal des appels OAuth (ENF-OBS-001).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use collabview_auth::{CLIENT_SECRET_KEY, PERMISSIONS_URL, REFRESH_TOKEN_KEY};
use collabview_core::auth::{AuthError, AuthState};
use collabview_core::ports::TokenProvider;
use collabview_testkit::logs::LogCapture;
use collabview_testkit::oauth::{ACCESS_TOKEN_LIFETIME_S, RevokeFault, TokenFault};
use support::Env;
use tracing::Level;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exf_auth_010_ten_concurrent_calls_with_expiring_token_refresh_once() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let first = svc.access_token().await.unwrap();
    // Moins de 5 min restantes : rafraîchissement nécessaire.
    env.clock
        .advance(Duration::from_secs(ACCESS_TOKEN_LIFETIME_S - 299));
    let calls: Vec<_> = (0..10)
        .map(|_| {
            let svc = svc.clone();
            tokio::spawn(async move { svc.access_token().await })
        })
        .collect();
    let mut tokens = Vec::new();
    for c in calls {
        tokens.push(c.await.unwrap().unwrap().0.expose_secret().to_owned());
    }
    assert_eq!(
        env.oauth.refresh_calls(),
        1,
        "un seul appel au point de jeton"
    );
    assert!(tokens.iter().all(|t| t == &tokens[0]));
    assert_ne!(tokens[0], first.0.expose_secret());
}

#[tokio::test]
async fn exf_auth_010_token_is_kept_in_memory_while_more_than_5_minutes_remain() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let a = svc.access_token().await.unwrap();
    env.clock
        .advance(Duration::from_secs(ACCESS_TOKEN_LIFETIME_S - 301));
    let b = svc.access_token().await.unwrap();
    assert_eq!(a.0.expose_secret(), b.0.expose_secret());
    assert_eq!(env.oauth.refresh_calls(), 0);
}

/// EXF-DAT-007 : l'échéance du jeton en mémoire est un compte à rebours,
/// mesuré sur l'horloge monotone. Une heure murale reculée de 10 min ne
/// doit pas prolonger un jeton qui arrive à expiration.
#[tokio::test]
async fn exf_dat_007_access_token_expiry_ignores_a_wall_clock_jump_back() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let a = svc.access_token().await.unwrap();
    // Moins de 5 min restantes en temps écoulé réel…
    env.clock
        .advance(Duration::from_secs(ACCESS_TOKEN_LIFETIME_S - 299));
    // … mais l'heure murale recule de 10 min.
    env.clock.jump_wall(time::Duration::minutes(-10));
    let b = svc.access_token().await.unwrap();
    assert_eq!(env.oauth.refresh_calls(), 1, "rafraîchissement attendu");
    assert_ne!(a.0.expose_secret(), b.0.expose_secret());
}

/// EXF-DAT-007 : une heure murale avancée de 2 h n'expire pas un jeton
/// encore valide en temps écoulé.
#[tokio::test]
async fn exf_dat_007_access_token_survives_a_wall_clock_jump_forward() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let a = svc.access_token().await.unwrap();
    env.clock.jump_wall(time::Duration::hours(2));
    let b = svc.access_token().await.unwrap();
    assert_eq!(a.0.expose_secret(), b.0.expose_secret());
    assert_eq!(env.oauth.refresh_calls(), 0);
}

#[tokio::test]
async fn exf_auth_010_rejected_token_is_refreshed_at_once_and_never_returned() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let rejected = svc.access_token().await.unwrap();
    let fresh = svc.refresh_after_rejection(&rejected).await.unwrap();
    assert_ne!(fresh.0.expose_secret(), rejected.0.expose_secret());
    assert_eq!(env.oauth.refresh_calls(), 1);
    // Refus concurrent du même jeton : le jeton courant, sans nouvel appel.
    let again = svc.refresh_after_rejection(&rejected).await.unwrap();
    assert_eq!(again.0.expose_secret(), fresh.0.expose_secret());
    assert_eq!(env.oauth.refresh_calls(), 1);
}

#[tokio::test]
async fn exf_auth_010_access_token_after_restart_is_obtained_from_vault_refresh_token() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    drop(svc);
    // Nouveau processus : rien en mémoire, jeton de rafraîchissement au coffre.
    let svc = env.service().await;
    assert_eq!(svc.state(), AuthState::Connected);
    let t = svc.access_token().await.unwrap();
    assert!(t.0.expose_secret().starts_with("ya29.fake-access-"));
    assert_eq!(env.oauth.refresh_calls(), 1);
}

#[tokio::test]
async fn exf_auth_011_invalid_grant_requires_reauth_and_deletes_the_failed_entry() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let rt = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    env.oauth.invalidate_refresh_token(&rt);
    let mut states = svc.subscribe();
    env.clock.advance(Duration::from_secs(3600));
    let err = svc.access_token().await.unwrap_err();
    assert_eq!(err, AuthError::ReauthRequired);
    assert_eq!(svc.state(), AuthState::ReauthRequired);
    assert!(
        states.has_changed().unwrap(),
        "changement d'état non publié"
    );
    assert_eq!(*states.borrow_and_update(), AuthState::ReauthRequired);
    assert!(
        env.vault.value(REFRESH_TOKEN_KEY).is_none(),
        "entrée conservée"
    );
    // Ensuite : reconnexion nécessaire, sans nouvel appel au point de jeton.
    let calls = env.oauth.refresh_calls();
    assert_eq!(
        svc.access_token().await.unwrap_err(),
        AuthError::ReauthRequired
    );
    assert_eq!(env.oauth.refresh_calls(), calls);
}

#[tokio::test]
async fn exf_auth_011_newer_token_written_meanwhile_is_kept_and_retried() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let rt1 = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    // Un autre processus (CLI `login`) a écrit rt2 entre la lecture et l'échec.
    let rt2 = "1//fake-refresh-autre-processus-0gYbXk7Q";
    env.oauth
        .register_refresh_token(rt2, collabview_auth::SCOPE_COLAB);
    env.vault.swap_after_next_get(REFRESH_TOKEN_KEY, rt2);
    env.oauth.invalidate_refresh_token(&rt1);
    env.clock.advance(Duration::from_secs(3600));
    let t = svc.access_token().await.unwrap();
    assert!(t.0.expose_secret().starts_with("ya29.fake-access-"));
    assert_eq!(env.vault.value(REFRESH_TOKEN_KEY).as_deref(), Some(rt2));
    assert_eq!(
        env.oauth.refresh_calls(),
        2,
        "nouvel essai avec le jeton récent"
    );
    assert_eq!(svc.state(), AuthState::Connected);
}

#[tokio::test]
async fn exf_auth_011_server_error_is_unavailable_and_keeps_the_entry() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    env.oauth.fail_token(TokenFault::Server(503), 1);
    env.clock.advance(Duration::from_secs(3600));
    assert_eq!(
        svc.access_token().await.unwrap_err(),
        AuthError::Unavailable
    );
    assert!(env.vault.value(REFRESH_TOKEN_KEY).is_some());
    assert_eq!(svc.state(), AuthState::Connected);
    // Aucune relance automatique (la spec n'en prévoit pas pour OAuth).
    assert_eq!(env.oauth.refresh_calls(), 1);
}

#[tokio::test]
async fn slow_token_endpoint_fails_after_the_http_timeout() {
    let mut env = Env::new().await;
    env.settings.http_timeout = Duration::from_millis(300);
    let svc = env.service().await;
    env.login(&svc).await;
    env.oauth
        .fail_token(TokenFault::Delay(Duration::from_secs(3)), 1);
    env.clock.advance(Duration::from_secs(3600));
    assert_eq!(
        svc.access_token().await.unwrap_err(),
        AuthError::Unavailable
    );
}

#[tokio::test]
async fn enf_res_002_rejected_token_then_invalid_grant_requires_reauth() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let rt = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    env.oauth.invalidate_refresh_token(&rt);
    let token = svc.access_token().await.unwrap();
    // 401 de l'API → rafraîchissement forcé → invalid_grant.
    let err = svc.refresh_after_rejection(&token).await.unwrap_err();
    assert_eq!(err, AuthError::ReauthRequired);
    assert_eq!(svc.state(), AuthState::ReauthRequired);
}

#[tokio::test]
async fn exf_auth_013_logout_revokes_then_deletes_the_entry() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let rt = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    let report = svc.logout().await.unwrap();
    assert!(report.revoked);
    assert_eq!(report.code(), None);
    assert_eq!(env.oauth.revoke_calls(), 1);
    assert_eq!(env.oauth.revoked(), vec![rt]);
    assert!(env.vault.value(REFRESH_TOKEN_KEY).is_none());
    assert_eq!(svc.state(), AuthState::Disconnected);
    assert_eq!(
        svc.access_token().await.unwrap_err(),
        AuthError::NotConnected
    );
}

#[tokio::test]
async fn exf_auth_013_logout_network_failure_still_deletes_and_reports_revoke_failed() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    env.oauth.fail_revoke(RevokeFault::CloseConnection, 1);
    let report = svc.logout().await.unwrap();
    assert!(!report.revoked);
    assert_eq!(report.code(), Some("REVOKE_FAILED"));
    assert!(report.failure.is_some());
    assert_eq!(PERMISSIONS_URL, "https://myaccount.google.com/permissions");
    assert!(
        env.vault.value(REFRESH_TOKEN_KEY).is_none(),
        "suppression locale non faite"
    );
    assert_eq!(svc.state(), AuthState::Disconnected);
}

#[tokio::test]
async fn enf_obs_001_oauth_calls_are_logged_with_required_fields_and_no_secret() {
    let (capture, _guard) = LogCapture::install();
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    env.clock.advance(Duration::from_secs(3600));
    svc.access_token().await.unwrap();
    svc.logout().await.unwrap();
    let entries = capture.entries();
    for op in [
        "oauth_token_exchange",
        "oauth_token_refresh",
        "oauth_revoke",
    ] {
        let of_op: Vec<_> = entries
            .iter()
            .filter(|e| e.field("op") == Some(op))
            .collect();
        let departure = of_op.iter().find(|e| e.level == Level::DEBUG);
        let arrival = of_op.iter().find(|e| e.level == Level::INFO);
        let (Some(d), Some(a)) = (departure, arrival) else {
            panic!("{op} : départ DEBUG et arrivée INFO attendus : {of_op:#?}");
        };
        assert!(d.field("request_id").is_some());
        assert_eq!(a.field("request_id"), d.field("request_id"));
        assert_eq!(a.field("http_status"), Some("200"));
        assert!(a.field("duration_ms").is_some());
    }
    let all: String = entries.iter().map(|e| e.as_text() + "\n").collect();
    for secret in env.oauth.secrets_seen() {
        assert!(!all.contains(&secret), "secret journalisé : {secret}");
    }
}

/// Secret client absent du coffre au rafraîchissement : client non
/// configuré, pas « non connecté » (défaut de revue, passe 2).
#[tokio::test]
async fn exf_auth_010_refresh_without_client_secret_is_not_configured() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    env.vault.remove(CLIENT_SECRET_KEY);
    env.clock
        .advance(Duration::from_secs(ACCESS_TOKEN_LIFETIME_S));
    assert_eq!(
        svc.access_token().await.unwrap_err(),
        AuthError::NotConfigured
    );
}
