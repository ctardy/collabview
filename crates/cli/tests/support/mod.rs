//! Session complète contre les doublures (faux OAuth, faux coffre, faux
//! Colab) : connexion faite, client Colab branché sur `AuthService`.
//!
//! Le faux Colab et le client Colab partagent la même horloge simulée
//! ([`Session::clock`]) : l'écart mesuré sur l'en-tête `Date` et les
//! échéances des jetons courts ne dépendent pas de l'heure réelle
//! (ENF-TST-003). `AuthService` garde l'horloge système : le faux OAuth ne
//! rend que des durées relatives (`expires_in`), sans date absolue.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : API bloquantes des doublures de test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::sync::Arc;
use std::time::Duration;

use collabview_auth::{AuthService, AuthSettings, OAuthEndpoints, ScopeChoice};
use collabview_colab::{ClientConfig, ColabClient, ColabEndpoint, HttpFactory};
use collabview_core::SecretString;
use collabview_engine::clock::SystemClock;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{FakeColab, test_epoch};
use collabview_testkit::oauth::{FAKE_CLIENT_ID, FAKE_CLIENT_SECRET, FakeOAuth};
use collabview_testkit::vault::FakeVault;

fn fast_colab_config() -> ClientConfig {
    let mut c = ClientConfig::default();
    c.retry.base = Duration::from_millis(1);
    c.retry.cap = Duration::from_millis(20);
    c.limits.per_minute = 1_000_000;
    c
}

async fn browse(auth_url: &str) {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let first = http.get(auth_url).send().await.unwrap();
    let location = first.headers()[reqwest::header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let second = http.get(location).send().await.unwrap();
    assert_eq!(second.status().as_u16(), 200);
}

pub struct Session {
    pub oauth: FakeOAuth,
    pub colab: FakeColab,
    pub vault: Arc<FakeVault>,
    pub svc: Arc<AuthService>,
    pub client: ColabClient,
    /// Horloge simulée du faux Colab et du client Colab, à injecter dans
    /// tout composant qui compare l'heure aux dates du faux Colab.
    pub clock: SimClock,
}

pub async fn session() -> Session {
    let oauth = FakeOAuth::start().await;
    let clock = SimClock::new(test_epoch());
    let colab = FakeColab::start(clock.clone()).await;
    let vault = Arc::new(FakeVault::default());
    let settings = AuthSettings::new(
        OAuthEndpoints::loopback(&oauth.base_url()).unwrap(),
        FAKE_CLIENT_ID,
        ScopeChoice::Full,
    );
    let svc = AuthService::start(settings, vault.clone(), Arc::new(SystemClock::new()))
        .await
        .unwrap();
    svc.save_client_secret(SecretString::new(FAKE_CLIENT_SECRET.to_owned()))
        .await
        .unwrap();
    let pending = svc.begin_login().await.unwrap();
    browse(pending.authorization_url()).await;
    pending.finish().await.unwrap();
    let config = fast_colab_config();
    let client = ColabClient::new(
        &HttpFactory::new(&config.timeouts).unwrap(),
        ColabEndpoint::loopback(&colab.base_url()).unwrap(),
        svc.clone(),
        Arc::new(clock.clone()),
        config,
    )
    .unwrap();
    Session {
        oauth,
        colab,
        vault,
        svc,
        client,
        clock,
    }
}
