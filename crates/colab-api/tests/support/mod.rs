//! Outils communs des tests de contrat du client contre le faux Colab.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use collabview_colab::{ClientConfig, ColabClient, ColabEndpoint, HttpFactory, JupyterClient};
use collabview_core::colab::{ConnectionInfo, RemoteRuntime};
use collabview_core::{RuntimeId, RuntimeName};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, FakeColab, test_epoch};
use collabview_testkit::tokens::FakeTokens;

/// Réglages réduits : attentes de relance en millisecondes, débit non
/// limitant, pause `:wait` minimale (ENF-TST-003 : pas d'attente réelle longue).
pub fn fast_config() -> ClientConfig {
    let mut c = ClientConfig::default();
    c.retry.base = Duration::from_millis(1);
    c.retry.cap = Duration::from_millis(20);
    c.limits.per_minute = 1_000_000;
    c.wait_poll_interval = Duration::from_millis(1);
    c
}

pub struct Env {
    pub fake: FakeColab,
    /// Horloge du faux Colab (arrêtée : expirations déterministes).
    pub clock: SimClock,
    /// Horloge injectée dans le client (échéances, ENF-COL-004).
    pub client_clock: SimClock,
    pub tokens: Arc<FakeTokens>,
    pub http: HttpFactory,
    pub client: ColabClient,
    pub config: ClientConfig,
}

pub async fn env_with(config: ClientConfig, tokens: FakeTokens) -> Env {
    env_with_clock(config, tokens, SimClock::following_real_time(test_epoch())).await
}

/// Comme [`env_with`], avec l'horloge `client_clock` injectée dans le client.
pub async fn env_with_clock(
    config: ClientConfig,
    tokens: FakeTokens,
    client_clock: SimClock,
) -> Env {
    let clock = SimClock::new(test_epoch());
    let fake = FakeColab::start(clock.clone()).await;
    let tokens = Arc::new(tokens);
    let http = HttpFactory::new(&config.timeouts).unwrap();
    let endpoint = ColabEndpoint::loopback(&fake.base_url()).unwrap();
    let client = ColabClient::new(
        &http,
        endpoint,
        tokens.clone(),
        Arc::new(client_clock.clone()),
        config,
    )
    .unwrap();
    Env {
        fake,
        clock,
        client_clock,
        tokens,
        http,
        client,
        config,
    }
}

pub async fn env() -> Env {
    env_with(fast_config(), FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await
}

pub fn name(id: &str) -> RuntimeName {
    RuntimeName::from_id(RuntimeId::parse(id).unwrap())
}

impl Env {
    /// Runtime existant sur le faux Colab et client Jupyter connecté.
    pub async fn runtime(&self, id: &str) -> (RemoteRuntime, JupyterClient) {
        use collabview_core::ports::ColabControl;
        self.fake.add_runtime(id);
        let rt = self.client.get_runtime(&name(id)).await.unwrap();
        let j = JupyterClient::new(&self.http, &rt.connection, self.config).unwrap();
        (rt, j)
    }

    pub fn jupyter(&self, conn: &ConnectionInfo) -> JupyterClient {
        JupyterClient::new(&self.http, conn, self.config).unwrap()
    }
}
