//! Connexion : écoute de bouclage et flux complet (EXF-AUTH-002 à 004,
//! 006, 007, 014 ; ENF-AUTH-002 ; ENF-SEC-003 ; ENF-RES-008).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use collabview_auth::{
    CLIENT_SECRET_KEY, LoginError, LoginWarning, REFRESH_TOKEN_KEY, SCOPE_COLAB,
};
use collabview_core::auth::{AuthError, AuthState, VaultError, VaultUnavailableCause};
use collabview_core::ports::TokenProvider;
use collabview_testkit::logs::LogCapture;
use collabview_testkit::oauth::{ACCESS_TOKEN_LIFETIME_S, AuthorizeMode, OAuthCall, RevokeFault};
use collabview_testkit::vault::{FakeVault, VaultMode};
use support::{Env, browse, get, param, port_closed, redirect_location, with_param};

#[tokio::test]
async fn exf_auth_002_wrong_state_is_refused_listener_stays_open_and_replay_is_refused() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let port = pending.port();
    let good = redirect_location(pending.authorization_url()).await;
    let forged = with_param(&good, "state", "etat-falsifie");
    let (status, _) = get(&forged).await.unwrap();
    assert_eq!(status, 400, "state faux : refus");
    // L'écoute est toujours ouverte pour le bon state.
    let (status, body) = get(&good).await.unwrap();
    assert_eq!(status, 200, "{body}");
    pending.finish().await.unwrap();
    // Rejeu du bon state : refusé (écoute fermée).
    assert!(get(&good).await.is_err(), "rejeu accepté");
    assert!(port_closed(port).await);
    assert_eq!(svc.state(), AuthState::Connected);
}

#[tokio::test]
async fn exf_auth_003_listener_is_loopback_ephemeral_and_closed_after_success() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let port = pending.port();
    assert_ne!(port, 0);
    assert!(pending.redirect_uri().starts_with("http://127.0.0.1:"));
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
    );
    let (status, _) = browse(pending.authorization_url()).await.unwrap();
    assert_eq!(status, 200);
    pending.finish().await.unwrap();
    assert!(
        port_closed(port).await,
        "écoute encore ouverte après succès"
    );
}

#[tokio::test]
async fn exf_auth_003_login_times_out_after_5_minutes_of_simulated_time() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let port = pending.port();
    let finish = tokio::spawn(pending.finish());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!finish.is_finished(), "fin prématurée");
    env.clock.advance(Duration::from_secs(299));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!finish.is_finished(), "fin avant 5 min");
    env.clock.advance(Duration::from_secs(2));
    let err = tokio::time::timeout(Duration::from_secs(5), finish)
        .await
        .expect("le délai de 5 min n'a pas été appliqué")
        .unwrap()
        .unwrap_err();
    assert_eq!(err, LoginError::Timeout);
    assert_eq!(err.code(), "LOGIN_TIMEOUT");
    assert_eq!(svc.state(), AuthState::Disconnected);
    assert!(port_closed(port).await);
}

#[tokio::test]
async fn exf_auth_003_enf_sec_003_cancel_closes_the_listener() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let port = pending.port();
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
    );
    drop(pending);
    assert!(
        port_closed(port).await,
        "écoute encore ouverte après annulation"
    );
    assert_eq!(svc.state(), AuthState::Disconnected);
}

#[tokio::test]
async fn exf_auth_004_only_get_callback_is_answered_with_a_static_page() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let base = format!("http://127.0.0.1:{}", pending.port());
    let good = redirect_location(pending.authorization_url()).await;
    let query = good.split_once('?').unwrap().1.to_owned();
    let client = reqwest::Client::new();
    for (method, path) in [
        (reqwest::Method::GET, "/"),
        (reqwest::Method::GET, "/favicon.ico"),
        (reqwest::Method::GET, "/callback/x"),
        (reqwest::Method::POST, "/callback"),
        (reqwest::Method::PUT, "/callback"),
        (reqwest::Method::DELETE, "/callback"),
    ] {
        let resp = client
            .request(method.clone(), format!("{base}{path}?{query}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 404, "{method} {path}");
    }
    // Aucun effet : le bon callback est toujours accepté.
    let resp = client.get(&good).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let ct = resp.headers()[reqwest::header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(ct.starts_with("text/html"), "{ct}");
    let body = resp.text().await.unwrap().to_ascii_lowercase();
    for forbidden in [
        "<script", "src=", "href=", "http://", "https://", "@import", "url(",
    ] {
        assert!(!body.contains(forbidden), "page non statique : {forbidden}");
    }
    pending.finish().await.unwrap();
}

#[tokio::test]
async fn exf_auth_006_pasted_full_url_connects_without_warning() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let port = pending.port();
    let url = redirect_location(pending.authorization_url()).await;
    pending
        .paste_handle()
        .submit(format!("  {url}\n"))
        .await
        .unwrap();
    let outcome = pending.finish().await.unwrap();
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    assert_eq!(svc.state(), AuthState::Connected);
    assert!(port_closed(port).await);
}

#[tokio::test]
async fn exf_auth_006_pasted_url_with_wrong_state_is_refused() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let url = redirect_location(pending.authorization_url()).await;
    let forged = with_param(&url, "state", "etat-falsifie");
    pending.paste_handle().submit(forged).await.unwrap();
    let err = pending.finish().await.unwrap_err();
    assert_eq!(err, LoginError::StateMismatch);
    assert_eq!(err.code(), "STATE_MISMATCH");
    assert!(env.vault.value(REFRESH_TOKEN_KEY).is_none());
    assert!(
        env.oauth.token_requests().is_empty(),
        "code échangé malgré le refus"
    );
}

#[tokio::test]
async fn exf_auth_006_pasted_code_alone_connects_with_visible_warning() {
    let env = Env::new().await;
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let url = redirect_location(pending.authorization_url()).await;
    let code = param(&url, "code").unwrap();
    pending.paste_handle().submit(code).await.unwrap();
    let outcome = pending.finish().await.unwrap();
    assert_eq!(outcome.warnings, vec![LoginWarning::StateNotVerified]);
    assert_eq!(outcome.warnings[0].code(), "STATE_NOT_VERIFIED");
    assert_eq!(svc.state(), AuthState::Connected);
}

#[tokio::test]
async fn exf_auth_007_missing_colab_scope_fails_and_obtained_token_is_revoked() {
    let env = Env::new().await;
    env.oauth.set_granted_scope(Some("openid email"));
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    browse(pending.authorization_url()).await.unwrap();
    let err = pending.finish().await.unwrap_err();
    assert_eq!(err.code(), "SCOPE_DENIED");
    assert!(err.to_string().contains(SCOPE_COLAB), "{err}");
    assert_eq!(env.oauth.revoke_calls(), 1, "révocation attendue");
    assert_eq!(env.oauth.revoked().len(), 1);
    assert!(env.oauth.live_refresh_tokens().is_empty());
    assert!(env.vault.value(REFRESH_TOKEN_KEY).is_none());
    assert_eq!(svc.state(), AuthState::Disconnected);
}

/// Appels reçus par le faux OAuth depuis l'indice `from`.
fn calls_since(env: &Env, from: usize) -> Vec<OAuthCall> {
    env.oauth.calls()[from..].to_vec()
}

/// Ordre attendu d'une reconnexion : révocation de l'ancien jeton, puis
/// autorisation, puis échange du code (EXF-AUTH-014).
fn relogin_calls() -> Vec<OAuthCall> {
    vec![
        OAuthCall::Revoke,
        OAuthCall::Authorize,
        OAuthCall::Token("authorization_code".to_owned()),
    ]
}

#[tokio::test]
async fn exf_auth_014_second_login_replaces_entry_and_revokes_the_previous_token() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let first = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    env.login(&svc).await;
    let second = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    assert_ne!(first, second);
    assert_eq!(env.oauth.revoked(), vec![first]);
    assert_eq!(env.oauth.live_refresh_tokens(), vec![second]);
    assert_eq!(
        env.vault.keys(),
        vec![CLIENT_SECRET_KEY.to_owned(), REFRESH_TOKEN_KEY.to_owned()]
    );
}

/// Constaté le 2026-12-11 (CONNAISSANCES) : chez Google, révoquer un jeton
/// révoque toute l'autorisation, y compris les jetons émis après lui. Une
/// reconnexion révoque donc l'ancien jeton **avant** d'autoriser, et le
/// nouveau jeton reste valide.
#[tokio::test]
async fn exf_auth_014_relogin_revokes_previous_before_authorizing_and_new_token_stays_valid() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let first = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    let before = env.oauth.calls().len();
    let outcome = env.login(&svc).await;
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    assert_eq!(calls_since(&env, before), relogin_calls());
    assert_eq!(env.oauth.revoked(), vec![first]);
    assert_eq!(svc.state(), AuthState::Connected);
    // Jeton d'accès de l'échange périmé : le jeton de rafraîchissement du
    // coffre doit encore être accepté par Google.
    env.clock
        .advance(Duration::from_secs(ACCESS_TOKEN_LIFETIME_S));
    svc.access_token().await.unwrap();
    assert_eq!(env.oauth.refresh_calls(), 1);
    assert_eq!(svc.state(), AuthState::Connected);
}

/// Révocation préalable en échec (réseau) : avertissement `REVOKE_FAILED`,
/// la connexion continue, et rien n'est révoqué après coup.
#[tokio::test]
async fn exf_auth_014_relogin_with_failed_prior_revocation_warns_and_never_revokes_afterwards() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let before = env.oauth.calls().len();
    env.oauth.fail_revoke(RevokeFault::CloseConnection, 1);
    let outcome = env.login(&svc).await;
    assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
    assert_eq!(outcome.warnings[0].code(), "REVOKE_FAILED");
    assert_eq!(calls_since(&env, before), relogin_calls());
    assert!(env.oauth.revoked().is_empty());
    env.clock
        .advance(Duration::from_secs(ACCESS_TOKEN_LIFETIME_S));
    svc.access_token().await.unwrap();
    assert_eq!(svc.state(), AuthState::Connected);
}

/// Reconnexion annulée après la révocation préalable : l'ancien jeton est
/// révoqué et retiré du coffre, l'état devient `disconnected` (03 §3.1).
#[tokio::test]
async fn exf_auth_014_relogin_cancelled_after_prior_revocation_is_disconnected() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let first = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    let pending = svc.begin_login().await.unwrap();
    assert_eq!(env.oauth.revoked(), vec![first]);
    assert!(env.vault.value(REFRESH_TOKEN_KEY).is_none());
    assert_eq!(svc.state(), AuthState::Disconnected);
    drop(pending);
    assert_eq!(svc.state(), AuthState::Disconnected);
    assert_eq!(
        svc.access_token().await.unwrap_err(),
        AuthError::NotConnected
    );
}

/// Reconnexion dont le scope Colab est refusé : le nouveau jeton est
/// révoqué (EXF-AUTH-007) ; l'ancien l'était déjà, rien d'utile n'est
/// détruit et l'état est `disconnected`.
#[tokio::test]
async fn exf_auth_014_relogin_with_scope_denied_ends_disconnected() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    env.oauth.set_granted_scope(Some("openid email"));
    let pending = svc.begin_login().await.unwrap();
    browse(pending.authorization_url()).await.unwrap();
    assert_eq!(pending.finish().await.unwrap_err().code(), "SCOPE_DENIED");
    assert_eq!(env.oauth.revoked().len(), 2);
    assert!(env.oauth.live_refresh_tokens().is_empty());
    assert!(env.vault.value(REFRESH_TOKEN_KEY).is_none());
    assert_eq!(svc.state(), AuthState::Disconnected);
}

/// Port de la dernière écoute de bouclage ouverte (journal `login_listen`).
fn last_listen_port(capture: &LogCapture) -> u16 {
    capture
        .entries()
        .iter()
        .rev()
        .find(|e| e.field("op") == Some("login_listen"))
        .and_then(|e| e.field("port"))
        .expect("écoute ouverte et journalisée")
        .parse()
        .unwrap()
}

/// Révocation préalable faite, mais coffre impossible à vider : la
/// connexion échoue (`VAULT_LOCKED`), état `vault_unavailable`, écoute de
/// bouclage fermée (EXF-AUTH-003), aucun secret au journal.
#[tokio::test]
async fn exf_auth_014_relogin_with_vault_delete_failure_fails_and_closes_listener() {
    let (capture, _guard) = LogCapture::install();
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let before = env.oauth.calls().len();
    env.vault.fail_next_delete(VaultError::Locked);
    let err = svc.begin_login().await.unwrap_err();
    assert_eq!(err, LoginError::Vault(VaultError::Locked));
    assert_eq!(err.code(), "VAULT_LOCKED");
    assert_eq!(
        svc.state(),
        AuthState::VaultUnavailable(VaultUnavailableCause::Locked)
    );
    assert_eq!(calls_since(&env, before), vec![OAuthCall::Revoke]);
    assert!(
        port_closed(last_listen_port(&capture)).await,
        "écoute encore ouverte"
    );
    let all = capture.text();
    for secret in env.oauth.secrets_seen() {
        assert!(!all.contains(&secret), "secret journalisé : {secret}");
    }
}

/// Coffre absent au moment de la suppression : même chemin d'erreur,
/// écoute fermée.
#[tokio::test]
async fn exf_auth_003_014_listener_is_closed_when_prior_revocation_step_fails() {
    let (capture, _guard) = LogCapture::install();
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    env.vault.fail_next_delete(VaultError::Unavailable);
    assert_eq!(
        svc.begin_login().await.unwrap_err(),
        LoginError::Vault(VaultError::Unavailable)
    );
    assert!(
        port_closed(last_listen_port(&capture)).await,
        "écoute encore ouverte"
    );
}

/// Révocation préalable dont la réponse dépasse le délai HTTP (délai
/// court injecté) : `REVOKE_FAILED`, la connexion continue, aucune
/// révocation après coup, nouveau jeton valide.
#[tokio::test]
async fn exf_auth_014_relogin_with_prior_revocation_timeout_warns_and_continues() {
    let mut env = Env::new().await;
    env.settings.http_timeout = Duration::from_millis(200);
    let svc = env.service().await;
    env.login(&svc).await;
    let before = env.oauth.calls().len();
    env.oauth
        .fail_revoke(RevokeFault::SlowResponse(Duration::from_secs(2)), 1);
    let outcome = env.login(&svc).await;
    assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
    assert_eq!(outcome.warnings[0].code(), "REVOKE_FAILED");
    assert_eq!(calls_since(&env, before), relogin_calls());
    assert_eq!(env.oauth.revoke_calls(), 1);
    env.clock
        .advance(Duration::from_secs(ACCESS_TOKEN_LIFETIME_S));
    svc.access_token().await.unwrap();
    assert_eq!(svc.state(), AuthState::Connected);
}

/// Jeton déjà mort au coffre (révoqué ailleurs) : la révocation préalable
/// est refusée (avertissement), le coffre est vidé, état `disconnected`.
#[tokio::test]
async fn exf_auth_014_relogin_with_dead_token_in_vault_warns_and_clears_it() {
    let env = Env::new().await;
    let svc = env.service().await;
    env.login(&svc).await;
    let dead = env.vault.value(REFRESH_TOKEN_KEY).unwrap();
    env.oauth.invalidate_refresh_token(&dead);
    let pending = svc.begin_login().await.unwrap();
    assert!(env.vault.value(REFRESH_TOKEN_KEY).is_none());
    assert_eq!(svc.state(), AuthState::Disconnected);
    browse(pending.authorization_url()).await.unwrap();
    let outcome = pending.finish().await.unwrap();
    assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
    assert_eq!(outcome.warnings[0].code(), "REVOKE_FAILED");
    assert_eq!(svc.state(), AuthState::Connected);
}

#[tokio::test]
async fn login_refused_by_user_returns_login_denied() {
    let env = Env::new().await;
    env.oauth
        .set_authorize_mode(AuthorizeMode::RedirectError("access_denied".to_owned()));
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let (status, _) = browse(pending.authorization_url()).await.unwrap();
    assert_eq!(status, 200);
    let err = pending.finish().await.unwrap_err();
    assert_eq!(err, LoginError::Denied("access_denied".to_owned()));
    assert_eq!(err.code(), "LOGIN_DENIED");
    assert!(env.oauth.token_requests().is_empty());
}

#[tokio::test]
async fn login_of_a_non_test_user_gets_403_without_redirect_then_times_out() {
    let env = Env::new().await;
    env.oauth
        .set_authorize_mode(AuthorizeMode::DenyWithoutRedirect);
    let svc = env.service().await;
    let pending = svc.begin_login().await.unwrap();
    let (status, _) = browse(pending.authorization_url()).await.unwrap();
    assert_eq!(status, 403);
    let finish = tokio::spawn(pending.finish());
    // Laisser l'attente démarrer (origine du délai) avant d'avancer l'horloge.
    tokio::time::sleep(Duration::from_millis(100)).await;
    env.clock.advance(Duration::from_secs(301));
    let err = tokio::time::timeout(Duration::from_secs(5), finish)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err.code(), "LOGIN_TIMEOUT");
    // CONNAISSANCES : le message rappelle d'ajouter le compte comme testeur.
    assert!(err.to_string().contains("utilisateur test"), "{err}");
}

#[tokio::test]
async fn enf_auth_002_enf_res_008_absent_vault_means_vault_unavailable_and_no_login() {
    let env = Env::with_vault(FakeVault::new(VaultMode::Absent)).await;
    let svc = env.bare_service().await;
    assert_eq!(
        svc.state(),
        AuthState::VaultUnavailable(VaultUnavailableCause::Missing)
    );
    let err = svc.begin_login().await.unwrap_err();
    assert_eq!(err, LoginError::Vault(VaultError::Unavailable));
    assert_eq!(err.code(), "VAULT_UNAVAILABLE");
    assert!(env.oauth.authorize_requests().is_empty());
    assert!(env.oauth.token_requests().is_empty());
    // Aucun repli : le coffre redevenu disponible n'a rien reçu.
    env.vault.set_mode(VaultMode::Available);
    assert!(env.vault.keys().is_empty());
}

#[tokio::test]
async fn login_without_client_secret_is_not_configured() {
    let env = Env::new().await;
    let svc = env.bare_service().await;
    let err = svc.begin_login().await.unwrap_err();
    assert_eq!(err, LoginError::NotConfigured);
    assert_eq!(err.code(), "NOT_CONFIGURED");
}

#[tokio::test]
async fn empty_client_id_is_not_configured() {
    let mut env = Env::new().await;
    env.settings.client_id = String::new();
    let svc = env.bare_service().await;
    assert_eq!(svc.state(), AuthState::NotConfigured);
    assert_eq!(
        svc.begin_login().await.unwrap_err(),
        LoginError::NotConfigured
    );
}

/// Valeur `error` du callback hostile (longue, caractères de contrôle,
/// non ASCII) : tronquée à 64 caractères ASCII imprimables avant tout
/// affichage ou journal (défaut de revue, passe 2).
#[tokio::test]
async fn exf_auth_004_callback_error_value_is_sanitized_and_truncated() {
    let env = Env::new().await;
    let svc = env.service().await;
    let hostile = format!("access_denied\r\n\u{1b}[31mFAUX{}é", "x".repeat(500));
    env.oauth
        .set_authorize_mode(AuthorizeMode::RedirectError(hostile));
    let pending = svc.begin_login().await.unwrap();
    let (status, _) = browse(pending.authorization_url()).await.unwrap();
    assert_eq!(status, 200);
    let LoginError::Denied(shown) = pending.finish().await.unwrap_err() else {
        panic!("LOGIN_DENIED attendu");
    };
    assert!(shown.len() <= 64, "{} caractères", shown.len());
    assert!(
        shown.bytes().all(|b| (0x20..0x7f).contains(&b)),
        "{shown:?}"
    );
    assert!(shown.starts_with("access_denied"), "{shown:?}");
}

#[tokio::test]
async fn enf_priv_007_account_email_from_id_token_is_kept_in_memory_and_never_logged() {
    let (logs, _g) = LogCapture::install();
    let env = Env::new().await;
    let svc = env.service().await;
    assert_eq!(svc.account_email(), None);
    let pending = svc.begin_login().await.unwrap();
    let (status, _) = browse(pending.authorization_url()).await.unwrap();
    assert_eq!(status, 200);
    pending.finish().await.unwrap();
    assert_eq!(
        svc.account_email().as_deref(),
        Some(collabview_testkit::oauth::FAKE_ACCOUNT_EMAIL)
    );
    assert!(svc.login_at().is_some(), "heure de connexion absente");
    assert!(
        !logs
            .text()
            .contains(collabview_testkit::oauth::FAKE_ACCOUNT_EMAIL),
        "e-mail journalisé (ENF-PRIV-007)"
    );
    svc.logout().await.unwrap();
    assert_eq!(svc.account_email(), None, "e-mail gardé après déconnexion");
    assert_eq!(svc.login_at(), None);
}

/// Scopes accordés (champ `scopes` d'`AuthStatus`, 08 §4 ; décision du
/// 2026-12-11) : en mémoire seulement, comme l'e-mail ; inconnus après un
/// redémarrage (nouveau service) et effacés à la déconnexion.
#[tokio::test]
async fn granted_scopes_are_kept_in_memory_unknown_after_restart_and_cleared_at_logout() {
    let env = Env::new().await;
    let svc = env.service().await;
    assert_eq!(svc.granted_scopes(), None);
    env.login(&svc).await;
    let scopes = svc
        .granted_scopes()
        .expect("scopes connus après la connexion");
    assert!(
        scopes.iter().any(|s| s == collabview_auth::SCOPE_COLAB),
        "{scopes:?}"
    );
    // « Redémarrage » : nouveau service sur le même coffre, connecté mais
    // sans réponse du point de jeton à relire.
    let restarted = env.bare_service().await;
    assert_eq!(
        restarted.state(),
        collabview_core::auth::AuthState::Connected
    );
    assert_eq!(restarted.granted_scopes(), None);
    svc.logout().await.unwrap();
    assert_eq!(
        svc.granted_scopes(),
        None,
        "scopes gardés après déconnexion"
    );
}

/// Import du client par l'application (lot 2b-2a) : le secret précédent est
/// rendu par l'échange, puis remis tel quel si l'écriture de la
/// configuration échoue ; sans secret précédent, l'entrée est retirée.
#[tokio::test]
async fn client_secret_swap_returns_the_previous_secret_and_restore_puts_it_back() {
    let env = Env::new().await;
    let svc = env.service().await;
    let key = collabview_auth::CLIENT_SECRET_KEY;
    let previous = svc
        .swap_client_secret(collabview_core::SecretString::new(
            "GOCSPX-nouveau".to_owned(),
        ))
        .await
        .unwrap();
    assert_eq!(env.vault.value(key).as_deref(), Some("GOCSPX-nouveau"));
    svc.restore_client_secret(previous).await.unwrap();
    assert_eq!(
        env.vault.value(key).as_deref(),
        Some(collabview_testkit::oauth::FAKE_CLIENT_SECRET)
    );
    // Aucun secret avant : la restauration retire l'entrée.
    env.vault.remove(key);
    let previous = svc
        .swap_client_secret(collabview_core::SecretString::new(
            "GOCSPX-nouveau".to_owned(),
        ))
        .await
        .unwrap();
    assert!(previous.is_none());
    svc.restore_client_secret(previous).await.unwrap();
    assert_eq!(env.vault.value(key), None);
}
