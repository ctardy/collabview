//! Noyau et exécution de contrôle par WebSocket contre le faux runtime
//! (jalon 5, lot A ; EXF-COL-007, 04 §3.1, décision n° 9 du 2026-12-12) :
//! création du noyau, poignée de main conforme au proxy (jeton en en-tête
//! **et** en paramètre, aucun sous-protocole), `kernel_info_reply` avant
//! `execute_request`, coupures avant l'envoi relancées, coupure ou délai
//! après l'envoi → `OutcomeUnknown` sans renvoi, 404 de la poignée de main.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use collabview_core::gateway::{
    ControlReply, ControlSnippet, ControlStatus, GatewayError, KernelId,
};
use collabview_testkit::exec::{ExecHandler, ExecOutcome, ExecRequest, RuntimeFiles};
use collabview_testkit::fake::{Fault, KERNEL_GET_500_AFTER_CLOSE, Route};
use support::env;

/// Issues scriptées, dans l'ordre ; `Replied` vide ensuite.
#[derive(Default)]
struct Script(Mutex<VecDeque<ExecOutcome>>);

impl Script {
    fn new(outcomes: Vec<ExecOutcome>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(outcomes.into())))
    }
}

impl ExecHandler for Script {
    fn execute(&self, req: &ExecRequest<'_>, _files: &mut dyn RuntimeFiles) -> ExecOutcome {
        self.0
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| ExecOutcome::Replied {
                output: format!("ok:{}", req.code),
            })
    }
}

fn code(s: &str) -> ControlSnippet {
    ControlSnippet(s.to_owned())
}

const T: Duration = Duration::from_secs(10);

/// EXF-COL-007 : `POST /api/kernels` (`{"name":"python3"}`) puis extrait
/// de contrôle : sortie `stream` et statut `ok` ; poignée de main avec le
/// jeton en en-tête **et** en paramètre, sans sous-protocole (contrôlé par
/// le faux, écart = violation) ; `kernel_info_request` avant
/// `execute_request` sur la même connexion.
#[tokio::test]
async fn exf_col_007_create_kernel_then_exec_control_replies() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0601").await;
    e.fake
        .set_exec_handler(Script::new(vec![ExecOutcome::Replied {
            output: "LOCKED\n".to_owned(),
        }]));
    let kernel = j.create_kernel().await.unwrap();
    assert_eq!(e.fake.kernels("cv-abcdefgh-0601"), vec![kernel.0.clone()]);
    let body = e.fake.requests_for(Route::KernelsCreate)[0].json().unwrap();
    assert_eq!(body, serde_json::json!({"name": "python3"}));
    let reply = j
        .exec_control(&kernel, &code("print('LOCKED')"), T)
        .await
        .unwrap();
    assert_eq!(
        reply,
        ControlReply {
            output: "LOCKED\n".to_owned(),
            status: ControlStatus::Ok,
        }
    );
    let hs = e.fake.requests_for(Route::KernelChannels);
    assert_eq!(hs.len(), 1);
    assert!(hs[0].header("sec-websocket-protocol").is_none());
    assert!(hs[0].header("x-colab-runtime-proxy-token").is_some());
    assert!(hs[0].param("colab-runtime-proxy-token").is_some());
    let msgs: Vec<String> = e
        .fake
        .kernel_messages()
        .into_iter()
        .map(|m| m.msg_type)
        .collect();
    assert_eq!(msgs, vec!["kernel_info_request", "execute_request"]);
    assert_eq!(
        e.fake.execute_requests()[0].code.as_deref(),
        Some("print('LOCKED')")
    );
    assert!(e.fake.take_violations().is_empty());
}

/// 04 §3.1 (fin d'une commande) : la sortie qui arrive sur l'iopub
/// **après** `execute_reply` est gardée ; la réponse n'est rendue qu'au
/// `status: idle` du même parent, jamais au seul `execute_reply`.
#[tokio::test]
async fn exf_col_007_output_after_execute_reply_waits_for_idle() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0612").await;
    e.fake
        .set_exec_handler(Script::new(vec![ExecOutcome::RepliedOutputAfterReply {
            output: "tardif\n".to_owned(),
        }]));
    let kernel = j.create_kernel().await.unwrap();
    let reply = j.exec_control(&kernel, &code("x"), T).await.unwrap();
    assert_eq!(
        reply,
        ControlReply {
            output: "tardif\n".to_owned(),
            status: ControlStatus::Ok,
        }
    );
    assert!(e.fake.take_violations().is_empty());
}

/// EXF-COL-007 : une exception Python de l'extrait est rendue comme statut
/// `Error { ename, evalue }` de la réponse, pas comme erreur de passerelle
/// (l'extrait a bien été exécuté une fois).
#[tokio::test]
async fn exf_col_007_python_exception_is_an_error_status() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0602").await;
    e.fake
        .set_exec_handler(Script::new(vec![ExecOutcome::Raised {
            ename: "FileExistsError".to_owned(),
            evalue: "lock".to_owned(),
        }]));
    let kernel = j.create_kernel().await.unwrap();
    let reply = j.exec_control(&kernel, &code("x"), T).await.unwrap();
    assert_eq!(
        reply.status,
        ControlStatus::Error {
            ename: "FileExistsError".to_owned(),
            evalue: "lock".to_owned(),
        }
    );
    assert_eq!(e.fake.execute_requests().len(), 1);
}

/// EXF-COL-007 : poignée de main coupée deux fois (connexion fermée sans
/// réponse) puis acceptée → 3 connexions, **un seul** `execute_request`.
#[tokio::test]
async fn exf_col_007_handshake_cut_twice_sends_a_single_execute_request() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0603").await;
    e.fake.set_exec_handler(Script::new(vec![]));
    let kernel = j.create_kernel().await.unwrap();
    e.fake
        .inject(Route::KernelChannels, Fault::CloseConnection, 2);
    let reply = j.exec_control(&kernel, &code("a"), T).await.unwrap();
    assert_eq!(reply.output, "ok:a");
    assert_eq!(e.fake.requests_for(Route::KernelChannels).len(), 3);
    assert_eq!(e.fake.execute_requests().len(), 1);
    assert!(e.fake.take_violations().is_empty());
}

/// EXF-COL-007 : connexion coupée avant `kernel_info_reply` (cas constaté
/// juste après `POST /api/kernels`) → coupure **avant** l'envoi, relancée
/// sur une nouvelle connexion ; un seul `execute_request`.
#[tokio::test]
async fn exf_col_007_cut_before_kernel_info_reply_is_retried() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0604").await;
    e.fake.set_exec_handler(Script::new(vec![]));
    let kernel = j.create_kernel().await.unwrap();
    e.fake
        .inject(Route::KernelChannels, Fault::WsCutBeforeKernelInfoReply, 2);
    j.exec_control(&kernel, &code("b"), T).await.unwrap();
    let infos = e
        .fake
        .kernel_messages()
        .iter()
        .filter(|m| m.msg_type == "kernel_info_request")
        .count();
    assert_eq!(infos, 3);
    let exec = e.fake.execute_requests();
    assert_eq!(exec.len(), 1);
    assert_eq!(exec[0].connection, 3, "envoyé sur la 3e connexion");
}

/// EXF-COL-007 : coupure **après** l'envoi d'`execute_request` →
/// `OutcomeUnknown`, jamais de renvoi (aucun second `execute_request`).
#[tokio::test]
async fn exf_col_007_cut_after_send_is_outcome_unknown_and_never_resent() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0605").await;
    e.fake
        .set_exec_handler(Script::new(vec![ExecOutcome::LostAfterSend]));
    let kernel = j.create_kernel().await.unwrap();
    let err = j.exec_control(&kernel, &code("c"), T).await.unwrap_err();
    assert_eq!(err, GatewayError::OutcomeUnknown);
    assert_eq!(err.kind(), collabview_core::ErrorKind::Fatal);
    assert_eq!(e.fake.execute_requests().len(), 1);
    assert_eq!(e.fake.requests_for(Route::KernelChannels).len(), 1);
}

/// EXF-COL-007 : délai expiré **après** l'envoi (noyau muet) →
/// `OutcomeUnknown`, jamais `Timeout` (qui serait relancé), aucun renvoi.
#[tokio::test]
async fn exf_col_007_timeout_after_send_is_outcome_unknown() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0606").await;
    e.fake
        .set_exec_handler(Script::new(vec![ExecOutcome::Hung]));
    let kernel = j.create_kernel().await.unwrap();
    let t0 = std::time::Instant::now();
    let err = j
        .exec_control(&kernel, &code("d"), Duration::from_millis(400))
        .await
        .unwrap_err();
    assert_eq!(err, GatewayError::OutcomeUnknown);
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert_eq!(e.fake.execute_requests().len(), 1);
}

/// D4 et 04 §3.1 : poignée de main en 404 HTML (noyau inconnu de Jupyter)
/// → `KernelNotFound` après **une seule** tentative : jamais relancé sur le
/// même noyau, la reprise passe par `create_kernel`.
#[tokio::test]
async fn exf_col_007_unknown_kernel_is_kernel_not_found_without_retry() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0607").await;
    e.fake.set_exec_handler(Script::new(vec![]));
    let kernel = j.create_kernel().await.unwrap();
    e.fake.remove_kernel("cv-abcdefgh-0607", &kernel.0);
    let err = j.exec_control(&kernel, &code("e"), T).await.unwrap_err();
    assert_eq!(err, GatewayError::KernelNotFound);
    assert_eq!(e.fake.requests_for(Route::KernelChannels).len(), 1);
    // Reprise documentée (D4) : nouveau noyau, puis renvoi.
    let fresh = j.create_kernel().await.unwrap();
    assert_ne!(fresh, kernel);
    j.exec_control(&fresh, &code("e"), T).await.unwrap();
    assert_eq!(e.fake.execute_requests().len(), 1);
}

/// 04 §3.1 : poignée de main en 404 à corps vide → `ProxyTokenRejected`,
/// sans relance par la passerelle (le superviseur rafraîchit, D1).
#[tokio::test]
async fn exf_col_007_empty_404_handshake_is_proxy_token_rejected() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0608").await;
    e.fake.set_exec_handler(Script::new(vec![]));
    let kernel = j.create_kernel().await.unwrap();
    e.fake.expire_proxy_tokens("cv-abcdefgh-0608");
    assert_eq!(
        j.exec_control(&kernel, &code("f"), T).await.unwrap_err(),
        GatewayError::ProxyTokenRejected
    );
    assert_eq!(e.fake.requests_for(Route::KernelChannels).len(), 1);
    assert!(e.fake.execute_requests().is_empty());
}

/// Report du lot A0 : `GET /api/kernels/{id}` répond 500 juste après la
/// fermeture d'une WebSocket (constaté). Le client ne l'appelle **jamais**
/// pour juger un noyau ; le 500 n'empêche pas l'extrait suivant sur le
/// même noyau, qui n'est pas tenu pour mort.
#[tokio::test]
async fn exf_col_007_kernel_get_500_after_close_is_never_read_as_dead() {
    let e = env().await;
    let (rt, j) = e.runtime("cv-abcdefgh-0609").await;
    e.fake.set_exec_handler(Script::new(vec![]));
    let kernel = j.create_kernel().await.unwrap();
    j.exec_control(&kernel, &code("g"), T).await.unwrap();
    // Le faux reproduit bien le 500 (requête directe du test).
    let http = reqwest::Client::new();
    let get = |id: &str| {
        http.get(format!(
            "{}/api/kernels/{id}",
            rt.connection.url.expose_secret().trim_end_matches('/')
        ))
        .header(
            "X-Colab-Runtime-Proxy-Token",
            rt.connection.token.expose_secret(),
        )
        .send()
    };
    for _ in 0..50 {
        if e.fake.requests_for(Route::KernelGet).is_empty()
            && get(&kernel.0).await.unwrap().status() == 500
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(get(&kernel.0).await.unwrap().status(), 500);
    let by_client = e.fake.requests_for(Route::KernelGet).len();
    j.exec_control(&kernel, &code("h"), T).await.unwrap();
    assert_eq!(e.fake.execute_requests().len(), 2);
    assert_eq!(
        e.fake.requests_for(Route::KernelGet).len(),
        by_client,
        "le client n'appelle jamais GET /api/kernels/{{id}}"
    );
    e.clock.advance(KERNEL_GET_500_AFTER_CLOSE);
    for _ in 0..50 {
        if get(&kernel.0).await.unwrap().status() == 200 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("200 attendu 5 s (simulées) après la fermeture");
}

/// EXF-COL-007 : identifiant de noyau hors de la forme Jupyter → refus
/// local, aucune poignée de main.
#[tokio::test]
async fn exf_col_007_malformed_kernel_id_is_refused_locally() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0610").await;
    let err = j
        .exec_control(&KernelId("../x?y".to_owned()), &code("i"), T)
        .await
        .unwrap_err();
    assert!(matches!(err, GatewayError::InvalidPath { .. }), "{err:?}");
    assert!(e.fake.requests_for(Route::KernelChannels).is_empty());
}

/// Coupures avant l'envoi en série : relances bornées (ENF-COL-001), puis
/// `Unreachable` ; jamais d'`execute_request`.
#[tokio::test]
async fn exf_col_007_pre_send_cuts_are_bounded() {
    let e = env().await;
    let (_rt, j) = e.runtime("cv-abcdefgh-0611").await;
    e.fake.set_exec_handler(Script::new(vec![]));
    let kernel = j.create_kernel().await.unwrap();
    e.fake
        .inject(Route::KernelChannels, Fault::CloseConnection, 100);
    let err = j.exec_control(&kernel, &code("j"), T).await.unwrap_err();
    assert_eq!(err, GatewayError::Unreachable { http_status: None });
    assert_eq!(
        e.fake.requests_for(Route::KernelChannels).len(),
        e.config.retry.max_attempts as usize
    );
    assert!(e.fake.execute_requests().is_empty());
}
