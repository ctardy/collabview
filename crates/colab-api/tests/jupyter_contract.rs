//! Requêtes Jupyter du jalon 1 contre le faux runtime, qui rejoue le
//! contrat observé (ENF-COL-012), et faux Colab qui valide le contrat
//! épinglé (ENF-COL-010). Comportements réels de CONNAISSANCES : racine `/`,
//! `chunk` 1 écrase puis ajout, `Range` → 206, 404 HTML contre 404 vide.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-PRIV-004 : ce test de contrat appelle `RuntimeSession::upload` de
// l'adaptateur directement (aucune entrée de run réelle, faux Colab).
#![allow(clippy::disallowed_methods)]

mod support;

use collabview_core::gateway::{GatewayError, RemoteEntry, RemoteEntryKind, RemotePath};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, FakeColab, Route, test_epoch};
use collabview_testkit::tokens::FakeTokens;
use support::{env, env_with, fast_config};

fn p(s: &str) -> RemotePath {
    RemotePath(s.to_owned())
}

#[tokio::test]
async fn enf_col_012_client_requests_follow_observed_contract() {
    let e = env().await;
    let (rt, j) = e.runtime("cv-abcdefgh-0401").await;
    j.status().await.unwrap();
    j.make_dir(&p("content/collabview")).await.unwrap();
    j.put_file(&p("content/collabview/a.txt"), b"AAAA")
        .await
        .unwrap();
    assert_eq!(
        j.read_range(&p("content/collabview/a.txt"), 1, 2)
            .await
            .unwrap(),
        b"AA"
    );
    let list = j.list_dir(&p("content/collabview")).await.unwrap();
    assert_eq!(
        list,
        vec![RemoteEntry {
            path: p("content/collabview/a.txt"),
            kind: RemoteEntryKind::File,
            size: Some(4)
        }]
    );
    j.delete(&p("content/collabview/a.txt")).await.unwrap();
    assert!(
        e.fake
            .runtime_file("cv-abcdefgh-0401", "content/collabview/a.txt")
            .is_none()
    );
    let put = &e.fake.requests_for(Route::ContentsPut)[1];
    assert_eq!(
        put.header("x-colab-runtime-proxy-token"),
        Some(rt.connection.token.expose_secret())
    );
    let body = put.json().unwrap();
    assert_eq!(body["type"], "file");
    assert_eq!(body["format"], "base64");
    assert_eq!(body["content"], "QUFBQQ==");
    assert!(
        body.get("chunk").is_none(),
        "moins de 8 Mio : une requête sans chunk"
    );
    assert!(e.fake.take_violations().is_empty());
}

#[tokio::test]
async fn enf_col_012_root_listing_is_filesystem_root() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0402").await;
    let root = j.list_dir(&p("")).await.unwrap();
    let names: Vec<_> = root.iter().map(|r| r.path.0.as_str()).collect();
    assert!(
        names.contains(&"content") && names.contains(&"tmp"),
        "{names:?}"
    );
    assert!(root.iter().all(|r| r.kind == RemoteEntryKind::Directory));
}

#[tokio::test]
async fn enf_col_012_chunked_upload_sequence_and_overwrite() {
    let mut cfg = fast_config();
    cfg.upload_chunk = 4;
    let e = env_with(cfg, FakeTokens::constant(DEFAULT_ACCESS_TOKEN)).await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0403").await;
    e.fake
        .put_runtime_file("cv-abcdefgh-0403", "content/f.bin", b"ANCIEN-CONTENU-LONG");
    j.put_file(&p("content/f.bin"), b"0123456789")
        .await
        .unwrap();
    let chunks: Vec<i64> = e
        .fake
        .requests_for(Route::ContentsPut)
        .iter()
        .map(|r| r.json().unwrap()["chunk"].as_i64().unwrap())
        .collect();
    assert_eq!(chunks, vec![1, 2, -1]);
    assert_eq!(
        e.fake
            .runtime_file("cv-abcdefgh-0403", "content/f.bin")
            .unwrap(),
        b"0123456789"
    );
}

#[tokio::test]
async fn enf_col_012_404_html_is_file_not_found_and_empty_404_is_proxy_token() {
    let e = env().await;
    let (rt, j) = e.runtime("cv-abcdefgh-0404").await;
    assert_eq!(
        j.read_range(&p("content/absent.txt"), 0, 4)
            .await
            .unwrap_err(),
        GatewayError::FileNotFound
    );
    e.fake.expire_proxy_tokens("cv-abcdefgh-0404");
    assert_eq!(
        j.status().await.unwrap_err(),
        GatewayError::ProxyTokenRejected
    );
    assert_eq!(
        j.read_range(&p("content/absent.txt"), 0, 4)
            .await
            .unwrap_err(),
        GatewayError::ProxyTokenRejected
    );
    // Pas de relance : un seul appel par lecture.
    assert_eq!(e.fake.requests_for(Route::FilesGet).len(), 2);
    drop(rt);
}

#[tokio::test]
async fn enf_col_012_range_past_end_is_explicit_error() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0405").await;
    e.fake
        .put_runtime_file("cv-abcdefgh-0405", "content/o.log", b"abc");
    assert_eq!(
        j.read_range(&p("content/o.log"), 0, 100).await.unwrap(),
        b"abc"
    );
    // 416 non observé à travers le proxy : erreur typée, jamais un contenu vide.
    assert_eq!(
        j.read_range(&p("content/o.log"), 3, 100).await.unwrap_err(),
        GatewayError::RangeNotSatisfiable
    );
    assert_eq!(
        e.fake.requests_for(Route::FilesGet).len(),
        2,
        "jamais relancé"
    );
    assert!(
        j.read_range(&p("content/o.log"), 0, 0)
            .await
            .unwrap()
            .is_empty()
    );
    let r = &e.fake.requests_for(Route::FilesGet)[0];
    assert_eq!(r.header("range"), Some("bytes=0-99"));
}

#[tokio::test]
async fn enf_col_012_invalid_paths_are_refused_before_any_request() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0406").await;
    for bad in [
        "/content/a",
        "content//a",
        "content/../etc/passwd",
        "./a",
        "",
    ] {
        assert!(
            matches!(
                j.put_file(&p(bad), b"x").await,
                Err(GatewayError::InvalidPath { .. })
            ),
            "{bad}"
        );
    }
    assert!(e.fake.requests_for(Route::ContentsPut).is_empty());
}

#[tokio::test]
async fn enf_col_012_put_without_type_fails_the_test() {
    let fake = FakeColab::start(SimClock::new(test_epoch())).await;
    fake.add_runtime("cv-abcdefgh-0407");
    let token = fake.issue_proxy_token("cv-abcdefgh-0407");
    let resp = reqwest::Client::new()
        .put(format!(
            "{}/api/contents/content/a.txt",
            fake.runtime_url("cv-abcdefgh-0407")
        ))
        .header("X-Colab-Runtime-Proxy-Token", token)
        .header("Content-Type", "application/json")
        .body(r#"{"format":"base64","content":"QQ=="}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let v = fake.take_violations();
    assert_eq!(v.len(), 1);
    assert!(v[0].contains("`type` absent"), "{v:?}");
}

#[tokio::test]
#[should_panic(expected = "non conforme")]
async fn enf_col_012_unrelieved_violation_makes_the_test_red() {
    let fake = FakeColab::start(SimClock::new(test_epoch())).await;
    fake.add_runtime("cv-abcdefgh-0408");
    let token = fake.issue_proxy_token("cv-abcdefgh-0408");
    let resp = reqwest::Client::new()
        .put(format!(
            "{}/api/contents/content/a.txt",
            fake.runtime_url("cv-abcdefgh-0408")
        ))
        .header("X-Colab-Runtime-Proxy-Token", token)
        .body(r#"{"content":"x"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    drop(fake); // écart non relevé : panique, donc test rouge.
}

#[tokio::test]
async fn enf_col_010_request_with_unknown_field_fails_the_test() {
    let fake = FakeColab::start(SimClock::new(test_epoch())).await;
    let resp = reqwest::Client::new()
        .post(format!(
            "{}/v1beta/runtimes?runtimeId=cv-a&requestId=0b7c2a5e-3f1d-4c2b-9a7e-1d2c3b4a5f60",
            fake.base_url()
        ))
        .header("Authorization", format!("Bearer {DEFAULT_ACCESS_TOKEN}"))
        .header("Content-Type", "application/json")
        .body(r#"{"runtimeSpec":{"variant":"VARIANT_CPU","accelerator":"NONE","shape":"SHAPE_STANDARD"},"gpuCount":2}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let v = fake.take_violations();
    assert!(v.iter().any(|x| x.contains("gpuCount")), "{v:?}");
    assert!(
        fake.requests_for(Route::CreateRuntime).is_empty(),
        "requête non traitée"
    );
}

#[tokio::test]
#[should_panic(expected = "non conforme")]
async fn enf_col_010_unrelieved_violation_makes_the_test_red() {
    let fake = FakeColab::start(SimClock::new(test_epoch())).await;
    let resp = reqwest::Client::new()
        .get(format!("{}/v1beta/runtimes?pageSize=10", fake.base_url()))
        .header("Authorization", format!("Bearer {DEFAULT_ACCESS_TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    drop(fake);
}

#[tokio::test]
async fn enf_col_010_client_requests_all_conform_to_pinned_contract() {
    use collabview_core::colab::{CreateRuntime, RuntimeSpecKey, Shape, Variant};
    use collabview_core::ports::ColabControl;
    let e = env().await;
    e.client.get_subscription().await.unwrap();
    e.client.list_runtime_specs().await.unwrap();
    let n = support::name("cv-abcdefgh-0409");
    let op = e
        .client
        .create_runtime(CreateRuntime {
            name: n.clone(),
            request_id: uuid::Uuid::new_v4(),
            spec: RuntimeSpecKey {
                variant: Variant::Gpu,
                accelerator: "T4".to_owned(),
                shape: Shape::Highmem,
            },
            version: Some("2026.10".to_owned()),
        })
        .await
        .unwrap();
    e.client.await_runtime(&op, &n).await.unwrap();
    e.client.list_runtimes().await.unwrap();
    e.client.delete_runtime(&n).await.unwrap();
    assert!(e.fake.take_violations().is_empty());
    let body = e.fake.requests_for(Route::CreateRuntime)[0].json().unwrap();
    assert_eq!(body["version"], "2026.10");
}

/// Jalon 5, lot A0 : les opérations du port `RuntimeSession` dont
/// l'adaptateur arrive au lot A échouent explicitement
/// (`NotImplemented`), sans aucune requête au runtime ; `make_dir` et
/// `delete` passent par le client déjà livré.
#[tokio::test]
async fn milestone_5_a0_session_operations_not_yet_delivered_fail_explicitly() {
    use collabview_core::gateway::{BytesSource, ControlSnippet, DownloadSink, KernelId};
    use collabview_core::ports::RuntimeSession;

    struct Sink;
    #[async_trait::async_trait]
    impl DownloadSink for Sink {
        async fn write(&mut self, _data: &[u8]) -> Result<(), GatewayError> {
            panic!("aucun octet attendu");
        }
    }

    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0450").await;
    let session: &dyn RuntimeSession = &j;
    let before = e.fake.requests().len();
    let not = |op| GatewayError::NotImplemented { operation: op };
    assert_eq!(
        session
            .upload(
                &p("content/collabview/a.txt"),
                Box::new(BytesSource::new(b"a".to_vec())),
                std::sync::Arc::new(|_| {}),
            )
            .await,
        Err(not("upload"))
    );
    assert_eq!(
        session
            .download_range(&p("content/collabview/a.txt"), 0, 1, &mut Sink)
            .await,
        Err(not("download_range"))
    );
    assert_eq!(session.create_kernel().await, Err(not("create_kernel")));
    assert_eq!(
        session
            .exec_control(
                &KernelId("k".to_owned()),
                &ControlSnippet("print(1)".to_owned()),
                std::time::Duration::from_secs(1),
            )
            .await,
        Err(not("exec_control"))
    );
    assert_eq!(e.fake.requests().len(), before, "aucune requête envoyée");
    assert_eq!(not("upload").kind(), collabview_core::ErrorKind::Fatal);

    session.make_dir(&p("content/collabview")).await.unwrap();
    j.put_file(&p("content/collabview/b.txt"), b"B")
        .await
        .unwrap();
    session
        .delete(&p("content/collabview/b.txt"))
        .await
        .unwrap();
    assert!(
        e.fake
            .runtime_file("cv-abcdefgh-0450", "content/collabview/b.txt")
            .is_none()
    );
    assert!(e.fake.take_violations().is_empty());
}
