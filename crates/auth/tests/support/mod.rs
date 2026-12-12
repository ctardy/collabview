//! Outils communs des tests de collabview-auth : faux OAuth, faux coffre,
//! horloge simulée, « navigateur » de test.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use collabview_auth::{AuthService, AuthSettings, OAuthEndpoints, ScopeChoice};
use collabview_core::SecretString;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::oauth::{FAKE_CLIENT_ID, FAKE_CLIENT_SECRET, FakeOAuth};
use collabview_testkit::vault::FakeVault;

/// Environnement d'un test : faux OAuth, faux coffre, horloge simulée.
pub struct Env {
    pub oauth: FakeOAuth,
    pub vault: Arc<FakeVault>,
    pub clock: SimClock,
    pub settings: AuthSettings,
}

impl Env {
    pub async fn new() -> Self {
        Self::with_vault(FakeVault::default()).await
    }

    pub async fn with_vault(vault: FakeVault) -> Self {
        let oauth = FakeOAuth::start().await;
        let endpoints = OAuthEndpoints::loopback(&oauth.base_url()).unwrap();
        let mut settings = AuthSettings::new(endpoints, FAKE_CLIENT_ID, ScopeChoice::Full);
        settings.http_timeout = Duration::from_secs(5);
        Self {
            oauth,
            vault: Arc::new(vault),
            clock: SimClock::new(test_epoch()),
            settings,
        }
    }

    /// Service démarré, secret client enregistré dans le faux coffre.
    pub async fn service(&self) -> Arc<AuthService> {
        let svc = self.bare_service().await;
        svc.save_client_secret(SecretString::new(FAKE_CLIENT_SECRET.to_owned()))
            .await
            .unwrap();
        svc
    }

    /// Service démarré sans rien écrire dans le coffre.
    pub async fn bare_service(&self) -> Arc<AuthService> {
        AuthService::start(
            self.settings.clone(),
            self.vault.clone(),
            Arc::new(self.clock.clone()),
        )
        .await
        .unwrap()
    }

    /// Connexion complète par le navigateur de test.
    pub async fn login(&self, svc: &Arc<AuthService>) -> collabview_auth::LoginOutcome {
        let pending = svc.begin_login().await.unwrap();
        let (status, _) = browse(pending.authorization_url()).await.unwrap();
        assert_eq!(status, 200);
        pending.finish().await.unwrap()
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

/// Fait ce que fait le navigateur : ouvre l'URL d'autorisation ; si elle
/// redirige (302), suit la redirection vers l'écoute de bouclage. Rend le
/// statut et le corps de la dernière réponse.
pub async fn browse(auth_url: &str) -> reqwest::Result<(u16, String)> {
    let client = http();
    let first = client.get(auth_url).send().await?;
    if first.status().as_u16() != 302 {
        let status = first.status().as_u16();
        return Ok((status, first.text().await?));
    }
    let location = first
        .headers()
        .get(reqwest::header::LOCATION)
        .expect("Location")
        .to_str()
        .unwrap()
        .to_owned();
    get(&location).await
}

/// URL de redirection que Google enverrait au navigateur, sans la suivre.
pub async fn redirect_location(auth_url: &str) -> String {
    let resp = http().get(auth_url).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 302);
    resp.headers()
        .get(reqwest::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// Requête GET simple.
pub async fn get(url: &str) -> reqwest::Result<(u16, String)> {
    let resp = http().get(url).send().await?;
    let status = resp.status().as_u16();
    Ok((status, resp.text().await?))
}

/// Remplace la valeur d'un paramètre de requête.
pub fn with_param(url: &str, name: &str, value: &str) -> String {
    let mut u = reqwest::Url::parse(url).unwrap();
    let pairs: Vec<(String, String)> = u
        .query_pairs()
        .map(|(k, v)| {
            if k == name {
                (k.into_owned(), value.to_owned())
            } else {
                (k.into_owned(), v.into_owned())
            }
        })
        .collect();
    u.query_pairs_mut().clear().extend_pairs(pairs);
    u.to_string()
}

/// Valeur d'un paramètre de requête.
pub fn param(url: &str, name: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

/// Le port local refuse-t-il les connexions ?
pub async fn port_closed(port: u16) -> bool {
    // Fermeture de l'écoute : laisser la tâche d'acceptation s'arrêter.
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}
