//! Client Jupyter d'un runtime, à travers le proxy Colab (04 §3) :
//! requêtes du jalon 1 seulement (status, contents, files avec `Range`,
//! liste, suppression). Le noyau et la WebSocket (`exec_control`), l'envoi
//! en flux et le téléchargement par plage du port `RuntimeSession` arrivent
//! au lot A du jalon 5 (d'ici là : `GatewayError::NotImplemented`) ; l'adaptateur complet du port `RuntimeSession` (résolution
//! d'un `RuntimeName` en `connectionInfo` par le `RuntimeSupervisor`,
//! téléchargement vérifié) arrive aux jalons 2 et 5.
//!
//! Constats réels appliqués (CONNAISSANCES) :
//! - jeton en en-tête `X-Colab-Runtime-Proxy-Token` sur chaque requête ;
//! - racine de `contents` = `/` : chemins explicites relatifs à la racine
//!   (ex. `content/collabview/...`), sans `/` initial ;
//! - 404 avec corps vide = jeton du proxy refusé ; 404 avec corps (page
//!   HTML) = fichier absent : ce critère direct remplace l'appel de contrôle
//!   `GET /api/status` d'EXF-COL-006 (clause de remplacement de l'exigence) ;
//! - `Range` → 206 ; `chunk: 1` écrase, les morceaux suivants s'ajoutent.
//!
//! Le limiteur REST ne s'applique jamais ici (ENF-COL-005). Les requêtes
//! idempotentes (GET, PUT en une seule requête) sont relancées
//! (ENF-COL-001) ; un morceau d'envoi et une suppression ne le sont jamais
//! (ENF-COL-002) : l'envoi entier recommence au morceau 1 (EXF-COL-014).

use base64::Engine as _;
use collabview_core::SecretString;
use collabview_core::colab::ConnectionInfo;
use collabview_core::gateway::{
    ControlReply, ControlSnippet, DownloadSink, GatewayError, KernelId, ProgressSink, RemoteEntry,
    RemoteEntryKind, RemotePath, UploadSource,
};
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue, RANGE};
use reqwest::{Method, Url};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

use crate::config::ClientConfig;
use crate::endpoint::{BuildKind, ClientBuildError, check_runtime_url, log_host};
use crate::http::{
    CallCtx, HttpFactory, PrepareFuture, Prepared, Reply, Target, Transport, Verdict, execute,
};

/// En-tête du jeton du proxy (schéma `ConnectionInfo` du contrat).
const PROXY_TOKEN_HEADER: HeaderName = HeaderName::from_static("x-colab-runtime-proxy-token");

/// Client Jupyter d'un runtime. Ni l'URL ni le jeton ne sont affichés
/// (`Debug` et les journaux montrent l'hôte masqué de [`log_host`]).
pub struct JupyterClient {
    client: reqwest::Client,
    base: Url,
    host: String,
    token: SecretString,
    config: ClientConfig,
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
    body: Option<Vec<u8>>,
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
    match reply.status {
        200..=299 => match ok(reply) {
            Ok(v) => Verdict::Done(v),
            Err(e) => Verdict::Fail {
                code: "RUNTIME_CONTRACT_VIOLATION",
                error: e,
                warn: false,
            },
        },
        // Plage hors du fichier : comportement NON OBSERVÉ à travers le proxy
        // (standard de Jupyter Server) ; erreur explicite, jamais de contenu
        // vide qui masquerait un fichier tronqué ou remplacé.
        416 => Verdict::Fail {
            code: "RUNTIME_RANGE_NOT_SATISFIABLE",
            error: GatewayError::RangeNotSatisfiable,
            warn: false,
        },
        404 if reply.body.is_empty() => Verdict::Fail {
            code: "RUNTIME_PROXY_TOKEN_REJECTED",
            error: GatewayError::ProxyTokenRejected,
            warn: true,
        },
        404 => Verdict::Fail {
            code: "RUNTIME_FILE_NOT_FOUND",
            error: GatewayError::FileNotFound,
            warn: true,
        },
        s @ (500 | 502 | 503 | 504) => Verdict::Retry {
            code: "RUNTIME_UNREACHABLE",
            error: GatewayError::Unreachable {
                http_status: Some(s),
            },
            retry_after: reply.retry_after(),
        },
        s => Verdict::Fail {
            code: "RUNTIME_REJECTED",
            error: GatewayError::Rejected { http_status: s },
            warn: false,
        },
    }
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

    fn url(&self, segments: &[&str]) -> Result<Url, GatewayError> {
        let mut url = self.base.clone();
        url.set_query(None);
        url.path_segments_mut()
            .map_err(|()| contract("connectionInfo.url ne peut pas porter de chemin"))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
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
                    let mut req = reqwest::Request::new(method, url);
                    let mut token = HeaderValue::from_str(self.token.expose_secret())
                        .map_err(|_| contract("jeton du proxy non représentable en en-tête"))?;
                    token.set_sensitive(true);
                    req.headers_mut().insert(PROXY_TOKEN_HEADER, token);
                    if let Some(r) = range {
                        let v = HeaderValue::from_str(&r)
                            .map_err(|_| contract("en-tête Range invalide"))?;
                        req.headers_mut().insert(RANGE, v);
                    }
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
                body: Some(json!({"type": "directory"}).to_string().into_bytes()),
                range: None,
                // PUT en une seule requête : idempotent (04 §4).
                idempotent: true,
                timeout: self.config.timeouts.runtime,
            },
            |_| Ok(()),
        )
        .await
    }

    /// Envoie un fichier (`format: "base64"`). Jusqu'à `upload_chunk`
    /// octets : une requête sans `chunk`, relancée si besoin. Au-delà :
    /// morceaux `chunk` = 1, 2, … puis −1, jamais rejoués seuls ; un échec
    /// interrompt l'envoi, qui doit recommencer au morceau 1 (EXF-COL-014).
    ///
    /// # Errors
    /// [`GatewayError`] selon 04 §4.
    pub async fn put_file(&self, path: &RemotePath, data: &[u8]) -> Result<(), GatewayError> {
        let segs = segments(path, false)?;
        let all: Vec<&str> = ["api", "contents"].into_iter().chain(segs).collect();
        let b64 = base64::engine::general_purpose::STANDARD;
        let chunk_size = self.config.upload_chunk.max(1);
        if data.len() <= chunk_size {
            let body = json!({"type": "file", "format": "base64", "content": b64.encode(data)});
            return self
                .call(
                    JCall {
                        op: "contents_put",
                        method: Method::PUT,
                        segments: &all,
                        body: Some(body.to_string().into_bytes()),
                        range: None,
                        idempotent: true,
                        timeout: self.config.timeouts.transfer,
                    },
                    |_| Ok(()),
                )
                .await;
        }
        let count = data.len().div_ceil(chunk_size);
        for (i, part) in data.chunks(chunk_size).enumerate() {
            let number: i64 = if i + 1 == count {
                -1
            } else {
                i64::try_from(i + 1).map_err(|_| contract("numéro de morceau hors limites"))?
            };
            let body = json!({"type": "file", "format": "base64", "content": b64.encode(part), "chunk": number});
            let sent = self
                .call(
                    JCall {
                        op: "contents_put_chunk",
                        method: Method::PUT,
                        segments: &all,
                        body: Some(body.to_string().into_bytes()),
                        range: None,
                        // Un morceau n'est jamais rejoué seul (04 §4).
                        idempotent: false,
                        timeout: self.config.timeouts.transfer,
                    },
                    |_| Ok(()),
                )
                .await;
            if let Err(e) = sent {
                tracing::warn!(
                    host = self.host.as_str(),
                    chunk = i + 1,
                    chunks = count,
                    error = %e,
                    "envoi par morceaux interrompu : il faut le recommencer au morceau 1"
                );
                return Err(e);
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
        _path: &RemotePath,
        _src: Box<dyn UploadSource>,
        _progress: ProgressSink,
    ) -> Result<(), GatewayError> {
        Err(not_implemented(&self.host, "upload"))
    }

    async fn download_range(
        &self,
        _path: &RemotePath,
        _from: u64,
        _len: u64,
        _sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, GatewayError> {
        Err(not_implemented(&self.host, "download_range"))
    }

    async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError> {
        JupyterClient::delete(self, path).await
    }

    async fn create_kernel(&self) -> Result<KernelId, GatewayError> {
        Err(not_implemented(&self.host, "create_kernel"))
    }

    async fn exec_control(
        &self,
        _kernel: &KernelId,
        _code: &ControlSnippet,
        _timeout: Duration,
    ) -> Result<ControlReply, GatewayError> {
        Err(not_implemented(&self.host, "exec_control"))
    }
}

/// Opération du port `RuntimeSession` dont l'adaptateur réel arrive au
/// lot A du jalon 5 (envoi en flux, téléchargement par plage, noyau et
/// WebSocket) : erreur explicite, journalisée, jamais une valeur feinte.
fn not_implemented(host: &str, operation: &'static str) -> GatewayError {
    tracing::error!(
        op = operation,
        host,
        error_code = "RUNTIME_OP_NOT_IMPLEMENTED",
        "opération Jupyter non implémentée au lot A0 du jalon 5"
    );
    GatewayError::NotImplemented { operation }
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
