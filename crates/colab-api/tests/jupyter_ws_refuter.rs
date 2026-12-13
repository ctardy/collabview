//! Tests du réfuteur (jalon 5, lot A) : client WebSocket écrit à la main
//! (`jupyter_ws.rs`) confronté à un serveur brut sur 127.0.0.1, qui écrit
//! octet par octet ce que le faux Colab ne sait pas produire (poignée de
//! main non conforme, sorties de noyau volumineuses).

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use base64::Engine as _;
use collabview_colab::{ClientConfig, HttpFactory, JupyterClient};
use collabview_core::SecretString;
use collabview_core::colab::ConnectionInfo;
use collabview_core::gateway::{ControlSnippet, GatewayError, KernelId};
use collabview_testkit::fake::test_epoch;
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const T: Duration = Duration::from_secs(10);

fn accept(key: &str) -> String {
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    h.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

async fn read_head(s: &mut TcpStream) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    String::from_utf8(head).unwrap()
}

fn ws_key(head: &str) -> String {
    head.lines()
        .find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.eq_ignore_ascii_case("sec-websocket-key")
                .then(|| v.trim().to_owned())
        })
        .unwrap()
}

/// Message texte masqué du client (une trame, FIN levé).
async fn read_client_text(s: &mut TcpStream) -> Value {
    let mut h = [0_u8; 2];
    s.read_exact(&mut h).await.unwrap();
    assert_eq!(h[0], 0x81, "texte, FIN");
    let len = match h[1] & 0x7F {
        126 => u64::from(s.read_u16().await.unwrap()),
        127 => s.read_u64().await.unwrap(),
        n => u64::from(n),
    };
    let mut mask = [0_u8; 4];
    s.read_exact(&mut mask).await.unwrap();
    let mut p = vec![0_u8; usize::try_from(len).unwrap()];
    s.read_exact(&mut p).await.unwrap();
    for (b, m) in p.iter_mut().zip(mask.iter().cycle()) {
        *b ^= m;
    }
    serde_json::from_slice(&p).unwrap()
}

async fn send_text(s: &mut TcpStream, text: &str) {
    let p = text.as_bytes();
    let mut out = vec![0x81_u8];
    if p.len() < 126 {
        out.push(u8::try_from(p.len()).unwrap());
    } else if let Ok(n) = u16::try_from(p.len()) {
        out.push(126);
        out.extend_from_slice(&n.to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(p.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(p);
    s.write_all(&out).await.unwrap();
}

fn jmsg(msg_type: &str, parent: &str, channel: &str, content: &Value) -> String {
    json!({
        "header": {"msg_id": uuid::Uuid::new_v4().to_string(), "msg_type": msg_type,
                   "username": "u", "session": "s", "date": "2026-12-11T08:00:00Z", "version": "5.3"},
        "parent_header": {"msg_id": parent},
        "metadata": {},
        "content": content,
        "channel": channel,
        "buffers": [],
    })
    .to_string()
}

fn msg_id(v: &Value) -> String {
    v.pointer("/header/msg_id")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned()
}

/// Serveur d'une seule connexion : `response(key)` est la réponse brute
/// à la poignée de main ; ensuite `kernel_info_reply`, puis les sorties
/// `streams` de l'extrait, `execute_reply` `ok` et `idle`. Rend le nombre
/// d'`execute_request` reçus.
async fn serve(
    response: impl Fn(&str) -> String + Send + 'static,
    streams: Vec<String>,
) -> (JupyterClient, tokio::task::JoinHandle<u32>) {
    serve_with(response, streams, false).await
}

/// [`serve`] ; `foreign_first` : avant les réponses à l'extrait, un autre
/// client du même noyau reçoit les siennes (`execute_reply` en erreur et
/// `idle`, parent étranger), diffusées sur la même WebSocket (iopub).
async fn serve_with(
    response: impl Fn(&str) -> String + Send + 'static,
    streams: Vec<String>,
    foreign_first: bool,
) -> (JupyterClient, tokio::task::JoinHandle<u32>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let head = read_head(&mut s).await;
        s.write_all(response(&ws_key(&head)).as_bytes())
            .await
            .unwrap();
        let mut executes = 0;
        loop {
            let mut peek = [0_u8; 1];
            if s.peek(&mut peek).await.unwrap_or(0) == 0 || peek[0] != 0x81 {
                return executes;
            }
            let m = read_client_text(&mut s).await;
            let id = msg_id(&m);
            match m.pointer("/header/msg_type").and_then(Value::as_str) {
                Some("kernel_info_request") => {
                    send_text(
                        &mut s,
                        &jmsg("kernel_info_reply", &id, "shell", &json!({"status": "ok"})),
                    )
                    .await;
                }
                Some("execute_request") => {
                    executes += 1;
                    if foreign_first {
                        let other = "foreign-msg";
                        send_text(
                            &mut s,
                            &jmsg(
                                "stream",
                                other,
                                "iopub",
                                &json!({"name": "stdout", "text": "AUTRE"}),
                            ),
                        )
                        .await;
                        send_text(
                            &mut s,
                            &jmsg(
                                "execute_reply",
                                other,
                                "shell",
                                &json!({"status": "error", "ename": "E", "evalue": "autre"}),
                            ),
                        )
                        .await;
                        send_text(
                            &mut s,
                            &jmsg(
                                "status",
                                other,
                                "iopub",
                                &json!({"execution_state": "idle"}),
                            ),
                        )
                        .await;
                    }
                    for t in &streams {
                        send_text(
                            &mut s,
                            &jmsg(
                                "stream",
                                &id,
                                "iopub",
                                &json!({"name": "stdout", "text": t}),
                            ),
                        )
                        .await;
                    }
                    send_text(
                        &mut s,
                        &jmsg("execute_reply", &id, "shell", &json!({"status": "ok"})),
                    )
                    .await;
                    send_text(
                        &mut s,
                        &jmsg("status", &id, "iopub", &json!({"execution_state": "idle"})),
                    )
                    .await;
                }
                _ => return executes,
            }
        }
    });
    let config = ClientConfig::default();
    let http = HttpFactory::new(&config.timeouts).unwrap();
    let conn = ConnectionInfo {
        url: SecretString::new(format!("http://127.0.0.1:{port}/")),
        token: SecretString::new("proxy-token-refuter".to_owned()),
        expire_time: test_epoch(),
    };
    (JupyterClient::new(&http, &conn, config).unwrap(), task)
}

fn conforming(key: &str) -> String {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        accept(key)
    )
}

/// Défaut : une fois la sortie tronquée (au-delà de 1 Mio), un fragment
/// `stream` plus court qui tient encore dans le reste est ajouté **après
/// le trou** : `ControlReply.output` n'est plus un préfixe de la vraie
/// sortie (octets manquants au milieu, en silence ; seul le `WARN` du
/// premier dépassement en garde trace). Attendu : rien n'est ajouté après
/// la troncature (la sortie gardée est un préfixe exact).
#[tokio::test]
async fn refuter_col_007_truncated_output_never_has_a_hole() {
    let a = "A".repeat(1_048_000);
    let b = "B".repeat(1_000);
    let c = "C".repeat(10);
    let (j, task) = serve(conforming, vec![a.clone(), b.clone(), c.clone()]).await;
    let reply = j
        .exec_control(
            &KernelId("k-1".to_owned()),
            &ControlSnippet("x".to_owned()),
            T,
        )
        .await
        .unwrap();
    assert_eq!(task.await.unwrap(), 1);
    let full = format!("{a}{b}{c}");
    assert!(
        full.starts_with(&reply.output),
        "sortie gardée non préfixe de la vraie sortie : {} octets, se termine par {:?}",
        reply.output.len(),
        &reply.output[reply.output.len() - 12..]
    );
}

/// Défaut (RFC 6455 §4.1, point 3 de la validation par le client) : une
/// réponse 101 sans `Connection: Upgrade` doit faire échouer la connexion.
/// Le client ne contrôle que `Upgrade`, `Sec-WebSocket-Accept` et
/// l'absence de sous-protocole : il poursuit et envoie l'extrait.
#[tokio::test]
async fn refuter_col_007_101_without_connection_upgrade_is_refused() {
    let (j, task) = serve(
        |key| {
            format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                accept(key)
            )
        },
        Vec::new(),
    )
    .await;
    let r = j
        .exec_control(
            &KernelId("k-1".to_owned()),
            &ControlSnippet("x".to_owned()),
            T,
        )
        .await;
    assert!(
        matches!(r, Err(GatewayError::ContractViolation { .. })),
        "{r:?}"
    );
    assert_eq!(task.await.unwrap(), 0, "aucun execute_request envoyé");
}

/// Défaut (RFC 6455 §4.1, point 5) : une extension que le client n'a pas
/// demandée (`Sec-WebSocket-Extensions` dans la réponse) doit faire
/// échouer la connexion **avant** tout envoi. Le client l'ignore et
/// n'échoue, au mieux, qu'à la première trame compressée (bit RSV1),
/// éventuellement **après** l'envoi d'`execute_request` (issue inconnue
/// au lieu d'un refus net avant l'envoi).
#[tokio::test]
async fn refuter_col_007_unrequested_extension_is_refused_before_send() {
    let (j, task) = serve(
        |key| {
            format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Extensions: permessage-deflate\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                accept(key)
            )
        },
        Vec::new(),
    )
    .await;
    let r = j
        .exec_control(
            &KernelId("k-1".to_owned()),
            &ControlSnippet("x".to_owned()),
            T,
        )
        .await;
    assert!(
        matches!(r, Err(GatewayError::ContractViolation { .. })),
        "{r:?}"
    );
    assert_eq!(task.await.unwrap(), 0, "aucun execute_request envoyé");
}

/// Contrôle (vert attendu) : `Sec-WebSocket-Accept` faux → refus avant
/// tout envoi. Aucun autre test ne présente une clé fausse.
#[tokio::test]
async fn refuter_col_007_wrong_accept_is_refused_before_send() {
    let (j, task) = serve(
        |_| "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n".to_owned(),
        Vec::new(),
    )
    .await;
    let r = j
        .exec_control(
            &KernelId("k-1".to_owned()),
            &ControlSnippet("x".to_owned()),
            T,
        )
        .await;
    assert!(
        matches!(r, Err(GatewayError::ContractViolation { .. })),
        "{r:?}"
    );
    assert_eq!(task.await.unwrap(), 0);
}

/// Contrôle (vert attendu) : le jeton du proxy, en en-tête **et** en
/// paramètre d'URL de la poignée de main, n'apparaît dans aucun journal,
/// ni sur un succès ni sur une poignée de main refusée (500, relancée).
#[tokio::test]
async fn refuter_col_007_proxy_token_never_logged() {
    let (logs, _guard) = collabview_testkit::logs::LogCapture::install();
    let (j, task) = serve(conforming, vec!["ok".to_owned()]).await;
    j.exec_control(
        &KernelId("k-1".to_owned()),
        &ControlSnippet("x".to_owned()),
        T,
    )
    .await
    .unwrap();
    task.await.unwrap();
    let (j, _task) = serve(
        |_| {
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_owned()
        },
        Vec::new(),
    )
    .await;
    let r = j
        .exec_control(
            &KernelId("k-1".to_owned()),
            &ControlSnippet("x".to_owned()),
            Duration::from_secs(2),
        )
        .await;
    assert!(r.is_err());
    let text = logs.text();
    assert!(text.contains("kernel_exec"), "journal capturé : {text}");
    assert!(!text.contains("proxy-token-refuter"), "{text}");
}

/// Contrôle (vert attendu) : les messages d'un autre client du même noyau
/// (parent étranger) ne terminent ni ne polluent l'attente de l'extrait.
#[tokio::test]
async fn refuter_col_007_other_clients_messages_are_ignored() {
    let (j, task) = serve_with(conforming, vec!["MIEN".to_owned()], true).await;
    let reply = j
        .exec_control(
            &KernelId("k-1".to_owned()),
            &ControlSnippet("x".to_owned()),
            T,
        )
        .await
        .unwrap();
    task.await.unwrap();
    assert_eq!(reply.output, "MIEN");
    assert_eq!(reply.status, collabview_core::gateway::ControlStatus::Ok);
}
