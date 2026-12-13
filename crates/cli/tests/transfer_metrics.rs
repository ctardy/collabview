//! ENF-OBS-010, octets transférés (jalon 5, lot A) : seul test de ce
//! binaire. L'abonné de production est installé pour le fil du test
//! (`set_default`) ; un autre test du même binaire qui atteindrait les
//! mêmes points d'émission sans abonné en même temps pourrait figer leur
//! intérêt (`tracing`, cache des points d'appel), d'où un binaire dédié.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-PRIV-004 : le test mesure l'envoi du superviseur lui-même
// (`RuntimeSupervisor::upload`), sans permis : hors du code livré.
#![allow(clippy::disallowed_methods)]

use std::sync::Arc;
use std::time::Duration;

use collabview_colab::{
    ClientConfig, ColabClient, ColabEndpoint, HttpFactory, JupyterSessionFactory,
};
use collabview_core::gateway::{BytesSource, DownloadSink, GatewayError, RemotePath, UploadSource};
use collabview_core::ports::{ColabControl, TokenProvider};
use collabview_engine::runtime::RuntimeSupervisor;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, FakeColab, test_epoch};
use collabview_testkit::tokens::FakeTokens;

const MIB: usize = 1024 * 1024;

struct VecSink(Vec<u8>);

#[async_trait::async_trait]
impl DownloadSink for VecSink {
    async fn write(&mut self, data: &[u8]) -> Result<(), GatewayError> {
        self.0.extend_from_slice(data);
        Ok(())
    }
}

fn p(s: &str) -> RemotePath {
    RemotePath(s.to_owned())
}

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect()
}

async fn supervisor(clock: &SimClock, fake: &FakeColab) -> RuntimeSupervisor {
    let mut c = ClientConfig::default();
    c.retry.base = Duration::from_millis(1);
    c.retry.cap = Duration::from_millis(5);
    c.limits.per_minute = 1_000_000;
    let http = HttpFactory::new(&c.timeouts).unwrap();
    let tokens: Arc<dyn TokenProvider> = Arc::new(FakeTokens::constant(DEFAULT_ACCESS_TOKEN));
    let client = Arc::new(
        ColabClient::new(
            &http,
            ColabEndpoint::loopback(&fake.base_url()).unwrap(),
            tokens,
            Arc::new(clock.clone()),
            c,
        )
        .unwrap(),
    );
    let remote = client.list_runtimes().await.unwrap().remove(0);
    RuntimeSupervisor::new(
        remote,
        client.clone(),
        Arc::new(JupyterSessionFactory::new(&http, c)),
        Arc::new(clock.clone()),
        client.clock_skew_cell(),
    )
}

/// ENF-OBS-010, octets transférés (report du jalon 3) : envoi de 20 Mio
/// (3 morceaux) et téléchargement de 5 Mio par le superviseur et les
/// adaptateurs réels, sous l'abonné de production → `transferred_bytes`
/// vaut exactement les octets bruts par sens, aucun événement refusé.
/// Partiel : le scénario complet de l'application (toutes les métriques,
/// transferts compris) suppose le lanceur (lot B) ; les métriques du
/// jalon 3 sont prouvées par `enf_obs_010_…` de `pilot_app.rs`.
#[tokio::test]
async fn partial_obs_010_transferred_bytes_are_measured_by_direction() {
    let (subscriber, handle) = collabview_engine::telemetry::build_subscriber(
        std::io::sink,
        collabview_engine::config::LogLevel::Info,
        "0.1.0-test",
    );
    let _g = tracing::subscriber::set_default(subscriber);
    let clock = SimClock::new(test_epoch());
    let fake = FakeColab::start(clock.clone()).await;
    fake.add_runtime("rt1");
    let sup = supervisor(&clock, &fake).await;
    let content = data(20 * MIB);
    sup.upload(
        &p("content/m.bin"),
        || Ok(Box::new(BytesSource::new(content.clone())) as Box<dyn UploadSource>),
        Arc::new(|_| {}),
    )
    .await
    .unwrap();
    let mut sink = VecSink(Vec::new());
    sup.download_range(&p("content/m.bin"), 1024, (5 * MIB) as u64, &mut sink)
        .await
        .unwrap();
    assert_eq!(sink.0, content[1024..1024 + 5 * MIB]);
    let m = handle.metrics();
    assert_eq!(
        m.transferred_bytes.get("upload").copied(),
        Some((20 * MIB) as u64)
    );
    assert_eq!(
        m.transferred_bytes.get("download").copied(),
        Some((5 * MIB) as u64)
    );
    assert_eq!(m.rejected_events, 0);
}
