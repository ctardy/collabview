//! Transferts de fichiers du port `RuntimeSession` contre le faux runtime
//! (jalon 5, lot A, 04 §7) : envoi en flux par morceaux (EXF-COL-010,
//! EXF-COL-014), contre-pression et mémoire bornée (ENF-PERF-008, partie
//! fonctionnelle), progression (EXF-COL-013), téléchargement par plage en
//! flux avec reprise du reste après coupure (EXF-COL-011, partie passerelle).
//!
//! EXF-COL-011 : tests `partial_col_011_*`. Le fichier `.part`, le contrôle
//! du SHA-256 et le renommage final relèvent de la collecte des artefacts
//! (lot C, `engine/collect.rs`), qui prouvera le critère complet.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-PRIV-004 : ces tests éprouvent l'envoi de l'adaptateur lui-même
// (`RuntimeSession::upload`), sans permis : hors du code livré.
#![allow(clippy::disallowed_methods)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use collabview_core::gateway::{
    BytesSource, DownloadSink, GatewayError, RemotePath, TRANSFER_CHUNK_BYTES, TransferProgress,
    UploadSource,
};
use collabview_core::ports::RuntimeSession;
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, FakeColab, Fault, Route};
use collabview_testkit::logs::LogCapture;
use collabview_testkit::tokens::FakeTokens;
use support::{env, env_with, fast_config};

const MIB: usize = 1024 * 1024;

fn p(s: &str) -> RemotePath {
    RemotePath(s.to_owned())
}

/// Contenu déterministe, différent à chaque octet modulo 251.
fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect()
}

fn chunks_of(fake: &FakeColab) -> Vec<Option<i64>> {
    fake.requests_for(Route::ContentsPut)
        .iter()
        .map(|r| r.json().unwrap().get("chunk").and_then(|c| c.as_i64()))
        .collect()
}

fn decoded_len(fake: &FakeColab, i: usize) -> usize {
    let body = fake.requests_for(Route::ContentsPut)[i].json().unwrap();
    base64::engine::general_purpose::STANDARD
        .decode(body["content"].as_str().unwrap())
        .unwrap()
        .len()
}

type Events = Arc<Mutex<Vec<TransferProgress>>>;

fn progress() -> (Events, collabview_core::gateway::ProgressSink) {
    let events: Events = Arc::default();
    let sink = events.clone();
    (events, Arc::new(move |e| sink.lock().unwrap().push(e)))
}

/// EXF-COL-010 : fichier de 20 Mio → 3 requêtes, `chunk` = 1, 2, −1, de
/// 8, 8 et 4 Mio de données brutes (taille réelle d'un morceau, sans
/// réglage réduit) ; le fichier reconstitué est identique.
#[tokio::test]
async fn exf_col_010_twenty_mib_file_gives_chunks_1_2_minus_1() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0501").await;
    assert_eq!(e.config.upload_chunk as u64, TRANSFER_CHUNK_BYTES);
    let content = data(20 * MIB);
    let (events, sink) = progress();
    j.upload(
        &p("content/big.bin"),
        Box::new(BytesSource::new(content.clone())),
        sink,
    )
    .await
    .unwrap();
    assert_eq!(chunks_of(&e.fake), vec![Some(1), Some(2), Some(-1)]);
    assert_eq!(
        (0..3).map(|i| decoded_len(&e.fake, i)).collect::<Vec<_>>(),
        vec![8 * MIB, 8 * MIB, 4 * MIB]
    );
    assert_eq!(
        e.fake
            .runtime_file("cv-abcdefgh-0501", "content/big.bin")
            .unwrap(),
        content
    );
    let last = *events.lock().unwrap().last().unwrap();
    assert_eq!(last.transferred, (20 * MIB) as u64);
    assert_eq!(last.total, (20 * MIB) as u64);
    assert!(e.fake.take_violations().is_empty());
}

/// EXF-COL-010 : jusqu'à 8 Mio inclus, une seule requête sans `chunk`.
#[tokio::test]
async fn exf_col_010_eight_mib_file_is_one_request_without_chunk() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0502").await;
    let content = data(8 * MIB);
    j.upload(
        &p("content/eight.bin"),
        Box::new(BytesSource::new(content.clone())),
        Arc::new(|_| {}),
    )
    .await
    .unwrap();
    assert_eq!(chunks_of(&e.fake), vec![None]);
    assert_eq!(
        e.fake
            .runtime_file("cv-abcdefgh-0502", "content/eight.bin")
            .unwrap(),
        content
    );
}

/// Source qui annonce une taille fausse.
struct Lying {
    inner: BytesSource,
    announced: u64,
}

#[async_trait::async_trait]
impl UploadSource for Lying {
    fn size(&self) -> u64 {
        self.announced
    }
    async fn next_chunk(&mut self, max: u64) -> Result<Vec<u8>, GatewayError> {
        self.inner.next_chunk(max).await
    }
}

/// EXF-COL-010 : une source plus courte ou plus longue que sa taille
/// annoncée (fichier modifié pendant l'envoi) est refusée en
/// `LocalTransfer`, **sans** envoyer le dernier morceau (`chunk` −1) : le
/// fichier distant ne passe jamais pour complet.
#[tokio::test]
async fn exf_col_010_source_size_mismatch_never_sends_the_last_chunk() {
    let mut cfg = fast_config();
    cfg.upload_chunk = 4;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0503").await;
    let longer = Lying {
        inner: BytesSource::new(b"0123456789AB".to_vec()),
        announced: 10,
    };
    let err = j
        .upload(&p("content/l.bin"), Box::new(longer), Arc::new(|_| {}))
        .await
        .unwrap_err();
    assert!(matches!(err, GatewayError::LocalTransfer { .. }), "{err:?}");
    assert_eq!(chunks_of(&e.fake), vec![Some(1), Some(2)]);

    let shorter = Lying {
        inner: BytesSource::new(b"0123456".to_vec()),
        announced: 10,
    };
    let err = j
        .upload(&p("content/s.bin"), Box::new(shorter), Arc::new(|_| {}))
        .await
        .unwrap_err();
    assert!(matches!(err, GatewayError::LocalTransfer { .. }), "{err:?}");
    assert_eq!(
        chunks_of(&e.fake),
        vec![Some(1), Some(2), Some(1)],
        "le morceau incomplet n'est jamais envoyé"
    );
    assert_eq!(err.kind(), collabview_core::ErrorKind::UserAction);
}

/// EXF-COL-014 : coupure au morceau 2 → erreur visible (`WARN`), aucun
/// rejeu isolé ; le nouvel envoi complet repart du morceau 1, qui écrase
/// le fichier (constaté le 2026-12-11) : contenu final exact.
#[tokio::test]
async fn exf_col_014_cut_at_chunk_2_restarts_the_whole_upload() {
    let (logs, _g) = LogCapture::install();
    let mut cfg = fast_config();
    cfg.upload_chunk = 4;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0504").await;
    e.fake
        .inject_after(Route::ContentsPut, 1, Fault::CloseConnection, 1);
    let content = b"0123456789".to_vec();
    let err = j
        .upload(
            &p("content/c.bin"),
            Box::new(BytesSource::new(content.clone())),
            Arc::new(|_| {}),
        )
        .await
        .unwrap_err();
    assert_eq!(err, GatewayError::Unreachable { http_status: None });
    assert!(
        logs.entries()
            .iter()
            .any(|l| l.level == tracing::Level::WARN
                && l.message.contains("recommencer au morceau 1")
                && l.field("error_code") == Some("RUNTIME_UNREACHABLE")),
        "{}",
        logs.text()
    );
    j.upload(
        &p("content/c.bin"),
        Box::new(BytesSource::new(content.clone())),
        Arc::new(|_| {}),
    )
    .await
    .unwrap();
    assert_eq!(
        chunks_of(&e.fake),
        vec![Some(1), Some(2), Some(1), Some(2), Some(-1)]
    );
    assert_eq!(
        e.fake
            .runtime_file("cv-abcdefgh-0504", "content/c.bin")
            .unwrap(),
        content
    );
}

/// EXF-COL-014 : réponse perdue au morceau 2 (reçu et écrit) → aucun rejeu
/// isolé du morceau 2 ; le fichier distant reste tel quel (morceaux 1 et 2
/// une seule fois) jusqu'au nouvel envoi complet. Un fichier doublé serait
/// détecté par le lanceur (EXF-RUN-011, lot B).
#[tokio::test]
async fn exf_col_014_lost_response_at_chunk_2_is_never_replayed_alone() {
    let mut cfg = fast_config();
    cfg.upload_chunk = 4;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0505").await;
    e.fake
        .inject_after(Route::ContentsPut, 1, Fault::ResponseLost, 1);
    j.upload(
        &p("content/r.bin"),
        Box::new(BytesSource::new(b"0123456789".to_vec())),
        Arc::new(|_| {}),
    )
    .await
    .unwrap_err();
    assert_eq!(chunks_of(&e.fake), vec![Some(1), Some(2)]);
    assert_eq!(
        e.fake
            .runtime_file("cv-abcdefgh-0505", "content/r.bin")
            .unwrap(),
        b"01234567",
        "morceau 2 écrit une seule fois"
    );
}

/// Source qui note, à chaque lecture, le nombre de `PUT` déjà reçus par
/// le faux runtime.
struct Watching {
    inner: BytesSource,
    size: u64,
    fake_puts: Arc<dyn Fn() -> usize + Send + Sync>,
    seen: Arc<Mutex<Vec<usize>>>,
}

#[async_trait::async_trait]
impl UploadSource for Watching {
    fn size(&self) -> u64 {
        self.size
    }
    async fn next_chunk(&mut self, max: u64) -> Result<Vec<u8>, GatewayError> {
        self.seen.lock().unwrap().push((self.fake_puts)());
        self.inner.next_chunk(max).await
    }
}

/// ENF-PERF-008 (partie fonctionnelle) et EXF-COL-010 : contre-pression,
/// le morceau `k + 1` n'est lu qu'après la réponse au morceau `k` ; au
/// plus deux morceaux en mémoire (le morceau encodé en vol, le suivant
/// n'étant pas encore lu).
#[tokio::test]
async fn partial_perf_008_next_chunk_is_read_only_after_the_previous_reply() {
    let mut cfg = fast_config();
    cfg.upload_chunk = 4;
    let e = Arc::new(env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await);
    let (_rt, j) = e.runtime("cv-abcdefgh-0506").await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let fake = e.clone();
    let src = Watching {
        inner: BytesSource::new(b"0123456789AB".to_vec()),
        size: 12,
        fake_puts: Arc::new(move || fake.fake.requests_for(Route::ContentsPut).len()),
        seen: seen.clone(),
    };
    j.upload(&p("content/w.bin"), Box::new(src), Arc::new(|_| {}))
        .await
        .unwrap();
    // Lectures : morceau 1 (0 PUT reçu), morceau 2 (1), morceau 3 (2),
    // contrôle de fin de source avant le −1 (2).
    assert_eq!(*seen.lock().unwrap(), vec![0, 1, 2, 2]);
}

/// EXF-COL-013 (intégration) : chaque événement porte octets, total et
/// débit ; jamais deux événements à moins de 250 ms, sauf le final, qui
/// vaut le total. La borne de 41 événements sur 10 s est prouvée sur le
/// limiteur pur (`transfer.rs`).
#[tokio::test]
async fn exf_col_013_upload_progress_is_throttled_and_complete() {
    let mut cfg = fast_config();
    cfg.upload_chunk = 4;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0507").await;
    e.fake.inject(
        Route::ContentsPut,
        Fault::Delay(Duration::from_millis(120)),
        8,
    );
    let (events, sink) = progress();
    let t0 = std::time::Instant::now();
    j.upload(
        &p("content/g.bin"),
        Box::new(BytesSource::new(data(32))),
        sink,
    )
    .await
    .unwrap();
    let elapsed = t0.elapsed();
    let ev = events.lock().unwrap().clone();
    let max = usize::try_from(elapsed.as_millis() / 250).unwrap() + 1;
    assert!(!ev.is_empty() && ev.len() <= max, "{} > {max}", ev.len());
    assert!(
        ev.len() < 8,
        "8 morceaux, moins d'événements : limiteur actif"
    );
    for w in ev.windows(2) {
        assert!(w[1].transferred > w[0].transferred);
    }
    for x in &ev {
        assert_eq!(x.total, 32);
        assert!(x.bytes_per_second.is_finite() && x.bytes_per_second > 0.0);
    }
    assert_eq!(ev.last().unwrap().transferred, 32);
}

/// Destination en mémoire ; échoue après `fail_after` écritures si donné.
#[derive(Default)]
struct VecSink {
    data: Vec<u8>,
    writes: usize,
    fail_after: Option<usize>,
}

#[async_trait::async_trait]
impl DownloadSink for VecSink {
    async fn write(&mut self, data: &[u8]) -> Result<(), GatewayError> {
        if self.fail_after.is_some_and(|n| self.writes >= n) {
            return Err(GatewayError::LocalTransfer {
                detail: "disque plein (simulé)".to_owned(),
            });
        }
        self.writes += 1;
        self.data.extend_from_slice(data);
        Ok(())
    }
}

fn ranges(fake: &FakeColab) -> Vec<String> {
    fake.requests_for(Route::FilesGet)
        .iter()
        .map(|r| r.header("range").unwrap().to_owned())
        .collect()
}

/// EXF-COL-011 (partie passerelle) : plages de 8 Mio d'un fichier de
/// 20 Mio, remises en flux ; dernière plage plus courte (fin du fichier) ;
/// réponses 206 **sans** `Content-Range` (le faux ne l'envoie jamais,
/// comme la capture du 2026-12-11) acceptées.
#[tokio::test]
async fn partial_col_011_ranges_of_8_mib_are_streamed_without_content_range() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0510").await;
    let content = data(20 * MIB);
    e.fake
        .put_runtime_file("cv-abcdefgh-0510", "content/out/model.glb", &content);
    let mut sink = VecSink::default();
    let step = TRANSFER_CHUNK_BYTES;
    let mut from = 0;
    loop {
        let n = j
            .download_range(&p("content/out/model.glb"), from, step, &mut sink)
            .await
            .unwrap();
        from += n;
        if n < step {
            break;
        }
    }
    assert_eq!(sink.data, content);
    assert!(sink.writes > 3, "remis en flux, fragment par fragment");
    assert_eq!(
        ranges(&e.fake),
        vec![
            "bytes=0-8388607",
            "bytes=8388608-16777215",
            "bytes=16777216-25165823"
        ]
    );
    assert!(e.fake.take_violations().is_empty());
}

/// EXF-COL-011 : coupure au milieu d'une plage → relance pour le **reste**
/// seulement (`Range` au premier octet non remis) ; aucun octet remis deux
/// fois, contenu exact.
#[tokio::test]
async fn partial_col_011_cut_mid_range_resumes_at_the_exact_byte() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0511").await;
    let content = data(3 * MIB);
    e.fake
        .put_runtime_file("cv-abcdefgh-0511", "content/out/a.bin", &content);
    e.fake
        .inject(Route::FilesGet, Fault::TruncatedBody { keep: MIB + 5 }, 1);
    let mut sink = VecSink::default();
    let n = j
        .download_range(&p("content/out/a.bin"), 0, 3 * MIB as u64, &mut sink)
        .await
        .unwrap();
    assert_eq!(n, 3 * MIB as u64);
    assert_eq!(sink.data, content, "aucun octet doublé ni perdu");
    let r = ranges(&e.fake);
    assert_eq!(r.len(), 2, "{r:?}");
    assert_eq!(r[0], format!("bytes=0-{}", 3 * MIB - 1));
    assert_eq!(r[1], format!("bytes={}-{}", MIB + 5, 3 * MIB - 1));
}

/// EXF-COL-011 : un corps 206 plus long que la plage demandée est une
/// violation du contrat ; rien n'est remis au destinataire, aucune relance.
#[tokio::test]
async fn partial_col_011_body_longer_than_the_range_is_an_error() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0512").await;
    e.fake
        .put_runtime_file("cv-abcdefgh-0512", "content/out/b.bin", b"0123456789");
    e.fake
        .inject(Route::FilesGet, Fault::Raw206(b"0123456789".to_vec()), 1);
    let mut sink = VecSink::default();
    let err = j
        .download_range(&p("content/out/b.bin"), 0, 4, &mut sink)
        .await
        .unwrap_err();
    assert!(
        matches!(err, GatewayError::ContractViolation { .. }),
        "{err:?}"
    );
    assert!(sink.data.is_empty());
    assert_eq!(e.fake.requests_for(Route::FilesGet).len(), 1);
}

/// EXF-COL-011 : erreurs explicites, jamais un contenu vide : 404 HTML →
/// `FileNotFound`, 404 vide → `ProxyTokenRejected` (sans relance, le
/// superviseur rafraîchit), 416 → `RangeNotSatisfiable`, écriture locale
/// impossible → `LocalTransfer` sans relance ; 503 → relance.
#[tokio::test]
async fn partial_col_011_errors_are_explicit_and_only_transport_is_retried() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0513").await;
    e.fake
        .put_runtime_file("cv-abcdefgh-0513", "content/out/c.bin", b"abc");
    let path = p("content/out/c.bin");
    let mut sink = VecSink::default();
    assert_eq!(
        j.download_range(&p("content/out/absent"), 0, 4, &mut sink)
            .await
            .unwrap_err(),
        GatewayError::FileNotFound
    );
    assert_eq!(
        j.download_range(&path, 3, 4, &mut sink).await.unwrap_err(),
        GatewayError::RangeNotSatisfiable
    );
    e.fake.inject(
        Route::FilesGet,
        Fault::Status {
            http: 503,
            status: "UNAVAILABLE",
            retry_after: None,
        },
        1,
    );
    assert_eq!(j.download_range(&path, 0, 4, &mut sink).await.unwrap(), 3);
    assert_eq!(sink.data, b"abc");
    let before = e.fake.requests_for(Route::FilesGet).len();
    let mut full = VecSink {
        fail_after: Some(0),
        ..VecSink::default()
    };
    assert!(matches!(
        j.download_range(&path, 0, 4, &mut full).await.unwrap_err(),
        GatewayError::LocalTransfer { .. }
    ));
    assert_eq!(e.fake.requests_for(Route::FilesGet).len(), before + 1);
    e.fake.expire_proxy_tokens("cv-abcdefgh-0513");
    assert_eq!(
        j.download_range(&path, 0, 4, &mut sink).await.unwrap_err(),
        GatewayError::ProxyTokenRejected
    );
    assert_eq!(e.fake.requests_for(Route::FilesGet).len(), before + 2);
}

/// Les opérations du lot A sont livrées par l'adaptateur réel du port
/// (plus de `NotImplemented`, lot A0).
#[tokio::test]
async fn milestone_5_a_session_operations_are_delivered() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0514").await;
    let session: &dyn RuntimeSession = &j;
    session.make_dir(&p("content/collabview")).await.unwrap();
    session
        .upload(
            &p("content/collabview/a.txt"),
            Box::new(BytesSource::new(b"a".to_vec())),
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
    let mut sink = VecSink::default();
    assert_eq!(
        session
            .download_range(&p("content/collabview/a.txt"), 0, 1, &mut sink)
            .await
            .unwrap(),
        1
    );
    assert!(!session.create_kernel().await.unwrap().0.is_empty());
    assert!(e.fake.take_violations().is_empty());
}
