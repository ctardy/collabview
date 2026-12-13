//! Client Jupyter d'un runtime, à travers le proxy Colab (04 §3) : status,
//! contents (dossier, envoi en flux par morceaux, liste, suppression),
//! files avec `Range` (lecture et téléchargement en flux), noyau
//! (`POST /api/kernels`) et exécution de contrôle par la WebSocket du
//! noyau (`jupyter_ws.rs`). L'adaptateur complet du port `RuntimeSession`
//! (résolution d'un `RuntimeName` en `connectionInfo`, rafraîchissement du
//! jeton court) est le `RuntimeSupervisor` de `collabview-engine`.
//!
//! Constats réels appliqués (CONNAISSANCES) :
//! - jeton en en-tête `X-Colab-Runtime-Proxy-Token` sur chaque requête ;
//! - racine de `contents` = `/` : chemins explicites relatifs à la racine
//!   (ex. `content/collabview/...`), sans `/` initial ;
//! - 404 avec corps vide = jeton du proxy refusé ; 404 avec corps (page
//!   HTML) = fichier absent : ce critère direct remplace l'appel de contrôle
//!   `GET /api/status` d'EXF-COL-006 (clause de remplacement de l'exigence) ;
//! - `Range` → 206, sans s'appuyer sur `Content-Range` (non relevé) ;
//!   `chunk: 1` écrase, les morceaux suivants s'ajoutent ;
//! - l'état d'un noyau n'est **jamais** lu par `GET /api/kernels/{id}`
//!   (500 juste après la fermeture d'une WebSocket, constaté le
//!   2026-12-11) : aucune requête de ce client ne l'appelle.
//!
//! Le limiteur REST ne s'applique jamais ici (ENF-COL-005). Les requêtes
//! idempotentes (GET, PUT en une seule requête) sont relancées
//! (ENF-COL-001) ; un morceau d'envoi, une création de noyau et une
//! suppression ne le sont jamais (ENF-COL-002) : l'envoi entier recommence
//! au morceau 1 (EXF-COL-014).

use collabview_core::SecretString;
use collabview_core::colab::ConnectionInfo;
use collabview_core::gateway::{
    BytesSource, ControlReply, ControlSnippet, DownloadSink, GatewayError, KernelId, ProgressSink,
    RemoteEntry, RemoteEntryKind, RemotePath, UploadSource,
};
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue, RANGE};
use reqwest::{Method, Url};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

use crate::config::ClientConfig;
use crate::endpoint::{BuildKind, ClientBuildError, check_runtime_url, log_host};
use crate::http::{
    CallCtx, HttpFactory, PrepareFuture, Prepared, Reply, Target, Transport, Verdict, execute,
    log_arrival_failed, log_arrival_ok, log_departure, millis,
};
use crate::retry::backoff_delay;
use crate::transfer::{ProgressMeter, ensure_exhausted, file_body, read_exact, record_transfer};

/// En-tête du jeton du proxy (schéma `ConnectionInfo` du contrat).
pub(crate) const PROXY_TOKEN_HEADER: HeaderName =
    HeaderName::from_static("x-colab-runtime-proxy-token");

/// Noyau demandé à la création : le noyau par défaut constaté le
/// 2026-12-11 (CONNAISSANCES, `GET /api/kernelspecs`).
pub const KERNEL_NAME: &str = "python3";

/// Corps d'une réponse en erreur lu pour la classer (404 vide ou HTML).
const MAX_ERROR_BODY: usize = 64 * 1024;

/// Client Jupyter d'un runtime. Ni l'URL ni le jeton ne sont affichés
/// (`Debug` et les journaux montrent l'hôte masqué de [`log_host`]).
pub struct JupyterClient {
    pub(crate) client: reqwest::Client,
    base: Url,
    pub(crate) host: String,
    pub(crate) token: SecretString,
    pub(crate) config: ClientConfig,
}

impl std::fmt::Debug for JupyterClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JupyterClient")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// Requête Jupyter à exécuter.
struct JCall<'a> {
    op: &'static str,
    method: Method,
    segments: &'a [&'a str],
    /// Corps partagé sans copie entre les tentatives.
    body: Option<bytes::Bytes>,
    range: Option<String>,
    idempotent: bool,
    timeout: Duration,
}

/// Modèle `contents` de Jupyter (champs utilisés).
#[derive(Deserialize)]
struct WireModel {
    #[serde(rename = "type")]
    kind: Option<String>,
    path: Option<String>,
    size: Option<u64>,
    content: Option<Vec<WireModel>>,
}

/// Modèle d'un noyau (`POST /api/kernels`, standard Jupyter ; champ
/// utilisé).
#[derive(Deserialize)]
struct WireKernel {
    id: Option<String>,
}

fn contract(detail: impl Into<String>) -> GatewayError {
    GatewayError::ContractViolation {
        detail: detail.into(),
    }
}

/// Segments d'un chemin relatif à la racine `/` ; `allow_root` admet le
/// chemin vide (liste de la racine).
fn segments(path: &RemotePath, allow_root: bool) -> Result<Vec<&str>, GatewayError> {
    let invalid = |rule| GatewayError::InvalidPath {
        path: path.0.clone(),
        rule,
    };
    if path.0.is_empty() {
        return if allow_root {
            Ok(Vec::new())
        } else {
            Err(invalid("chemin vide"))
        };
    }
    if path.0.starts_with('/') {
        return Err(invalid("chemin relatif à la racine `/`, sans `/` initial"));
    }
    let segs: Vec<&str> = path.0.split('/').collect();
    if segs.iter().any(|s| s.is_empty()) {
        return Err(invalid("segment vide"));
    }
    if segs.iter().any(|s| *s == "." || *s == "..") {
        return Err(invalid("segments `.` et `..` interdits"));
    }
    Ok(segs)
}

/// Classement d'une réponse en erreur (04 §4) : `(erreur, relançable,
/// code, niveau WARN)`.
fn classify_status(status: u16, body_empty: bool) -> (GatewayError, bool, &'static str, bool) {
    match status {
        // Plage hors du fichier : comportement NON OBSERVÉ à travers le proxy
        // (standard de Jupyter Server) ; erreur explicite, jamais de contenu
        // vide qui masquerait un fichier tronqué ou remplacé.
        416 => (
            GatewayError::RangeNotSatisfiable,
            false,
            "RUNTIME_RANGE_NOT_SATISFIABLE",
            false,
        ),
        404 if body_empty => (
            GatewayError::ProxyTokenRejected,
            false,
            "RUNTIME_PROXY_TOKEN_REJECTED",
            true,
        ),
        404 => (
            GatewayError::FileNotFound,
            false,
            "RUNTIME_FILE_NOT_FOUND",
            true,
        ),
        s @ (500 | 502 | 503 | 504) => (
            GatewayError::Unreachable {
                http_status: Some(s),
            },
            true,
            "RUNTIME_UNREACHABLE",
            true,
        ),
        s => (
            GatewayError::Rejected { http_status: s },
            false,
            "RUNTIME_REJECTED",
            false,
        ),
    }
}

/// Code d'erreur journalisé (`error_code`) d'une [`GatewayError`] : les
/// mêmes codes que le classement des tentatives et que `collabview-app`
/// (`ErrorCode`). `InvalidPath` n'a pas de code propre (refus local avant
/// tout appel) : `None`, jamais un code inventé.
fn error_code(e: &GatewayError) -> Option<&'static str> {
    Some(match e {
        GatewayError::FileNotFound => "RUNTIME_FILE_NOT_FOUND",
        GatewayError::ProxyTokenRejected => "RUNTIME_PROXY_TOKEN_REJECTED",
        GatewayError::Timeout => "TIMEOUT",
        GatewayError::Unreachable { .. } => "RUNTIME_UNREACHABLE",
        GatewayError::RangeNotSatisfiable => "RUNTIME_RANGE_NOT_SATISFIABLE",
        GatewayError::Rejected { .. } => "RUNTIME_REJECTED",
        GatewayError::ContractViolation { .. } => "RUNTIME_CONTRACT_VIOLATION",
        GatewayError::OutcomeUnknown => "RUNTIME_EXEC_OUTCOME_UNKNOWN",
        GatewayError::KernelNotFound => "RUNTIME_KERNEL_NOT_FOUND",
        GatewayError::LocalTransfer { .. } => "TRANSFER_LOCAL_IO",
        GatewayError::NotImplemented { .. } => "RUNTIME_OP_NOT_IMPLEMENTED",
        GatewayError::InvalidPath { .. } => return None,
    })
}

/// Classement d'une tentative (04 §4).
fn judge<T>(
    outcome: Result<Reply, Transport>,
    ok: impl FnOnce(Reply) -> Result<T, GatewayError>,
) -> Verdict<T, GatewayError> {
    let reply = match outcome {
        Err(Transport::Timeout) => {
            return Verdict::Retry {
                code: "TIMEOUT",
                error: GatewayError::Timeout,
                retry_after: None,
            };
        }
        Err(Transport::Network) => {
            return Verdict::Retry {
                code: "RUNTIME_UNREACHABLE",
                error: GatewayError::Unreachable { http_status: None },
                retry_after: None,
            };
        }
        Ok(r) => r,
    };
    if (200..=299).contains(&reply.status) {
        return match ok(reply) {
            Ok(v) => Verdict::Done(v),
            Err(e) => Verdict::Fail {
                code: "RUNTIME_CONTRACT_VIOLATION",
                error: e,
                warn: false,
            },
        };
    }
    match classify_status(reply.status, reply.body.is_empty()) {
        (error, true, code, _) => Verdict::Retry {
            code,
            error,
            retry_after: reply.retry_after(),
        },
        (error, false, code, warn) => Verdict::Fail { code, error, warn },
    }
}

/// Issue d'une tentative de téléchargement en flux.
enum Streamed {
    /// Réponse 206 lue jusqu'au bout.
    Done,
    /// Réponse en erreur (statut, corps vide ?).
    Status(u16, bool),
    /// Coupure ou délai, avant ou pendant le corps.
    Transport(Transport),
    /// Écriture locale impossible (jamais relancée).
    Local(GatewayError),
    /// Corps plus long que la plage, ou 200 (plage ignorée).
    Contract(&'static str),
}

impl JupyterClient {
    /// Client pour la `connectionInfo` d'un runtime.
    ///
    /// # Errors
    /// URL illisible, ou refusée par la garde réseau (ENF-COL-011).
    pub fn new(
        http: &HttpFactory,
        conn: &ConnectionInfo,
        config: ClientConfig,
    ) -> Result<Self, ClientBuildError> {
        // Le message d'erreur ne reprend jamais l'URL (authentifiée).
        let base = Url::parse(conn.url.expose_secret())
            .map_err(|e| ClientBuildError::InvalidUrl(format!("connectionInfo.url : {e}")))?;
        check_runtime_url(BuildKind::current(), &base)?;
        // Hôte journalisable : sous-domaine du runtime masqué (CONNAISSANCES).
        let host = log_host(&base);
        Ok(Self {
            client: http.client.clone(),
            base,
            host,
            token: conn.token.clone(),
            config,
        })
    }

    pub(crate) fn url(&self, segments: &[&str]) -> Result<Url, GatewayError> {
        let mut url = self.base.clone();
        url.set_query(None);
        url.path_segments_mut()
            .map_err(|()| contract("connectionInfo.url ne peut pas porter de chemin"))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    fn request(
        &self,
        method: Method,
        url: Url,
        range: Option<&str>,
    ) -> Result<reqwest::Request, GatewayError> {
        let mut req = reqwest::Request::new(method, url);
        let mut token = HeaderValue::from_str(self.token.expose_secret())
            .map_err(|_| contract("jeton du proxy non représentable en en-tête"))?;
        token.set_sensitive(true);
        req.headers_mut().insert(PROXY_TOKEN_HEADER, token);
        if let Some(r) = range {
            let v = HeaderValue::from_str(r).map_err(|_| contract("en-tête Range invalide"))?;
            req.headers_mut().insert(RANGE, v);
        }
        Ok(req)
    }

    async fn call<T>(
        &self,
        c: JCall<'_>,
        ok: impl Fn(Reply) -> Result<T, GatewayError>,
    ) -> Result<T, GatewayError> {
        let url = self.url(c.segments)?;
        let ctx = CallCtx {
            op: c.op,
            target: Target::Runtime { host: &self.host },
            idempotent: c.idempotent,
            timeout: c.timeout,
            policy: self.config.retry,
            deadline: None,
        };
        execute(
            &self.client,
            &ctx,
            || -> PrepareFuture<'_, GatewayError> {
                let (method, url, body, range) = (
                    c.method.clone(),
                    url.clone(),
                    c.body.clone(),
                    c.range.clone(),
                );
                Box::pin(async move {
                    let mut req = self.request(method, url, range.as_deref())?;
                    if let Some(b) = body {
                        req.headers_mut()
                            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                        *req.body_mut() = Some(b.into());
                    }
                    Ok(Prepared {
                        request: req,
                        permit: None,
                    })
                })
            },
            |outcome| judge(outcome, &ok),
        )
        .await
    }

    /// `GET {url}/api/status`.
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4.
    pub async fn status(&self) -> Result<(), GatewayError> {
        self.call(
            JCall {
                op: "jupyter_status",
                method: Method::GET,
                segments: &["api", "status"],
                body: None,
                range: None,
                idempotent: true,
                timeout: self.config.timeouts.runtime,
            },
            |_| Ok(()),
        )
        .await
    }

    /// Crée un dossier (`PUT contents {type: "directory"}`) ; le parent
    /// doit exister (04 §3).
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4.
    pub async fn make_dir(&self, path: &RemotePath) -> Result<(), GatewayError> {
        let segs = segments(path, false)?;
        let all: Vec<&str> = ["api", "contents"].into_iter().chain(segs).collect();
        self.call(
            JCall {
                op: "contents_put_dir",
                method: Method::PUT,
                segments: &all,
                body: Some(bytes::Bytes::from(
                    json!({"type": "directory"}).to_string().into_bytes(),
                )),
                range: None,
                // PUT en une seule requête : idempotent (04 §4).
                idempotent: true,
                timeout: self.config.timeouts.runtime,
            },
            |_| Ok(()),
        )
        .await
    }

    /// Envoie un fichier en mémoire : [`Self::upload`] sur une
    /// [`BytesSource`], sans suivi de progression.
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4.
    pub async fn put_file(&self, path: &RemotePath, data: &[u8]) -> Result<(), GatewayError> {
        self.upload(
            path,
            Box::new(BytesSource::new(data.to_vec())),
            std::sync::Arc::new(|_| {}),
        )
        .await
    }

    /// Envoi **en flux** (`PUT contents`, `format: "base64"`, 04 §3,
    /// EXF-COL-010). Jusqu'à `upload_chunk` octets (8 Mio,
    /// [`collabview_core::gateway::TRANSFER_CHUNK_BYTES`]) : une requête
    /// sans `chunk`, relancée si besoin (idempotente). Au-delà : morceaux
    /// `chunk` = 1, 2, … puis −1, lus à la demande dans `src` (le morceau
    /// suivant n'est lu qu'après la réponse au précédent : contre-pression,
    /// au plus deux morceaux en mémoire, ENF-PERF-008), jamais rejoués
    /// seuls ; un échec interrompt l'envoi, journalisé en `WARN`, que
    /// l'appelant recommence au morceau 1 avec une source neuve
    /// (EXF-COL-014). Une source plus courte ou plus longue que sa taille
    /// annoncée est refusée avant le dernier morceau (`LocalTransfer`).
    /// Progression au plus toutes les 250 ms, plus l'événement final
    /// (EXF-COL-013).
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4 ; [`GatewayError::LocalTransfer`].
    pub async fn upload(
        &self,
        path: &RemotePath,
        mut src: Box<dyn UploadSource>,
        progress: ProgressSink,
    ) -> Result<(), GatewayError> {
        let segs = segments(path, false)?;
        let all: Vec<&str> = ["api", "contents"].into_iter().chain(segs).collect();
        let total = src.size();
        let chunk = u64::try_from(self.config.upload_chunk.max(1)).unwrap_or(u64::MAX);
        let started = Instant::now();
        let mut meter = ProgressMeter::new(total);
        if total <= chunk {
            let data = read_exact(src.as_mut(), total, 0, total).await?;
            ensure_exhausted(src.as_mut(), total).await?;
            let body = file_body(&data, None);
            drop(data);
            self.call(
                JCall {
                    op: "contents_put",
                    method: Method::PUT,
                    segments: &all,
                    body: Some(body),
                    range: None,
                    // PUT en une seule requête : idempotent (04 §4).
                    idempotent: true,
                    timeout: self.config.timeouts.transfer,
                },
                |_| Ok(()),
            )
            .await?;
            record_transfer("contents_put", "upload", &self.host, total);
            if let Some(e) = meter.observe(total, started.elapsed(), true) {
                progress(e);
            }
            return Ok(());
        }
        let count = total.div_ceil(chunk);
        let mut sent: u64 = 0;
        for index in 1..=count {
            let last = index == count;
            let want = chunk.min(total - sent);
            let data = read_exact(src.as_mut(), want, sent, total).await?;
            if last {
                ensure_exhausted(src.as_mut(), total).await?;
            }
            let number = if last {
                -1
            } else {
                i64::try_from(index).map_err(|_| contract("numéro de morceau hors limites"))?
            };
            let body = file_body(&data, Some(number));
            drop(data);
            let put = self
                .call(
                    JCall {
                        op: "contents_put_chunk",
                        method: Method::PUT,
                        segments: &all,
                        body: Some(body),
                        range: None,
                        // Un morceau n'est jamais rejoué seul (04 §4).
                        idempotent: false,
                        timeout: self.config.timeouts.transfer,
                    },
                    |_| Ok(()),
                )
                .await;
            if let Err(e) = put {
                tracing::warn!(
                    op = "contents_put_chunk",
                    host = self.host.as_str(),
                    chunk = index,
                    chunks = count,
                    sent_bytes = sent,
                    total_bytes = total,
                    error_code = error_code(&e),
                    error = %e,
                    "envoi par morceaux interrompu : il faut le recommencer au morceau 1 (EXF-COL-014)"
                );
                return Err(e);
            }
            sent += want;
            record_transfer("contents_put_chunk", "upload", &self.host, want);
            if let Some(e) = meter.observe(sent, started.elapsed(), last) {
                progress(e);
            }
        }
        Ok(())
    }

    /// Lit au plus `max` octets à partir de `from` (`GET files` avec
    /// `Range`, réponse 206). Une plage qui commence à la fin du fichier
    /// ou au-delà : [`GatewayError::RangeNotSatisfiable`] (HTTP 416, non
    /// observé à travers le proxy).
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4 ; réponse 200 (plage ignorée) ou plus
    /// longue que demandé : violation du contrat observé.
    pub async fn read_range(
        &self,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Vec<u8>, GatewayError> {
        let segs = segments(path, false)?;
        if max == 0 {
            return Ok(Vec::new());
        }
        let last = from.saturating_add(max - 1);
        let all: Vec<&str> = ["files"].into_iter().chain(segs).collect();
        self.call(
            JCall {
                op: "files_read_range",
                method: Method::GET,
                segments: &all,
                body: None,
                range: Some(format!("bytes={from}-{last}")),
                idempotent: true,
                timeout: self.config.timeouts.transfer,
            },
            |reply| match reply.status {
                206 if u64::try_from(reply.body.len()).unwrap_or(u64::MAX) <= max => Ok(reply.body),
                206 => Err(contract("206 plus long que la plage demandée")),
                s => Err(contract(format!(
                    "plage demandée, réponse {s} au lieu de 206"
                ))),
            },
        )
        .await
    }

    /// Téléchargement **en flux** de `[from, from + len)` vers `sink`
    /// (`GET files` avec `Range`, 206, EXF-COL-011) : chaque fragment reçu
    /// est remis à `sink` aussitôt (rien n'est gardé en mémoire au-delà
    /// d'un fragment du réseau). La longueur reçue est contrôlée sans
    /// `Content-Range` (non relevé à travers le proxy) : un corps plus long
    /// que la plage est une violation du contrat, sans que l'excédent soit
    /// remis. Une coupure ou un délai (120 s par tentative, ENF-COL-004),
    /// même au milieu du corps, est relancé (ENF-COL-001) pour le **reste**
    /// de la plage seulement : aucun octet n'est remis deux fois. Le délai
    /// ne s'applique jamais pendant une écriture de `sink` (une écriture
    /// interrompue laisserait un nombre d'octets inconnu). Rend le nombre
    /// d'octets remis : moins que `len` à la fin du fichier.
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4 ; [`GatewayError::LocalTransfer`] de
    /// `sink`, jamais relancée.
    pub async fn download_range(
        &self,
        path: &RemotePath,
        from: u64,
        len: u64,
        sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, GatewayError> {
        let segs = segments(path, false)?;
        if len == 0 {
            return Ok(0);
        }
        let end = from
            .checked_add(len - 1)
            .ok_or_else(|| contract("plage au-delà de 2^64 octets"))?;
        let all: Vec<&str> = ["files"].into_iter().chain(segs).collect();
        let url = self.url(&all)?;
        let ctx = CallCtx {
            op: "files_download_range",
            target: Target::Runtime { host: &self.host },
            idempotent: true,
            timeout: self.config.timeouts.transfer,
            policy: self.config.retry,
            deadline: None,
        };
        let request_id = Uuid::new_v4();
        let started = Instant::now();
        let mut written: u64 = 0;
        let mut attempt: u32 = 1;
        let mut retry_index: u32 = 0;
        loop {
            let before = written;
            log_departure(&ctx, request_id, attempt);
            let t0 = Instant::now();
            let outcome = self
                .stream_range(
                    &url,
                    from + written,
                    end,
                    len,
                    &mut written,
                    sink,
                    t0 + ctx.timeout,
                )
                .await;
            let duration_ms = millis(t0.elapsed());
            if written > before {
                record_transfer(ctx.op, "download", &self.host, written - before);
            }
            let (error, retry, code, warn, status, transport) = match outcome {
                Streamed::Done => {
                    log_arrival_ok(&ctx, request_id, attempt, Some(206), duration_ms);
                    return Ok(written);
                }
                Streamed::Status(s, empty) => {
                    let (e, r, c, w) = if s == 200 || (200..=299).contains(&s) {
                        (
                            contract(format!("plage demandée, réponse {s} au lieu de 206")),
                            false,
                            "RUNTIME_CONTRACT_VIOLATION",
                            false,
                        )
                    } else {
                        classify_status(s, empty)
                    };
                    (e, r, c, w, Some(s), None)
                }
                Streamed::Transport(t) => {
                    let e = match t {
                        Transport::Timeout => GatewayError::Timeout,
                        Transport::Network => GatewayError::Unreachable { http_status: None },
                    };
                    let c = match t {
                        Transport::Timeout => "TIMEOUT",
                        Transport::Network => "RUNTIME_UNREACHABLE",
                    };
                    (e, true, c, true, None, Some(t))
                }
                Streamed::Local(e) => (e, false, "TRANSFER_LOCAL_IO", false, Some(206), None),
                Streamed::Contract(d) => (
                    contract(d),
                    false,
                    "RUNTIME_CONTRACT_VIOLATION",
                    false,
                    Some(206),
                    None,
                ),
            };
            log_arrival_failed(
                &ctx,
                request_id,
                attempt,
                status,
                transport,
                duration_ms,
                code,
                warn,
            );
            if !retry {
                return Err(error);
            }
            let wait = backoff_delay(&ctx.policy, retry_index, fastrand::f64(), None);
            retry_index += 1;
            let past_deadline = started.elapsed().saturating_add(wait) > ctx.policy.deadline;
            if attempt >= ctx.policy.max_attempts || past_deadline {
                tracing::error!(
                    %request_id,
                    op = ctx.op,
                    attempts = attempt,
                    error_code = code,
                    written_bytes = written,
                    deadline_reached = past_deadline,
                    error = %error,
                    "relances épuisées"
                );
                return Err(error);
            }
            attempt += 1;
            tracing::warn!(
                %request_id,
                metric = "retry",
                op = ctx.op,
                attempt,
                wait_ms = millis(wait),
                error_code = code,
                resume_at = written,
                "relance pour le reste de la plage"
            );
            tokio::time::sleep(wait).await;
        }
    }

    /// Une tentative de téléchargement : `bytes=start-end`, corps remis à
    /// `sink` au fil de l'eau ; `written` avance à chaque fragment remis.
    #[allow(clippy::too_many_arguments)]
    async fn stream_range(
        &self,
        url: &Url,
        start: u64,
        end: u64,
        len: u64,
        written: &mut u64,
        sink: &mut (dyn DownloadSink + Send),
        deadline: Instant,
    ) -> Streamed {
        let req = match self.request(
            Method::GET,
            url.clone(),
            Some(&format!("bytes={start}-{end}")),
        ) {
            Ok(r) => r,
            Err(e) => return Streamed::Local(e),
        };
        let mut resp = match tokio::time::timeout_at(deadline, self.client.execute(req)).await {
            Err(_) => return Streamed::Transport(Transport::Timeout),
            Ok(Err(e)) if e.is_timeout() => return Streamed::Transport(Transport::Timeout),
            Ok(Err(_)) => return Streamed::Transport(Transport::Network),
            Ok(Ok(r)) => r,
        };
        let status = resp.status().as_u16();
        if status != 206 {
            let mut size = 0_usize;
            loop {
                match tokio::time::timeout_at(deadline, resp.chunk()).await {
                    Err(_) => return Streamed::Transport(Transport::Timeout),
                    Ok(Err(_)) => return Streamed::Transport(Transport::Network),
                    Ok(Ok(None)) => break,
                    Ok(Ok(Some(part))) => {
                        size = size.saturating_add(part.len());
                        if size > MAX_ERROR_BODY {
                            break;
                        }
                    }
                }
            }
            return Streamed::Status(status, size == 0);
        }
        loop {
            let part = match tokio::time::timeout_at(deadline, resp.chunk()).await {
                Err(_) => return Streamed::Transport(Transport::Timeout),
                Ok(Err(_)) => return Streamed::Transport(Transport::Network),
                Ok(Ok(None)) => return Streamed::Done,
                Ok(Ok(Some(p))) => p,
            };
            let n = u64::try_from(part.len()).unwrap_or(u64::MAX);
            if written.saturating_add(n) > len {
                return Streamed::Contract("206 plus long que la plage demandée");
            }
            // Hors délai : une écriture locale interrompue laisserait un
            // nombre d'octets écrits inconnu.
            if let Err(e) = sink.write(&part).await {
                return Streamed::Local(e);
            }
            *written += n;
        }
    }

    /// Liste un dossier (`GET contents`) ; chemin vide = racine `/`.
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4 ; modèle non conforme.
    pub async fn list_dir(&self, path: &RemotePath) -> Result<Vec<RemoteEntry>, GatewayError> {
        let segs = segments(path, true)?;
        let all: Vec<&str> = ["api", "contents"].into_iter().chain(segs).collect();
        self.call(
            JCall {
                op: "contents_list",
                method: Method::GET,
                segments: &all,
                body: None,
                range: None,
                idempotent: true,
                timeout: self.config.timeouts.runtime,
            },
            |reply| {
                let model: WireModel = serde_json::from_slice(&reply.body).map_err(|e| {
                    contract(format!("modèle contents illisible ({:?})", e.classify()))
                })?;
                if model.kind.as_deref() != Some("directory") {
                    return Err(contract("modèle contents : `type` directory attendu"));
                }
                model
                    .content
                    .ok_or_else(|| contract("modèle contents : `content` absent"))?
                    .into_iter()
                    .map(|m| {
                        let kind = match m.kind.as_deref() {
                            Some("directory") => RemoteEntryKind::Directory,
                            Some("file" | "notebook") => RemoteEntryKind::File,
                            _ => return Err(contract("entrée de dossier : `type` inconnu")),
                        };
                        let path = m
                            .path
                            .ok_or_else(|| contract("entrée de dossier : `path` absent"))?;
                        Ok(RemoteEntry {
                            path: RemotePath(path),
                            kind,
                            size: m.size,
                        })
                    })
                    .collect()
            },
        )
        .await
    }

    /// Supprime un fichier ou un dossier (`DELETE contents`). Jamais
    /// relancé : une seconde suppression répondrait 404 (non idempotent).
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4.
    pub async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError> {
        let segs = segments(path, false)?;
        let all: Vec<&str> = ["api", "contents"].into_iter().chain(segs).collect();
        self.call(
            JCall {
                op: "contents_delete",
                method: Method::DELETE,
                segments: &all,
                body: None,
                range: None,
                idempotent: false,
                timeout: self.config.timeouts.runtime,
            },
            |_| Ok(()),
        )
        .await
    }

    /// Crée un noyau `python3` (`POST {url}/api/kernels`, standard Jupyter,
    /// décision n° 9 du 2026-12-12). Jamais relancée : une seconde création
    /// ferait un second noyau (non idempotent, ENF-COL-002). L'identifiant
    /// rendu doit être fait de lettres, chiffres et tirets (UUID de
    /// Jupyter) : il entre dans le chemin de la WebSocket.
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4 ; réponse sans `id` exploitable :
    /// violation du contrat.
    pub async fn create_kernel(&self) -> Result<KernelId, GatewayError> {
        self.call(
            JCall {
                op: "kernels_create",
                method: Method::POST,
                segments: &["api", "kernels"],
                body: Some(bytes::Bytes::from(
                    json!({"name": KERNEL_NAME}).to_string().into_bytes(),
                )),
                range: None,
                idempotent: false,
                timeout: self.config.timeouts.runtime,
            },
            |reply| {
                let k: WireKernel = serde_json::from_slice(&reply.body).map_err(|e| {
                    contract(format!("modèle de noyau illisible ({:?})", e.classify()))
                })?;
                let id =
                    k.id.filter(|id| {
                        !id.is_empty()
                            && id.len() <= 128
                            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                    .ok_or_else(|| contract("modèle de noyau : `id` absent ou invalide"))?;
                Ok(KernelId(id))
            },
        )
        .await
    }

    /// Exécution d'un court extrait de contrôle par la WebSocket du noyau
    /// (EXF-COL-007, voir `jupyter_ws.rs`).
    ///
    /// # Errors
    /// [`GatewayError`] : voir `RuntimeSession::exec_control`.
    pub async fn exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, GatewayError> {
        self.ws_exec_control(kernel, code, timeout).await
    }
}

#[async_trait::async_trait]
impl collabview_core::ports::RuntimeSession for JupyterClient {
    async fn list_dir(&self, path: &RemotePath) -> Result<Vec<RemoteEntry>, GatewayError> {
        JupyterClient::list_dir(self, path).await
    }

    async fn read_range(
        &self,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Vec<u8>, GatewayError> {
        JupyterClient::read_range(self, path, from, max).await
    }

    async fn status(&self) -> Result<(), GatewayError> {
        JupyterClient::status(self).await
    }

    async fn make_dir(&self, path: &RemotePath) -> Result<(), GatewayError> {
        JupyterClient::make_dir(self, path).await
    }

    async fn upload(
        &self,
        path: &RemotePath,
        src: Box<dyn UploadSource>,
        progress: ProgressSink,
    ) -> Result<(), GatewayError> {
        JupyterClient::upload(self, path, src, progress).await
    }

    async fn download_range(
        &self,
        path: &RemotePath,
        from: u64,
        len: u64,
        sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, GatewayError> {
        JupyterClient::download_range(self, path, from, len, sink).await
    }

    async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError> {
        JupyterClient::delete(self, path).await
    }

    async fn create_kernel(&self) -> Result<KernelId, GatewayError> {
        JupyterClient::create_kernel(self).await
    }

    async fn exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, GatewayError> {
        JupyterClient::exec_control(self, kernel, code, timeout).await
    }
}

/// Ouvre un [`JupyterClient`] par `connectionInfo` (port
/// `RuntimeSessionFactory`, EXF-COL-006 : un client neuf après chaque
/// rafraîchissement du jeton court).
#[derive(Debug, Clone)]
pub struct JupyterSessionFactory {
    http: HttpFactory,
    config: ClientConfig,
}

impl JupyterSessionFactory {
    /// Fabrique sur le client HTTP partagé.
    #[must_use]
    pub fn new(http: &HttpFactory, config: ClientConfig) -> Self {
        Self {
            http: http.clone(),
            config,
        }
    }
}

impl collabview_core::ports::RuntimeSessionFactory for JupyterSessionFactory {
    fn open(
        &self,
        conn: &ConnectionInfo,
    ) -> Result<std::sync::Arc<dyn collabview_core::ports::RuntimeSession>, GatewayError> {
        // URL illisible ou hôte hors de `*.colab.dev` (CONNAISSANCES,
        // ENF-COL-011) : la réponse de Colab viole le contrat. Le message
        // ne reprend jamais l'URL (authentifiée).
        // L'hôte refusé n'est pas repris : sous-domaine du runtime masqué
        // dans les journaux (CONNAISSANCES).
        let client = JupyterClient::new(&self.http, conn, self.config).map_err(|e| {
            let detail = match e {
                ClientBuildError::HostRefused { rule, .. } => {
                    format!("connectionInfo.url refusée par la garde réseau : {rule}")
                }
                ClientBuildError::InvalidUrl(_) => "connectionInfo.url illisible".to_owned(),
                ClientBuildError::Http(cause) => format!("client HTTP : {cause}"),
            };
            tracing::error!(
                op = "runtime_session_open",
                detail = detail.as_str(),
                "session Jupyter refusée"
            );
            contract(detail)
        })?;
        Ok(std::sync::Arc::new(client))
    }
}
