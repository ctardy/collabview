//! Exécution de contrôle par la WebSocket du noyau Jupyter (04 §3.1,
//! EXF-COL-007, jalon 5, lot A).
//!
//! Constats appliqués (CONNAISSANCES, 2026-12-11) :
//! - protocole JSON par défaut, **sans** sous-protocole
//!   (`v1.kernel.websocket.jupyter.org` est refusé par le proxy) ;
//! - jeton du proxy en en-tête **et** en paramètre
//!   `colab-runtime-proxy-token`, comme le CLI officiel ;
//! - la connexion est coupée de façon intermittente, même après un
//!   `kernel_info` réussi : une connexion **neuve** par commande, fermée
//!   ensuite ; aller-retour `kernel_info_request` / `kernel_info_reply`
//!   avant tout `execute_request` (jamais d'attente de `idle` par l'API
//!   REST) ;
//! - une coupure **avant** l'envoi d'`execute_request` (poignée de main,
//!   `kernel_info`) est réessayée avec l'attente d'ENF-COL-001, en nombre
//!   borné ; une coupure ou un délai **après** rend
//!   [`GatewayError::OutcomeUnknown`], jamais un renvoi ;
//! - poignée de main en 404 : corps HTML (page de Jupyter, noyau inconnu)
//!   → [`GatewayError::KernelNotFound`] ; corps vide (jeton du proxy
//!   refusé, 04 §3) → [`GatewayError::ProxyTokenRejected`], que le
//!   superviseur traite (décision D1 du 2026-12-12). Aucune nouvelle
//!   tentative ici dans les deux cas (décision D4).
//!
//! Choix de dépendance (fait sous le budget de taille ENF-PERF-003, retiré
//! depuis par l'ADR-011) : la poignée de main
//! passe par le client HTTP unique (`reqwest::Response::upgrade`, même TLS
//! et même garde réseau, ENF-ARC-005) ; le tramage RFC 6455 du client
//! (trames masquées, fragments, `ping`/`pong`, fermeture) est écrit ici,
//! sans bibliothèque WebSocket. Les extensions (compression) ne sont jamais
//! demandées : un bit RSV levé est une violation du protocole.
//!
//! Journal : l'hôte masqué seulement, jamais l'URL (elle porte le jeton en
//! paramètre) ni une erreur de reqwest (son texte peut citer l'URL).

use std::time::Duration;

use base64::Engine as _;
use collabview_core::gateway::{
    ControlReply, ControlSnippet, ControlStatus, GatewayError, KernelId,
};
use reqwest::Method;
use reqwest::header::{
    CONNECTION, HeaderMap, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS,
    SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;
use uuid::Uuid;

use crate::http::{
    CallCtx, Target, Transport, log_arrival_failed, log_arrival_ok, log_departure, millis,
};
use crate::jupyter::{JupyterClient, PROXY_TOKEN_HEADER};
use crate::retry::backoff_delay;

/// GUID de la poignée de main (RFC 6455 §1.3).
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Paramètre du jeton du proxy (constaté le 2026-12-11, comme le CLI
/// officiel).
pub(crate) const TOKEN_PARAM: &str = "colab-runtime-proxy-token";

/// Taille maximale d'un message reçu (fragments réunis) : les réponses
/// attendues (`kernel_info_reply`, `stream` d'un court extrait) font
/// quelques Kio ; au-delà, violation du protocole (mémoire bornée).
pub(crate) const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

/// Sortie gardée d'un extrait de contrôle ; au-delà, elle est tronquée
/// avec un `WARN` (la réponse n'est jamais la vérité, 07 §4.1).
pub(crate) const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// Corps d'une réponse de poignée de main refusée, lu pour distinguer le
/// 404 à corps vide du 404 HTML ; au-delà, il n'est pas lu.
const MAX_ERROR_BODY: usize = 64 * 1024;

/// Version du protocole de messages Jupyter annoncée.
const MESSAGE_PROTOCOL_VERSION: &str = "5.3";

/// Codes d'opération RFC 6455 utilisés.
pub(crate) mod opcode {
    pub const CONTINUATION: u8 = 0x0;
    pub const TEXT: u8 = 0x1;
    pub const BINARY: u8 = 0x2;
    pub const CLOSE: u8 = 0x8;
    pub const PING: u8 = 0x9;
    pub const PONG: u8 = 0xA;
}

/// `Sec-WebSocket-Accept` attendu pour `key` (RFC 6455 §4.2.2).
pub(crate) fn accept_key(key: &str) -> String {
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    h.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

/// Trame du client (toujours masquée, RFC 6455 §5.3), `FIN` levé.
pub(crate) fn encode_client_frame(op: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | (op & 0x0F));
    match (u8::try_from(payload.len()), u16::try_from(payload.len())) {
        (Ok(n), _) if n < 126 => out.push(0x80 | n),
        (_, Ok(n)) => {
            out.push(0x80 | 126);
            out.extend_from_slice(&n.to_be_bytes());
        }
        _ => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    out
}

/// Échec du canal WebSocket.
#[derive(Debug)]
pub(crate) enum WsError {
    /// Lecture ou écriture impossible (connexion coupée).
    Io,
    /// Trame de fermeture reçue.
    Closed,
    /// Délai dépassé.
    Timeout,
    /// Trame ou message hors protocole.
    Protocol(String),
    /// Aléa du système indisponible (masque d'une trame).
    Random,
}

impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io => f.write_str("connexion WebSocket coupée"),
            Self::Closed => f.write_str("fermeture reçue du runtime"),
            Self::Timeout => f.write_str("délai dépassé"),
            Self::Protocol(d) => write!(f, "protocole WebSocket : {d}"),
            Self::Random => f.write_str("aléa du système indisponible"),
        }
    }
}

fn random<const N: usize>() -> Result<[u8; N], WsError> {
    let mut b = [0_u8; N];
    getrandom::fill(&mut b).map_err(|_| WsError::Random)?;
    Ok(b)
}

/// Connexion WebSocket du client (tramage RFC 6455).
pub(crate) struct WsConn<S> {
    stream: S,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> WsConn<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self { stream }
    }

    async fn write_frame(&mut self, op: u8, payload: &[u8]) -> Result<(), WsError> {
        let frame = encode_client_frame(op, payload, random()?);
        self.stream
            .write_all(&frame)
            .await
            .map_err(|_| WsError::Io)?;
        self.stream.flush().await.map_err(|_| WsError::Io)
    }

    /// Envoie un message texte (une trame).
    pub(crate) async fn send_text(&mut self, text: &str) -> Result<(), WsError> {
        self.write_frame(opcode::TEXT, text.as_bytes()).await
    }

    /// Lit une trame : `(fin, opcode, charge)`.
    async fn read_frame(&mut self) -> Result<(bool, u8, Vec<u8>), WsError> {
        let mut h = [0_u8; 2];
        self.stream
            .read_exact(&mut h)
            .await
            .map_err(|_| WsError::Io)?;
        let fin = h[0] & 0x80 != 0;
        if h[0] & 0x70 != 0 {
            return Err(WsError::Protocol(
                "bit RSV levé sans extension négociée".to_owned(),
            ));
        }
        let op = h[0] & 0x0F;
        if h[1] & 0x80 != 0 {
            return Err(WsError::Protocol(
                "trame du serveur masquée (RFC 6455 §5.1)".to_owned(),
            ));
        }
        let len = match h[1] & 0x7F {
            126 => {
                let mut b = [0_u8; 2];
                self.stream
                    .read_exact(&mut b)
                    .await
                    .map_err(|_| WsError::Io)?;
                u64::from(u16::from_be_bytes(b))
            }
            127 => {
                let mut b = [0_u8; 8];
                self.stream
                    .read_exact(&mut b)
                    .await
                    .map_err(|_| WsError::Io)?;
                u64::from_be_bytes(b)
            }
            n => u64::from(n),
        };
        if op >= opcode::CLOSE && (!fin || len > 125) {
            return Err(WsError::Protocol(
                "trame de contrôle fragmentée ou longue".to_owned(),
            ));
        }
        let len = usize::try_from(len)
            .ok()
            .filter(|l| *l <= MAX_MESSAGE_BYTES)
            .ok_or_else(|| WsError::Protocol("trame trop longue".to_owned()))?;
        let mut payload = vec![0_u8; len];
        self.stream
            .read_exact(&mut payload)
            .await
            .map_err(|_| WsError::Io)?;
        Ok((fin, op, payload))
    }

    /// Message texte suivant (fragments réunis). Un `ping` reçoit son
    /// `pong` ; un `pong` est ignoré ; un message binaire (messages
    /// Jupyter avec tampons, jamais une réponse attendue ici) est lu puis
    /// ignoré ; une fermeture est rendue en [`WsError::Closed`].
    pub(crate) async fn recv_text(&mut self) -> Result<String, WsError> {
        let mut message: Option<(u8, Vec<u8>)> = None;
        loop {
            let (fin, op, payload) = self.read_frame().await?;
            match op {
                opcode::PING => self.write_frame(opcode::PONG, &payload).await?,
                opcode::PONG => {}
                opcode::CLOSE => return Err(WsError::Closed),
                opcode::TEXT | opcode::BINARY => {
                    if message.is_some() {
                        return Err(WsError::Protocol(
                            "nouveau message avant la fin du précédent".to_owned(),
                        ));
                    }
                    message = Some((op, payload));
                }
                opcode::CONTINUATION => match message.as_mut() {
                    Some((_, buf)) => {
                        if buf.len() + payload.len() > MAX_MESSAGE_BYTES {
                            return Err(WsError::Protocol("message trop long".to_owned()));
                        }
                        buf.extend_from_slice(&payload);
                    }
                    None => {
                        return Err(WsError::Protocol(
                            "fragment de continuation sans début".to_owned(),
                        ));
                    }
                },
                other => {
                    return Err(WsError::Protocol(format!(
                        "code d'opération réservé {other:#x}"
                    )));
                }
            }
            if fin && op <= opcode::BINARY {
                match message.take() {
                    Some((opcode::TEXT, buf)) => {
                        return String::from_utf8(buf)
                            .map_err(|_| WsError::Protocol("message texte non UTF-8".to_owned()));
                    }
                    Some(_) => {
                        tracing::debug!(
                            op = "kernel_exec",
                            "message binaire du noyau ignoré (tampons Jupyter)"
                        );
                    }
                    None => {}
                }
            }
        }
    }

    /// Fermeture normale (code 1000), puis fin d'écriture.
    pub(crate) async fn close(&mut self) -> Result<(), WsError> {
        self.write_frame(opcode::CLOSE, &1000_u16.to_be_bytes())
            .await?;
        self.stream.shutdown().await.map_err(|_| WsError::Io)
    }
}

/// Message Jupyter (protocole JSON par défaut de la WebSocket : un objet
/// par message, avec `channel`).
fn message(msg_id: &str, session: &str, msg_type: &str, content: &Value) -> Result<String, String> {
    let date = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|e| format!("date du message : {e}"))?;
    Ok(json!({
        "header": {
            "msg_id": msg_id,
            "msg_type": msg_type,
            "username": "collabview",
            "session": session,
            "date": date,
            "version": MESSAGE_PROTOCOL_VERSION,
        },
        "parent_header": {},
        "metadata": {},
        "content": content,
        "channel": "shell",
        "buffers": [],
    })
    .to_string())
}

/// Message Jupyter reçu (champs utilisés).
struct Received {
    msg_type: String,
    parent_id: Option<String>,
    content: Value,
}

fn parse(text: &str) -> Result<Received, String> {
    let v: Value = serde_json::from_str(text)
        .map_err(|e| format!("message JSON illisible ({:?})", e.classify()))?;
    let msg_type = v
        .pointer("/header/msg_type")
        .and_then(Value::as_str)
        .ok_or("message sans header.msg_type")?
        .to_owned();
    let parent_id = v
        .pointer("/parent_header/msg_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(Received {
        msg_type,
        parent_id,
        content: v.get("content").cloned().unwrap_or(Value::Null),
    })
}

/// Échec d'une tentative.
enum Fail {
    /// Avant l'envoi d'`execute_request` : rien n'a été exécuté.
    Before {
        error: GatewayError,
        retry: bool,
        code: &'static str,
    },
    /// Après le début de l'envoi d'`execute_request` : issue inconnue.
    After { detail: String },
}

fn before_ws(e: &WsError) -> Fail {
    match e {
        WsError::Io | WsError::Closed => Fail::Before {
            error: GatewayError::Unreachable { http_status: None },
            retry: true,
            code: "RUNTIME_UNREACHABLE",
        },
        WsError::Timeout => Fail::Before {
            error: GatewayError::Timeout,
            retry: false,
            code: "TIMEOUT",
        },
        WsError::Protocol(d) => Fail::Before {
            error: GatewayError::ContractViolation { detail: d.clone() },
            retry: false,
            code: "RUNTIME_CONTRACT_VIOLATION",
        },
        WsError::Random => Fail::Before {
            error: GatewayError::LocalTransfer {
                detail: "aléa du système indisponible".to_owned(),
            },
            retry: false,
            code: "TRANSFER_LOCAL_IO",
        },
    }
}

async fn within<T>(
    deadline: Instant,
    f: impl std::future::Future<Output = Result<T, WsError>>,
) -> Result<T, WsError> {
    tokio::time::timeout_at(deadline, f)
        .await
        .unwrap_or(Err(WsError::Timeout))
}

fn valid_kernel_id(k: &KernelId) -> bool {
    !k.0.is_empty()
        && k.0.len() <= 128
        && k.0.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl JupyterClient {
    /// Poignée de main de la WebSocket du noyau (une tentative).
    async fn ws_handshake(
        &self,
        kernel: &KernelId,
        deadline: Instant,
        ctx: &CallCtx<'_>,
        request_id: Uuid,
        attempt: u32,
    ) -> Result<WsConn<reqwest::Upgraded>, Fail> {
        let contract = |detail: &str| Fail::Before {
            error: GatewayError::ContractViolation {
                detail: detail.to_owned(),
            },
            retry: false,
            code: "RUNTIME_CONTRACT_VIOLATION",
        };
        let mut url = self
            .url(&["api", "kernels", &kernel.0, "channels"])
            .map_err(|error| Fail::Before {
                error,
                retry: false,
                code: "RUNTIME_CONTRACT_VIOLATION",
            })?;
        url.query_pairs_mut()
            .append_pair(TOKEN_PARAM, self.token.expose_secret());
        let key = base64::engine::general_purpose::STANDARD
            .encode(random::<16>().map_err(|e| before_ws(&e))?);
        let mut req = reqwest::Request::new(Method::GET, url);
        let mut token = HeaderValue::from_str(self.token.expose_secret())
            .map_err(|_| contract("jeton du proxy non représentable en en-tête"))?;
        token.set_sensitive(true);
        let h = req.headers_mut();
        h.insert(PROXY_TOKEN_HEADER, token);
        h.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
        h.insert(UPGRADE, HeaderValue::from_static("websocket"));
        h.insert(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"));
        h.insert(
            SEC_WEBSOCKET_KEY,
            HeaderValue::from_str(&key).map_err(|_| contract("clé de poignée de main"))?,
        );
        log_departure(ctx, request_id, attempt);
        let t0 = Instant::now();
        let failed = |status: Option<u16>, transport: Option<Transport>, code, warn| {
            log_arrival_failed(
                ctx,
                request_id,
                attempt,
                status,
                transport,
                millis(t0.elapsed()),
                code,
                warn,
            );
        };
        let resp = match tokio::time::timeout_at(deadline, self.client.execute(req)).await {
            Err(_) => {
                failed(None, Some(Transport::Timeout), "TIMEOUT", false);
                return Err(before_ws(&WsError::Timeout));
            }
            Ok(Err(e)) => {
                let t = if e.is_timeout() {
                    Transport::Timeout
                } else {
                    Transport::Network
                };
                failed(None, Some(t), "RUNTIME_UNREACHABLE", true);
                return Err(Fail::Before {
                    error: if e.is_timeout() {
                        GatewayError::Timeout
                    } else {
                        GatewayError::Unreachable { http_status: None }
                    },
                    retry: true,
                    code: "RUNTIME_UNREACHABLE",
                });
            }
            Ok(Ok(r)) => r,
        };
        let status = resp.status().as_u16();
        if status != 101 {
            let mut body = Vec::new();
            let mut resp = resp;
            let read = tokio::time::timeout_at(deadline, async {
                while let Some(part) = resp.chunk().await? {
                    if body.len() < MAX_ERROR_BODY {
                        body.extend_from_slice(&part);
                    }
                }
                Ok::<_, reqwest::Error>(())
            })
            .await;
            if !matches!(read, Ok(Ok(()))) {
                failed(Some(status), None, "RUNTIME_UNREACHABLE", true);
                return Err(Fail::Before {
                    error: GatewayError::Unreachable {
                        http_status: Some(status),
                    },
                    retry: true,
                    code: "RUNTIME_UNREACHABLE",
                });
            }
            let (error, retry, code) = match status {
                404 if body.is_empty() => (
                    GatewayError::ProxyTokenRejected,
                    false,
                    "RUNTIME_PROXY_TOKEN_REJECTED",
                ),
                404 => (
                    GatewayError::KernelNotFound,
                    false,
                    "RUNTIME_KERNEL_NOT_FOUND",
                ),
                500 | 502 | 503 | 504 => (
                    GatewayError::Unreachable {
                        http_status: Some(status),
                    },
                    true,
                    "RUNTIME_UNREACHABLE",
                ),
                s => (
                    GatewayError::Rejected { http_status: s },
                    false,
                    "RUNTIME_REJECTED",
                ),
            };
            failed(Some(status), None, code, true);
            return Err(Fail::Before { error, retry, code });
        }
        if let Some(problem) = handshake_problem(resp.headers(), &key) {
            failed(Some(status), None, "RUNTIME_CONTRACT_VIOLATION", false);
            return Err(contract(&format!(
                "poignée de main WebSocket non conforme : {problem}"
            )));
        }
        match tokio::time::timeout_at(deadline, resp.upgrade()).await {
            Ok(Ok(up)) => {
                log_arrival_ok(ctx, request_id, attempt, Some(status), millis(t0.elapsed()));
                Ok(WsConn::new(up))
            }
            Ok(Err(_)) => {
                failed(
                    Some(status),
                    Some(Transport::Network),
                    "RUNTIME_UNREACHABLE",
                    true,
                );
                Err(before_ws(&WsError::Io))
            }
            Err(_) => {
                failed(Some(status), Some(Transport::Timeout), "TIMEOUT", false);
                Err(before_ws(&WsError::Timeout))
            }
        }
    }

    /// Une tentative : connexion neuve, `kernel_info`, puis l'extrait.
    async fn ws_attempt(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        deadline: Instant,
        ctx: &CallCtx<'_>,
        request_id: Uuid,
        attempt: u32,
    ) -> Result<ControlReply, Fail> {
        let mut ws = self
            .ws_handshake(kernel, deadline, ctx, request_id, attempt)
            .await?;
        let session = Uuid::new_v4().to_string();
        let info_id = Uuid::new_v4().to_string();
        let info = message(&info_id, &session, "kernel_info_request", &json!({}))
            .map_err(|d| before_ws(&WsError::Protocol(d)))?;
        within(deadline, ws.send_text(&info))
            .await
            .map_err(|e| before_ws(&e))?;
        loop {
            let text = within(deadline, ws.recv_text())
                .await
                .map_err(|e| before_ws(&e))?;
            let m = parse(&text).map_err(|d| before_ws(&WsError::Protocol(d)))?;
            if m.msg_type == "kernel_info_reply" && m.parent_id.as_deref() == Some(&info_id) {
                break;
            }
        }
        if Instant::now() >= deadline {
            return Err(before_ws(&WsError::Timeout));
        }
        let exec_id = Uuid::new_v4().to_string();
        let exec = message(
            &exec_id,
            &session,
            "execute_request",
            &json!({
                "code": code.0,
                "silent": false,
                "store_history": false,
                "user_expressions": {},
                "allow_stdin": false,
                "stop_on_error": true,
            }),
        )
        .map_err(|d| before_ws(&WsError::Protocol(d)))?;
        // Frontière d'EXF-COL-007 : dès le premier octet d'`execute_request`
        // écrit, toute coupure laisse l'issue inconnue.
        tracing::debug!(
            %request_id,
            op = "kernel_exec",
            attempt,
            host = self.host.as_str(),
            "execute_request envoyé"
        );
        within(deadline, ws.send_text(&exec))
            .await
            .map_err(|e| Fail::After {
                detail: format!("envoi : {e}"),
            })?;
        let mut output = Output::default();
        let mut status: Option<ControlStatus> = None;
        let mut idle = false;
        // Fin : `execute_reply` (canal shell) **et** `status: idle` (iopub)
        // du même parent, qui garantit que toute la sortie est arrivée.
        let status = loop {
            if idle && let Some(s) = status.take() {
                break s;
            }
            let text = within(deadline, ws.recv_text())
                .await
                .map_err(|e| Fail::After {
                    detail: format!("réception : {e}"),
                })?;
            let m = parse(&text).map_err(|detail| Fail::After { detail })?;
            if m.parent_id.as_deref() != Some(&exec_id) {
                continue;
            }
            match m.msg_type.as_str() {
                "stream" => {
                    let t = m.content.get("text").and_then(Value::as_str).unwrap_or("");
                    if output.push(t, MAX_OUTPUT_BYTES) {
                        tracing::warn!(
                            %request_id,
                            op = "kernel_exec",
                            host = self.host.as_str(),
                            max_bytes = MAX_OUTPUT_BYTES,
                            "sortie de l'extrait de contrôle tronquée"
                        );
                    }
                }
                "execute_reply" => {
                    status =
                        Some(reply_status(&m.content).map_err(|detail| Fail::After { detail })?);
                }
                "status" => {
                    idle = m.content.get("execution_state").and_then(Value::as_str) == Some("idle");
                }
                _ => {}
            }
        };
        if let Err(e) = ws.close().await {
            // La réponse est complète : la fermeture n'en change pas
            // l'issue (le serveur ferme de toute façon).
            tracing::debug!(
                %request_id,
                op = "kernel_exec",
                host = self.host.as_str(),
                error = %e,
                "fermeture de la WebSocket incomplète après la réponse"
            );
        }
        Ok(ControlReply {
            output: output.text,
            status,
        })
    }

    /// Exécution de contrôle (port `RuntimeSession::exec_control`).
    pub(crate) async fn ws_exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, GatewayError> {
        if !valid_kernel_id(kernel) {
            return Err(GatewayError::InvalidPath {
                path: kernel.0.clone(),
                rule: "identifiant de noyau : lettres, chiffres et tirets",
            });
        }
        let deadline = Instant::now() + timeout;
        let request_id = Uuid::new_v4();
        let ctx = CallCtx {
            op: "kernel_ws_connect",
            target: Target::Runtime { host: &self.host },
            idempotent: false,
            timeout,
            policy: self.config.retry,
            deadline: None,
        };
        let mut attempt: u32 = 1;
        let mut retry_index: u32 = 0;
        loop {
            match self
                .ws_attempt(kernel, code, deadline, &ctx, request_id, attempt)
                .await
            {
                Ok(reply) => {
                    tracing::info!(
                        %request_id,
                        op = "kernel_exec",
                        attempt,
                        host = self.host.as_str(),
                        status = match &reply.status {
                            ControlStatus::Ok => "ok",
                            ControlStatus::Error { .. } => "error",
                            ControlStatus::Aborted => "aborted",
                        },
                        "exécution de contrôle terminée"
                    );
                    return Ok(reply);
                }
                Err(Fail::After { detail }) => {
                    tracing::warn!(
                        %request_id,
                        op = "kernel_exec",
                        attempt,
                        host = self.host.as_str(),
                        error_code = "RUNTIME_EXEC_OUTCOME_UNKNOWN",
                        detail = detail.as_str(),
                        "coupure après l'envoi d'execute_request : issue inconnue, aucun renvoi (EXF-COL-007)"
                    );
                    return Err(GatewayError::OutcomeUnknown);
                }
                Err(Fail::Before {
                    error,
                    retry: false,
                    code,
                }) => {
                    tracing::warn!(
                        %request_id,
                        op = "kernel_exec",
                        attempt,
                        host = self.host.as_str(),
                        error_code = code,
                        error = %error,
                        "exécution de contrôle refusée avant l'envoi : aucune nouvelle tentative"
                    );
                    return Err(error);
                }
                Err(Fail::Before {
                    error,
                    retry: true,
                    code,
                }) => {
                    let wait =
                        backoff_delay(&self.config.retry, retry_index, fastrand::f64(), None);
                    retry_index += 1;
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if attempt >= self.config.retry.max_attempts || remaining <= wait {
                        tracing::error!(
                            %request_id,
                            op = "kernel_exec",
                            attempts = attempt,
                            host = self.host.as_str(),
                            error_code = code,
                            error = %error,
                            "connexions au noyau épuisées avant l'envoi d'execute_request"
                        );
                        return Err(error);
                    }
                    attempt += 1;
                    tracing::warn!(
                        %request_id,
                        metric = "retry",
                        op = "kernel_ws_connect",
                        attempt,
                        wait_ms = millis(wait),
                        error_code = code,
                        "coupure avant l'envoi d'execute_request : nouvelle connexion"
                    );
                    tokio::time::sleep(wait).await;
                }
            }
        }
    }
}

/// Sortie gardée d'un extrait : toujours un **préfixe exact** de la vraie
/// sortie, rempli jusqu'à la limite puis figé (jamais de trou au milieu).
#[derive(Default)]
struct Output {
    text: String,
    truncated: bool,
}

impl Output {
    /// Ajoute `t` dans la limite de `max` octets ; rend `true` au premier
    /// dépassement (à journaliser une seule fois).
    fn push(&mut self, t: &str, max: usize) -> bool {
        if self.truncated {
            return false;
        }
        if self.text.len() + t.len() <= max {
            self.text.push_str(t);
            return false;
        }
        self.text
            .push_str(utf8_prefix(t, max.saturating_sub(self.text.len())));
        self.truncated = true;
        true
    }
}

/// Plus long préfixe de `s` d'au plus `max` octets, coupé sur une
/// frontière de caractère UTF-8.
fn utf8_prefix(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Contrôle de la réponse 101 par le client (RFC 6455 §4.1, points 2 à
/// 6), avant tout envoi : `Upgrade: websocket` ; `Connection` portant le
/// jeton `upgrade` (liste séparée par des virgules, casse ignorée, sur
/// toutes les lignes de l'en-tête) ; `Sec-WebSocket-Accept` exact ; aucun
/// sous-protocole ni aucune extension, puisque le client n'en demande
/// aucun (le proxy refuse le sous-protocole, 04 §3.1). Un en-tête présent
/// mais illisible compte comme présent. Rend le premier écart.
pub(crate) fn handshake_problem(h: &HeaderMap, key: &str) -> Option<&'static str> {
    let text = |name| h.get(name).and_then(|v: &HeaderValue| v.to_str().ok());
    if !text(UPGRADE).is_some_and(|u| u.trim().eq_ignore_ascii_case("websocket")) {
        return Some("Upgrade: websocket attendu");
    }
    let connection_upgrade = h.get_all(CONNECTION).iter().any(|v| {
        v.to_str().is_ok_and(|c| {
            c.split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
        })
    });
    if !connection_upgrade {
        return Some("Connection sans le jeton upgrade");
    }
    if text(SEC_WEBSOCKET_ACCEPT) != Some(accept_key(key).as_str()) {
        return Some("Sec-WebSocket-Accept absent ou faux");
    }
    if h.contains_key(SEC_WEBSOCKET_PROTOCOL) {
        return Some("sous-protocole non demandé");
    }
    if h.contains_key(SEC_WEBSOCKET_EXTENSIONS) {
        return Some("extension non demandée");
    }
    None
}

/// Statut d'`execute_reply` (`content.status`).
fn reply_status(content: &Value) -> Result<ControlStatus, String> {
    let s = |k: &str| content.get(k).and_then(Value::as_str).map(str::to_owned);
    match s("status").as_deref() {
        Some("ok") => Ok(ControlStatus::Ok),
        Some("error") => match (s("ename"), s("evalue")) {
            (Some(ename), Some(evalue)) => Ok(ControlStatus::Error { ename, evalue }),
            _ => Err("execute_reply en erreur sans ename/evalue".to_owned()),
        },
        Some("aborted") => Ok(ControlStatus::Aborted),
        _ => Err("execute_reply : status inconnu".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6455 §1.3 : exemple de la poignée de main.
    #[test]
    fn exf_col_007_accept_key_matches_rfc_6455_example() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    /// RFC 6455 §5.7 : « Hello » masqué.
    #[test]
    fn exf_col_007_masked_frame_matches_rfc_6455_example() {
        assert_eq!(
            encode_client_frame(opcode::TEXT, b"Hello", [0x37, 0xfa, 0x21, 0x3d]),
            vec![
                0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58
            ]
        );
        let long = encode_client_frame(opcode::TEXT, &[0; 300], [0; 4]);
        assert_eq!(&long[..4], &[0x81, 0xFE, 0x01, 0x2C]);
        let huge = encode_client_frame(opcode::BINARY, &vec![0; 70_000], [0; 4]);
        assert_eq!(&huge[..2], &[0x82, 0xFF]);
        assert_eq!(&huge[2..10], &70_000_u64.to_be_bytes());
    }

    async fn feed(bytes: Vec<u8>) -> Result<String, WsError> {
        let (client, mut server) = tokio::io::duplex(1 << 20);
        server.write_all(&bytes).await.unwrap();
        drop(server);
        WsConn::new(client).recv_text().await
    }

    #[tokio::test]
    async fn exf_col_007_fragments_are_joined_and_ping_is_answered() {
        // « Hel » (texte, sans FIN), ping, « lo » (continuation, FIN).
        let mut b = vec![0x01, 0x03];
        b.extend_from_slice(b"Hel");
        b.extend_from_slice(&[0x89, 0x00]);
        b.extend_from_slice(&[0x80, 0x02]);
        b.extend_from_slice(b"lo");
        let (client, mut server) = tokio::io::duplex(1 << 16);
        server.write_all(&b).await.unwrap();
        let mut ws = WsConn::new(client);
        assert_eq!(ws.recv_text().await.unwrap(), "Hello");
        let mut pong = [0_u8; 6];
        server.read_exact(&mut pong).await.unwrap();
        assert_eq!(pong[0], 0x8A, "pong");
        assert_eq!(pong[1], 0x80, "masqué, vide");
    }

    #[tokio::test]
    async fn exf_col_007_protocol_violations_are_refused() {
        // Trame masquée du serveur.
        assert!(matches!(
            feed(vec![0x81, 0x81, 0, 0, 0, 0, b'a']).await,
            Err(WsError::Protocol(_))
        ));
        // Bit RSV (compression non négociée).
        assert!(matches!(
            feed(vec![0xC1, 0x01, b'a']).await,
            Err(WsError::Protocol(_))
        ));
        // Continuation sans début.
        assert!(matches!(
            feed(vec![0x80, 0x01, b'a']).await,
            Err(WsError::Protocol(_))
        ));
        // Trame trop longue.
        let mut big = vec![0x81, 0x7F];
        big.extend_from_slice(&((MAX_MESSAGE_BYTES as u64) + 1).to_be_bytes());
        assert!(matches!(feed(big).await, Err(WsError::Protocol(_))));
        // Fermeture et coupure.
        assert!(matches!(feed(vec![0x88, 0x00]).await, Err(WsError::Closed)));
        assert!(matches!(
            feed(vec![0x81, 0x05, b'a']).await,
            Err(WsError::Io)
        ));
        // Texte non UTF-8.
        assert!(matches!(
            feed(vec![0x81, 0x01, 0xFF]).await,
            Err(WsError::Protocol(_))
        ));
    }

    /// Serveur qui écrit `bytes` en tâche de fond (corps plus grands que
    /// le tampon du canal), puis reste ouvert.
    async fn feed_big(bytes: Vec<u8>) -> Result<String, WsError> {
        let (client, mut server) = tokio::io::duplex(1 << 16);
        let writer = tokio::spawn(async move {
            // Le client s'arrête avant la fin sur une erreur : écriture
            // interrompue attendue, sans effet sur le test.
            let _ignored = server.write_all(&bytes).await;
            // Serveur gardé ouvert (le `pong` du client doit pouvoir
            // s'écrire) jusqu'à l'arrêt de la tâche.
            std::future::pending::<()>().await;
        });
        let r = WsConn::new(client).recv_text().await;
        writer.abort();
        r
    }

    fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![first];
        if payload.len() < 126 {
            out.push(u8::try_from(payload.len()).unwrap());
        } else if let Ok(n) = u16::try_from(payload.len()) {
            out.push(126);
            out.extend_from_slice(&n.to_be_bytes());
        } else {
            out.push(127);
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    /// RFC 6455 §5.5 : trame de contrôle sans FIN, ou de plus de 125
    /// octets → violation (y compris un `ping` qui aurait reçu un `pong`).
    #[tokio::test]
    async fn exf_col_007_fragmented_or_long_control_frames_are_refused() {
        assert!(matches!(
            feed(vec![0x09, 0x00]).await,
            Err(WsError::Protocol(_))
        ));
        assert!(matches!(
            feed(frame(0x89, &[0; 126])).await,
            Err(WsError::Protocol(_))
        ));
        assert!(matches!(
            feed(frame(0x88, &[0; 126])).await,
            Err(WsError::Protocol(_))
        ));
        // Témoin : `ping` de 125 octets puis texte → accepté.
        let mut ok = frame(0x89, &[0; 125]);
        ok.extend(frame(0x81, b"x"));
        assert_eq!(feed_big(ok).await.unwrap(), "x");
    }

    /// Plafond du message **assemblé** (4 Mio) : deux fragments
    /// chacun sous le plafond, ensemble au-dessus → violation ; témoin à
    /// exactement 4 Mio accepté.
    #[tokio::test]
    async fn exf_col_007_assembled_message_is_capped() {
        let half = MAX_MESSAGE_BYTES / 2;
        let mut over = frame(0x01, &vec![b'a'; half]);
        over.extend(frame(0x80, &vec![b'a'; half + 1]));
        assert!(matches!(feed_big(over).await, Err(WsError::Protocol(_))));
        let mut at = frame(0x01, &vec![b'a'; half]);
        at.extend(frame(0x80, &vec![b'a'; half]));
        assert_eq!(feed_big(at).await.unwrap().len(), MAX_MESSAGE_BYTES);
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    /// RFC 6455 §4.1 : contrôle de la réponse 101, chaque écart seul.
    #[test]
    fn exf_col_007_handshake_response_is_checked() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let acc = accept_key(key);
        let base = [
            ("upgrade", "websocket"),
            ("connection", "keep-alive, Upgrade"),
            ("sec-websocket-accept", acc.as_str()),
        ];
        assert_eq!(handshake_problem(&headers(&base), key), None);
        // `Connection` sur deux lignes : le jeton est trouvé.
        let two = headers(&[
            ("upgrade", "WebSocket"),
            ("connection", "keep-alive"),
            ("connection", "upgrade"),
            ("sec-websocket-accept", acc.as_str()),
        ]);
        assert_eq!(handshake_problem(&two, key), None);
        let mut proto = base.to_vec();
        proto.push(("sec-websocket-protocol", "v1.kernel.websocket.jupyter.org"));
        assert_eq!(
            handshake_problem(&headers(&proto), key),
            Some("sous-protocole non demandé")
        );
        let mut ext = base.to_vec();
        ext.push(("sec-websocket-extensions", "permessage-deflate"));
        assert_eq!(
            handshake_problem(&headers(&ext), key),
            Some("extension non demandée")
        );
        let no_conn = headers(&[base[0], ("connection", "upgraded"), base[2]]);
        assert!(handshake_problem(&no_conn, key).is_some());
        let no_up = headers(&[("upgrade", "h2c"), base[1], base[2]]);
        assert!(handshake_problem(&no_up, key).is_some());
        let bad_acc = headers(&[base[0], base[1], ("sec-websocket-accept", "x")]);
        assert!(handshake_problem(&bad_acc, key).is_some());
    }

    /// Sortie tronquée : préfixe exact **jusqu'à la limite** (coupé sur une
    /// frontière UTF-8), puis plus rien ; un seul signal de dépassement.
    #[test]
    fn exf_col_007_truncated_output_is_the_exact_prefix_up_to_the_limit() {
        let mut o = Output::default();
        assert!(!o.push("abcd", 10));
        assert!(o.push("efghijXY", 10), "premier dépassement signalé");
        assert_eq!(o.text, "abcdefghij");
        assert!(!o.push("k", 10), "signalé une seule fois");
        assert!(!o.push("", 10));
        assert_eq!(o.text, "abcdefghij");
        // « é » fait 2 octets : coupé avant, jamais au milieu.
        let mut u = Output::default();
        assert!(u.push("abcé", 4));
        assert_eq!(u.text, "abc");
        assert!(!u.push("d", 4), "rien après la troncature");
        assert_eq!(u.text, "abc");
    }

    #[test]
    fn exf_col_007_reply_status_is_read_never_invented() {
        assert_eq!(
            reply_status(&json!({"status": "ok"})),
            Ok(ControlStatus::Ok)
        );
        assert_eq!(
            reply_status(&json!({"status": "error", "ename": "E", "evalue": "v"})),
            Ok(ControlStatus::Error {
                ename: "E".to_owned(),
                evalue: "v".to_owned()
            })
        );
        assert_eq!(
            reply_status(&json!({"status": "aborted"})),
            Ok(ControlStatus::Aborted)
        );
        assert!(reply_status(&json!({"status": "error"})).is_err());
        assert!(reply_status(&json!({})).is_err());
    }
}
