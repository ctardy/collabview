//! Jalon 5, lot A : transferts et noyau par le `RuntimeSupervisor` de
//! `collabview-engine`, avec les adaptateurs réels contre le faux Colab :
//! rafraîchissement et rejeu sur 404 à corps vide (EXF-COL-006) appliqués
//! à l'envoi (EXF-COL-014), au téléchargement (EXF-COL-011) et à la
//! poignée de main de la WebSocket (décisions D1 et D4 du 2026-12-12).

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-PRIV-004 : ces tests éprouvent l'envoi du superviseur lui-même
// (`RuntimeSupervisor::upload`), sans permis : hors du code livré.
#![allow(clippy::disallowed_methods)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use collabview_colab::{
    ClientConfig, ColabClient, ColabEndpoint, HttpFactory, JupyterSessionFactory,
};
use collabview_core::gateway::{
    BytesSource, ControlSnippet, DownloadSink, GatewayError, RemotePath, UploadSource,
};
use collabview_core::ports::{ColabControl, TokenProvider};
use collabview_engine::runtime::{RuntimeAccessError, RuntimeSupervisor};
use collabview_testkit::clock::SimClock;
use collabview_testkit::exec::{ExecHandler, ExecOutcome, ExecRequest, RuntimeFiles};
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, FakeColab, Fault, Route, test_epoch};
use collabview_testkit::tokens::FakeTokens;

const MIB: usize = 1024 * 1024;
const EXEC_TIMEOUT: Duration = Duration::from_secs(10);

struct Env {
    clock: SimClock,
    fake: FakeColab,
    client: Arc<ColabClient>,
    factory: Arc<JupyterSessionFactory>,
}

fn config() -> ClientConfig {
    let mut c = ClientConfig::default();
    c.retry.base = Duration::from_millis(1);
    c.retry.cap = Duration::from_millis(5);
    c.limits.per_minute = 1_000_000;
    c
}

async fn env() -> Env {
    let clock = SimClock::new(test_epoch());
    let fake = FakeColab::start(clock.clone()).await;
    fake.add_runtime("rt1");
    fake.set_exec_handler(Arc::new(Echo));
    let http = HttpFactory::new(&config().timeouts).unwrap();
    let tokens: Arc<dyn TokenProvider> = Arc::new(FakeTokens::constant(DEFAULT_ACCESS_TOKEN));
    let client = ColabClient::new(
        &http,
        ColabEndpoint::loopback(&fake.base_url()).unwrap(),
        tokens,
        Arc::new(clock.clone()),
        config(),
    )
    .unwrap();
    Env {
        clock,
        fake,
        client: Arc::new(client),
        factory: Arc::new(JupyterSessionFactory::new(&http, config())),
    }
}

async fn supervisor(e: &Env) -> RuntimeSupervisor {
    let remote = e.client.list_runtimes().await.unwrap().remove(0);
    RuntimeSupervisor::new(
        remote,
        e.client.clone(),
        e.factory.clone(),
        Arc::new(e.clock.clone()),
        e.client.clock_skew_cell(),
    )
}

fn count(e: &Env, r: Route) -> usize {
    e.fake.requests_for(r).len()
}

fn p(s: &str) -> RemotePath {
    RemotePath(s.to_owned())
}

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect()
}

/// Gestionnaire d'exécution du faux runtime : renvoie le code reçu.
struct Echo;

impl ExecHandler for Echo {
    fn execute(&self, req: &ExecRequest<'_>, _files: &mut dyn RuntimeFiles) -> ExecOutcome {
        ExecOutcome::Replied {
            output: req.code.to_owned(),
        }
    }
}

fn snippet() -> ControlSnippet {
    ControlSnippet("print(1)".to_owned())
}

struct VecSink(Vec<u8>);

#[async_trait::async_trait]
impl DownloadSink for VecSink {
    async fn write(&mut self, data: &[u8]) -> Result<(), GatewayError> {
        self.0.extend_from_slice(data);
        Ok(())
    }
}

/// D1 (2026-12-12) : poignée de main de la WebSocket refusée par un 404 à
/// corps vide → jeton court rafraîchi, un seul rejeu ; le 404 à corps vide
/// revient avec le jeton neuf → `KernelNotFound` (et non
/// `Unreachable{404}`), sans aucun `execute_request`.
#[tokio::test]
async fn exf_col_007_handshake_empty_404_twice_is_kernel_not_found() {
    let e = env().await;
    let sup = supervisor(&e).await;
    let kernel = sup.create_kernel().await.unwrap();
    e.fake
        .inject(Route::KernelChannels, Fault::ProxyNotFound, 2);
    let err = sup
        .exec_control(&kernel, &snippet(), EXEC_TIMEOUT)
        .await
        .unwrap_err();
    assert_eq!(
        err,
        RuntimeAccessError::Gateway(GatewayError::KernelNotFound)
    );
    assert_eq!(count(&e, Route::GetRuntime), 1, "un rafraîchissement");
    assert_eq!(count(&e, Route::KernelChannels), 2, "un seul rejeu");
    assert!(e.fake.execute_requests().is_empty());
}

/// D1 : les autres opérations gardent la règle d'EXF-COL-006 (second 404
/// à corps vide → `Unreachable{404}`) : la conversion ne vaut que pour la
/// poignée de main.
#[tokio::test]
async fn exf_col_006_second_empty_404_on_create_kernel_stays_unreachable() {
    let e = env().await;
    let sup = supervisor(&e).await;
    e.fake.inject(Route::KernelsCreate, Fault::ProxyNotFound, 2);
    assert_eq!(
        sup.create_kernel().await.unwrap_err(),
        RuntimeAccessError::Gateway(GatewayError::Unreachable {
            http_status: Some(404)
        })
    );
    assert_eq!(count(&e, Route::KernelsCreate), 2);
}

/// D1 : un seul 404 à corps vide (jeton court expiré) → rafraîchi, rejoué,
/// réponse obtenue ; un seul `execute_request`.
#[tokio::test]
async fn exf_col_007_handshake_empty_404_once_is_refreshed_and_replayed() {
    let e = env().await;
    let sup = supervisor(&e).await;
    let kernel = sup.create_kernel().await.unwrap();
    e.fake.expire_proxy_tokens("rt1");
    let reply = sup
        .exec_control(&kernel, &snippet(), EXEC_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(reply.output, "print(1)");
    assert_eq!(count(&e, Route::GetRuntime), 1);
    assert_eq!(count(&e, Route::KernelChannels), 2);
    assert_eq!(e.fake.execute_requests().len(), 1);
}

/// D4 (2026-12-12) : `KernelNotFound` (404 HTML, noyau inconnu) n'est
/// jamais relancé sur le même noyau, ni par la passerelle ni par le
/// superviseur (aucun rafraîchissement) ; la reprise passe par
/// `create_kernel`.
#[tokio::test]
async fn exf_col_007_kernel_not_found_is_never_retried_on_the_same_kernel() {
    let e = env().await;
    let sup = supervisor(&e).await;
    let kernel = sup.create_kernel().await.unwrap();
    e.fake.remove_kernel("rt1", &kernel.0);
    let err = sup
        .exec_control(&kernel, &snippet(), EXEC_TIMEOUT)
        .await
        .unwrap_err();
    assert_eq!(
        err,
        RuntimeAccessError::Gateway(GatewayError::KernelNotFound)
    );
    assert_eq!(count(&e, Route::KernelChannels), 1);
    assert_eq!(count(&e, Route::GetRuntime), 0);
    let fresh = sup.create_kernel().await.unwrap();
    sup.exec_control(&fresh, &snippet(), EXEC_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(e.fake.execute_requests().len(), 1);
}

/// EXF-COL-014 et EXF-COL-006 : 404 à corps vide au morceau 2 → jeton
/// rafraîchi, envoi recommencé au morceau 1 avec une source **neuve**
/// (jamais le morceau 2 seul) ; contenu final exact.
#[tokio::test]
async fn exf_col_014_upload_replay_after_refresh_restarts_at_chunk_1() {
    let e = env().await;
    let sup = supervisor(&e).await;
    let content = data(20 * MIB);
    e.fake
        .inject_after(Route::ContentsPut, 1, Fault::ProxyNotFound, 1);
    let made = AtomicUsize::new(0);
    let src = || -> Result<Box<dyn UploadSource>, GatewayError> {
        made.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(BytesSource::new(content.clone())))
    };
    sup.upload(&p("content/u.bin"), src, Arc::new(|_| {}))
        .await
        .unwrap();
    assert_eq!(made.load(Ordering::SeqCst), 2, "une source neuve au rejeu");
    let chunks: Vec<i64> = e
        .fake
        .requests_for(Route::ContentsPut)
        .iter()
        .map(|r| r.json().unwrap()["chunk"].as_i64().unwrap())
        .collect();
    assert_eq!(chunks, vec![1, 2, 1, 2, -1]);
    assert_eq!(
        e.fake.runtime_file("rt1", "content/u.bin").unwrap(),
        content
    );
    assert_eq!(count(&e, Route::GetRuntime), 1);
}

/// EXF-COL-011 et EXF-COL-006 : 404 à corps vide au téléchargement →
/// rafraîchi, un seul rejeu ; aucun octet remis deux fois.
#[tokio::test]
async fn partial_col_011_download_replay_after_refresh_writes_each_byte_once() {
    let e = env().await;
    let sup = supervisor(&e).await;
    e.fake
        .put_runtime_file("rt1", "content/out/d.bin", b"0123456789");
    e.fake.inject(Route::FilesGet, Fault::ProxyNotFound, 1);
    let mut sink = VecSink(Vec::new());
    let n = sup
        .download_range(&p("content/out/d.bin"), 2, 8, &mut sink)
        .await
        .unwrap();
    assert_eq!(n, 8);
    assert_eq!(sink.0, b"23456789");
    assert_eq!(count(&e, Route::FilesGet), 2);
    assert_eq!(count(&e, Route::GetRuntime), 1);
}

/// EXF-COL-011 et EXF-COL-006 : coupure au milieu du corps (4 octets déjà
/// remis), puis 404 à corps vide à la reprise de la passerelle (jeton
/// court expiré entre-temps) → le superviseur rafraîchit et reprend **au
/// premier octet non remis**, jamais au début de la plage : aucun octet
/// remis deux fois.
#[tokio::test]
async fn partial_col_011_replay_after_partial_download_resumes_at_first_missing_byte() {
    let e = env().await;
    let sup = supervisor(&e).await;
    let content = data(3 * MIB);
    e.fake
        .put_runtime_file("rt1", "content/out/d.bin", &content);
    // Assez d'octets avant la coupure pour qu'hyper les vide sur le fil.
    e.fake
        .inject(Route::FilesGet, Fault::TruncatedBody { keep: MIB + 5 }, 1);
    e.fake.inject(Route::FilesGet, Fault::ProxyNotFound, 1);
    let mut sink = VecSink(Vec::new());
    let n = sup
        .download_range(&p("content/out/d.bin"), 0, 3 * MIB as u64, &mut sink)
        .await
        .unwrap();
    assert!(
        sink.0 == content,
        "aucun octet doublé ni perdu ({} octets)",
        sink.0.len()
    );
    assert_eq!(n, 3 * MIB as u64);
    let ranges: Vec<String> = e
        .fake
        .requests_for(Route::FilesGet)
        .iter()
        .map(|r| r.header("range").unwrap().to_owned())
        .collect();
    let rest = format!("bytes={}-{}", MIB + 5, 3 * MIB - 1);
    assert_eq!(
        ranges,
        vec![format!("bytes=0-{}", 3 * MIB - 1), rest.clone(), rest]
    );
    assert_eq!(count(&e, Route::GetRuntime), 1);
}

/// `make_dir` et `delete` passent par le superviseur (rejeu compris).
#[tokio::test]
async fn milestone_5_a_supervisor_make_dir_and_delete() {
    let e = env().await;
    let sup = supervisor(&e).await;
    e.fake.expire_proxy_tokens("rt1");
    sup.make_dir(&p("content/collabview")).await.unwrap();
    e.fake
        .put_runtime_file("rt1", "content/collabview/x.txt", b"x");
    sup.delete(&p("content/collabview/x.txt")).await.unwrap();
    assert!(
        e.fake
            .runtime_file("rt1", "content/collabview/x.txt")
            .is_none()
    );
    assert_eq!(count(&e, Route::GetRuntime), 1);
}
