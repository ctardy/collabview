//! ENF-PERF-008 (11 §2) : banc de transfert sur le faux Colab, fichier de
//! 512 Mio, comparé à `curl` sur les mêmes requêtes :
//! - téléchargement : `download_range` par plages de 8 Mio contre `curl`
//!   téléchargeant les mêmes plages (`Range`), un seul processus et une
//!   connexion réutilisée (`--next`) ;
//! - envoi : `upload` (morceaux de 8 Mio, `chunk` 1…n puis −1) contre
//!   `curl` envoyant **les mêmes corps JSON base64** pré-calculés (la
//!   référence inclut donc le surcoût base64, 11 §2).
//!
//! Ignoré par défaut (banc lourd) ; commande et résultats dans
//! `docs/evidence/ENF-PERF-008.md`. Corps pré-calculés dans un dossier
//! temporaire (~700 Mo, supprimé à la fin). Aucune donnée personnelle :
//! contenu synthétique.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : le banc lance `curl` et écrit ses corps de requête par des
// API bloquantes, hors du code livré.
#![allow(clippy::disallowed_methods)]

mod support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use base64::Engine as _;
use collabview_core::gateway::{
    BytesSource, DownloadSink, GatewayError, RemotePath, TRANSFER_CHUNK_BYTES,
};
use support::env;

const MIB: usize = 1024 * 1024;
const SIZE: usize = 512 * MIB;
const RUNS: usize = 5;

/// Destination qui compte sans garder (comme `curl -o NUL`).
struct Discard(u64);

#[async_trait::async_trait]
impl DownloadSink for Discard {
    async fn write(&mut self, data: &[u8]) -> Result<(), GatewayError> {
        self.0 += data.len() as u64;
        Ok(())
    }
}

/// Corps JSON d'un envoi, octet pour octet celui du client
/// (`transfer::file_body`).
fn body(data: &[u8], chunk: Option<i64>) -> Vec<u8> {
    let mut s = String::from(r#"{"type":"file","format":"base64","#);
    if let Some(n) = chunk {
        write!(s, r#""chunk":{n},"#).unwrap();
    }
    s.push_str(r#""content":""#);
    base64::engine::general_purpose::STANDARD.encode_string(data, &mut s);
    s.push_str("\"}");
    s.into_bytes()
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn mib_s(bytes: usize, d: Duration) -> f64 {
    bytes as f64 / MIB as f64 / d.as_secs_f64()
}

fn curl(config: &Path) -> Duration {
    let t0 = Instant::now();
    let out = Command::new("curl.exe")
        .arg("--config")
        .arg(config)
        .output()
        .expect("curl.exe introuvable");
    let d = t0.elapsed();
    assert!(
        out.status.success(),
        "curl : {}",
        String::from_utf8_lossy(&out.stderr)
    );
    d
}

fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\"))
}

/// Mesure du client sur son propre exécuteur et son propre fil, comme
/// `curl` dans son propre processus : le faux Colab garde l'exécuteur du
/// test ; sinon client et serveur se disputeraient les mêmes fils.
fn on_own_runtime<F, Fut>(
    conn: &collabview_core::colab::ConnectionInfo,
    config: collabview_colab::ClientConfig,
    f: F,
) -> Duration
where
    F: FnOnce(collabview_colab::JupyterClient) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Duration>,
{
    let conn = conn.clone();
    tokio::task::block_in_place(|| {
        std::thread::scope(|s| {
            s.spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let http = collabview_colab::HttpFactory::new(&config.timeouts).unwrap();
                    let j = collabview_colab::JupyterClient::new(&http, &conn, config).unwrap();
                    f(j).await
                })
            })
            .join()
            .unwrap()
        })
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "banc ENF-PERF-008 (512 Mio, curl) : lancé à la main, profil release"]
async fn enf_perf_008_transfer_throughput_vs_curl_on_512_mib() {
    let tmp = tempfile::tempdir().unwrap();
    let dir: PathBuf = tmp.path().to_owned();

    let e = env().await;
    let (rt, _) = e.runtime("cv-abcdefgh-0800").await;
    let (conn, config) = (rt.connection.clone(), e.config);
    let base = rt
        .connection
        .url
        .expose_secret()
        .trim_end_matches('/')
        .to_owned();
    let token = rt.connection.token.expose_secret().to_owned();
    let content: Vec<u8> = (0..SIZE).map(|i| (i % 251) as u8).collect();
    let chunk = TRANSFER_CHUNK_BYTES as usize;
    let n = SIZE / chunk;

    // Corps pré-calculés de curl : chunk 1..n-1 puis -1 (comme le client).
    let mut up_cfg = String::new();
    for (i, part) in content.chunks(chunk).enumerate() {
        let c = if i + 1 == n { -1 } else { i as i64 + 1 };
        let f = dir.join(format!("body-{i:03}.json"));
        std::fs::write(&f, body(part, Some(c))).unwrap();
        if i > 0 {
            up_cfg.push_str("next\n");
        }
        writeln!(
            up_cfg,
            "url = {}\nrequest = PUT\nheader = \"Content-Type: application/json\"\nheader = \"X-Colab-Runtime-Proxy-Token: {token}\"\ndata-binary = {}\noutput = NUL\nsilent\nshow-error\nfail",
            q(&format!("{base}/api/contents/content/curl.bin")),
            q(&format!("@{}", f.display())),
        )
        .unwrap();
    }
    let up_path = dir.join("upload.curlrc");
    std::fs::write(&up_path, &up_cfg).unwrap();

    let mut down_cfg = String::new();
    for i in 0..n {
        if i > 0 {
            down_cfg.push_str("next\n");
        }
        writeln!(
            down_cfg,
            "url = {}\nrange = {}-{}\nheader = \"X-Colab-Runtime-Proxy-Token: {token}\"\noutput = NUL\nsilent\nshow-error\nfail",
            q(&format!("{base}/files/content/client.bin")),
            i * chunk,
            (i + 1) * chunk - 1,
        )
        .unwrap();
    }
    let down_path = dir.join("download.curlrc");
    std::fs::write(&down_path, &down_cfg).unwrap();

    let path = RemotePath("content/client.bin".to_owned());
    let (mut cl_up, mut cu_up, mut cl_down, mut cu_down) = (vec![], vec![], vec![], vec![]);
    for run in 0..RUNS {
        // Envoi : client (source en mémoire, morceaux lus à la demande).
        let src = BytesSource::new(content.clone());
        let p = path.clone();
        let d = on_own_runtime(&conn, config, move |j| async move {
            let t0 = Instant::now();
            j.upload(&p, Box::new(src), std::sync::Arc::new(|_| {}))
                .await
                .unwrap();
            t0.elapsed()
        });
        cl_up.push(mib_s(SIZE, d));
        e.fake.clear_requests();
        // Envoi : curl, mêmes corps.
        let d = tokio::task::block_in_place(|| curl(&up_path));
        cu_up.push(mib_s(SIZE, d));
        e.fake.clear_requests();
        if run == 0 {
            assert_eq!(
                e.fake
                    .runtime_file("cv-abcdefgh-0800", "content/curl.bin")
                    .unwrap()
                    .len(),
                SIZE
            );
        }
        // Téléchargement : client, plages de 8 Mio.
        let p = path.clone();
        let d = on_own_runtime(&conn, config, move |j| async move {
            let mut sink = Discard(0);
            let t0 = Instant::now();
            for i in 0..n {
                j.download_range(&p, (i * chunk) as u64, chunk as u64, &mut sink)
                    .await
                    .unwrap();
            }
            let d = t0.elapsed();
            assert_eq!(sink.0, SIZE as u64);
            d
        });
        cl_down.push(mib_s(SIZE, d));
        e.fake.clear_requests();
        // Téléchargement : curl, mêmes plages.
        let d = tokio::task::block_in_place(|| curl(&down_path));
        cu_down.push(mib_s(SIZE, d));
        e.fake.clear_requests();
    }
    assert!(e.fake.take_violations().is_empty());
    tmp.close().unwrap();

    let r = |c: &[f64], u: &[f64]| median(c.to_vec()) / median(u.to_vec());
    println!("ENF-PERF-008 (Mio/s, {RUNS} répétitions)");
    println!(
        "envoi client  : {cl_up:.1?} médiane {:.1}",
        median(cl_up.clone())
    );
    println!(
        "envoi curl    : {cu_up:.1?} médiane {:.1}",
        median(cu_up.clone())
    );
    println!(
        "télé. client  : {cl_down:.1?} médiane {:.1}",
        median(cl_down.clone())
    );
    println!(
        "télé. curl    : {cu_down:.1?} médiane {:.1}",
        median(cu_down.clone())
    );
    let (ru, rd) = (r(&cl_up, &cu_up), r(&cl_down, &cu_down));
    println!("rapport envoi {ru:.3}, téléchargement {rd:.3} (seuil 0,80)");
    assert!(ru >= 0.8, "envoi : {ru:.3} < 0,80 de curl");
    assert!(rd >= 0.8, "téléchargement : {rd:.3} < 0,80 de curl");
}
