//! EXF-DAT-005 : chaque changement d'état de connexion d'`AuthService`
//! passe par la machine de 03 §3.1 ; un arc absent est refusé, rendu en
//! erreur explicite et journalisé en `ERROR` en un seul point
//! (`collabview_auth::transition`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use collabview_auth::{AuthSettings, OAuthEndpoints, REFRESH_TOKEN_KEY, ScopeChoice};
use collabview_core::DomainError;
use collabview_core::auth::{AuthError, AuthState};
use collabview_core::ports::TokenProvider;
use collabview_testkit::logs::LogCapture;
use support::Env;
use tracing::Level;

/// L'application est déconnectée ; un autre processus (la CLI) écrit dans
/// le coffre un jeton que Google ne reconnaît plus. Le service rafraîchit,
/// reçoit `invalid_grant` et tente `disconnected → reauth_required`, arc
/// absent de 03 §3.1 : refus explicite, `ERROR`, état inchangé.
#[tokio::test]
async fn exf_dat_005_service_arc_outside_the_diagram_is_refused_and_logged() {
    let (logs, _guard) = LogCapture::install();
    let env = Env::new().await;
    let svc = env.service().await;
    assert_eq!(svc.state(), AuthState::Disconnected);
    env.vault
        .insert(REFRESH_TOKEN_KEY, "1//jeton-inconnu-de-google");

    let err = svc.access_token().await.unwrap_err();
    assert_eq!(
        err,
        AuthError::IllegalTransition(DomainError::IllegalTransition {
            machine: "auth",
            from: "disconnected",
            to: "reauth_required",
        })
    );
    assert_eq!(svc.state(), AuthState::Disconnected);
    // Le jeton refusé a bien été retiré du coffre (A-04).
    assert!(env.vault.value(REFRESH_TOKEN_KEY).is_none());
    let errors: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|e| e.level == Level::ERROR && e.field("op") == Some("auth_state"))
        .collect();
    assert_eq!(errors.len(), 1, "{}", logs.text());
    assert_eq!(errors[0].field("machine"), Some("auth"));
    assert_eq!(errors[0].field("from"), Some("disconnected"));
    assert_eq!(errors[0].field("to"), Some("reauth_required"));
}

/// `logout` sans client OAuth configuré : l'état reste `not_configured`
/// (avant le lot 1d, le service passait à `disconnected`, état réservé à un
/// client configuré, arc absent de 03 §3.1).
#[tokio::test]
async fn exf_dat_005_logout_while_not_configured_keeps_not_configured() {
    let env = Env::new().await;
    let settings = AuthSettings::new(
        OAuthEndpoints::loopback(&env.oauth.base_url()).unwrap(),
        "",
        ScopeChoice::Full,
    );
    let svc = collabview_auth::AuthService::start(
        settings,
        env.vault.clone(),
        std::sync::Arc::new(env.clock.clone()),
    )
    .await
    .unwrap();
    assert_eq!(svc.state(), AuthState::NotConfigured);
    svc.logout().await.unwrap();
    assert_eq!(svc.state(), AuthState::NotConfigured);
}

/// L'état initial vient de la sonde du coffre (`[*] -->`), sans transition
/// fictive depuis `disconnected`.
#[tokio::test]
async fn exf_dat_005_initial_state_is_the_probe_result_without_transition() {
    let (logs, _guard) = LogCapture::install();
    let env = Env::new().await;
    let svc = env.bare_service().await;
    assert_eq!(svc.state(), AuthState::Disconnected);
    let transitions = logs
        .entries()
        .into_iter()
        .filter(|e| e.field("op") == Some("auth_state") && e.field("from").is_some())
        .count();
    assert_eq!(transitions, 0, "{}", logs.text());
}
