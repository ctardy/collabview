//! Client de l'API REST Colab : port `ColabControl` (04 §2), classement
//! des erreurs (04 §4), relances (ENF-COL-001 à 003), délais
//! (ENF-COL-004), limiteur (ENF-COL-005).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use collabview_core::RuntimeName;
use collabview_core::auth::AccessToken;
use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{
    ColabError, CreateRuntime, OperationRef, OperationStatus, RemoteRuntime, RuntimeSpec,
    Subscription,
};
use collabview_core::expiry::{ClockSkew, ClockSkewCell};
use collabview_core::ports::{Clock, ColabControl, TokenProvider};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{Method, Url};

use crate::config::ClientConfig;
use crate::endpoint::{BuildKind, ClientBuildError, ColabEndpoint, check_api_base};
use crate::http::{
    CallCtx, Deadline, HttpFactory, PrepareFuture, Prepared, Reply, Target, Transport, Verdict,
    execute,
};
use crate::limiter::{LimitKind, RestLimiter};
use crate::wire::{
    self, WireCreateRuntime, WireKey, WireOperation, WireRuntime, WireRuntimeSpecs, WireRuntimes,
    WireSubscription, decode, violation,
};

/// Codes `google.rpc.Code` utilisés (04 §2 et §4).
const RPC_ALREADY_EXISTS: i32 = 6;
const RPC_FAILED_PRECONDITION: i32 = 9;

/// Client de l'API REST Colab.
pub struct ColabClient {
    client: reqwest::Client,
    base: Url,
    tokens: Arc<dyn TokenProvider>,
    clock: Arc<dyn Clock>,
    config: ClientConfig,
    limiter: RestLimiter,
    /// Écart d'horloge mesuré sur l'en-tête `Date` (ENF-RES-009).
    skew: Arc<ClockSkewCell>,
    /// En-tête `Date` absent ou illisible déjà signalé (un seul `WARN`).
    date_missing_warned: AtomicBool,
}

impl std::fmt::Debug for ColabClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColabClient")
            .field("base", &self.base.as_str())
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Requête REST à exécuter.
struct RestCall<'a> {
    op: &'static str,
    method: Method,
    path: &'a str,
    query: &'a [(&'a str, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
    limit: LimitKind,
    /// Échéance de l'appelant sur l'horloge injectée, relances comprises.
    deadline: Option<Duration>,
}

impl ColabClient {
    /// Client de l'API REST.
    ///
    /// # Errors
    /// [`ClientBuildError::HostRefused`] si le point d'accès est refusé
    /// par la garde réseau (ENF-COL-011).
    pub fn new(
        http: &HttpFactory,
        endpoint: ColabEndpoint,
        tokens: Arc<dyn TokenProvider>,
        clock: Arc<dyn Clock>,
        config: ClientConfig,
    ) -> Result<Self, ClientBuildError> {
        check_api_base(BuildKind::current(), endpoint.base())?;
        Ok(Self {
            client: http.client.clone(),
            base: endpoint.base().clone(),
            tokens,
            clock,
            limiter: RestLimiter::new(config.limits),
            config,
            skew: Arc::new(ClockSkewCell::new()),
            date_missing_warned: AtomicBool::new(false),
        })
    }

    /// Cellule de l'écart d'horloge mesuré sur l'en-tête `Date` des
    /// réponses de Google (ENF-RES-009), à partager avec les calculs
    /// d'échéance du jeton court et `doctor`.
    #[must_use]
    pub fn clock_skew_cell(&self) -> Arc<ClockSkewCell> {
        self.skew.clone()
    }

    /// Mesure l'écart entre l'en-tête `Date` d'une réponse et l'horloge
    /// injectée (ENF-RES-009). `WARN` au passage au-delà de 2 min, `INFO`
    /// au retour sous le seuil. En-tête absent, illisible ou à plus de 24 h
    /// de l'heure locale : tenu pour illisible, un `WARN` unique ; l'écart
    /// reste celui de la dernière mesure (aucune : non mesuré).
    fn observe_date(&self, reply: &Reply) {
        let measured = match reply.headers.get(reqwest::header::DATE) {
            None => Err("absent"),
            Some(v) => v
                .to_str()
                .ok()
                .and_then(|v| httpdate::parse_http_date(v).ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_secs()).ok())
                .and_then(|secs| UtcDateTime::from_unix_timestamp(secs).ok())
                .ok_or("illisible")
                .and_then(|server| {
                    ClockSkew::measure(server, self.clock.now()).map_err(|_| "hors bornes (24 h)")
                }),
        };
        let skew = match measured {
            Ok(s) => s,
            Err(reason) => {
                if !self.date_missing_warned.swap(true, Ordering::SeqCst) {
                    tracing::warn!(
                        op = "clock_skew",
                        reason,
                        "en-tête Date absent ou illisible : écart d'horloge non mesuré"
                    );
                }
                return;
            }
        };
        let before = self.skew.record(skew);
        let was_over = before.is_some_and(ClockSkew::exceeds_threshold);
        let skew_s = skew.0.whole_seconds();
        if skew.exceeds_threshold() && !was_over {
            tracing::warn!(
                op = "clock_skew",
                skew_s,
                "horloge locale décalée de plus de 2 min par rapport à Google"
            );
        } else if !skew.exceeds_threshold() && was_over {
            tracing::info!(
                op = "clock_skew",
                skew_s,
                "horloge locale revenue sous 2 min d'écart"
            );
        }
    }

    /// Jetons du limiteur local consommés (ENF-COL-005).
    #[must_use]
    pub fn limiter_tokens_consumed(&self) -> u64 {
        self.limiter.tokens_consumed()
    }

    /// Attend la fin d'une création, au plus `timeouts.creation_total`
    /// (ENF-COL-004), et rend le runtime (04 §4) :
    /// - `ALREADY_EXISTS` (code 6) avec notre `runtimeId` : succès
    ///   idempotent, le runtime est relu par `get_runtime` ;
    /// - `FAILED_PRECONDITION` (code 9, ex. `NO_RUNTIMES`) :
    ///   [`ColabError::FailedPrecondition`], jamais relancé (ENF-COL-006) ;
    /// - autre code : [`ColabError::Rejected`] ;
    /// - pas terminée à temps : [`ColabError::Timeout`].
    ///
    /// # Errors
    /// Voir ci-dessus et [`ColabControl::wait_operation`].
    pub async fn await_runtime(
        &self,
        op: &OperationRef,
        name: &RuntimeName,
    ) -> Result<RemoteRuntime, ColabError> {
        let total = self.config.timeouts.creation_total;
        let deadline = self.now().saturating_add(total);
        match self.wait_until(op, deadline, total).await? {
            OperationStatus::Succeeded(rt) => Ok(rt),
            OperationStatus::Pending => {
                tracing::error!(
                    operation = op.name.as_str(),
                    total_s = self.config.timeouts.creation_total.as_secs(),
                    "création non terminée dans le délai total"
                );
                Err(ColabError::Timeout)
            }
            OperationStatus::Failed(f) if f.code == RPC_ALREADY_EXISTS => {
                tracing::info!(
                    operation = op.name.as_str(),
                    runtime = name.resource_name().as_str(),
                    "ALREADY_EXISTS : succès idempotent, relecture du runtime"
                );
                self.get_runtime_until(name, Some(deadline)).await
            }
            OperationStatus::Failed(f) => {
                // Message brut jamais journalisé : il peut contenir un
                // identifiant interne du compte (CONNAISSANCES).
                tracing::warn!(
                    operation = op.name.as_str(),
                    rpc_code = f.code,
                    reason = f.reason.as_deref().unwrap_or(""),
                    "création refusée par Colab, aucune nouvelle tentative"
                );
                if f.code == RPC_FAILED_PRECONDITION {
                    Err(ColabError::FailedPrecondition {
                        reason: f.reason,
                        message: f.message,
                    })
                } else {
                    Err(ColabError::Rejected {
                        http_status: None,
                        rpc_code: Some(f.code),
                        status: None,
                        reason: f.reason,
                    })
                }
            }
        }
    }

    fn url(&self, path: &str, query: &[(&str, String)]) -> Result<Url, ColabError> {
        let mut url = self
            .base
            .join(path)
            .map_err(|e| violation(format!("chemin {path} : {e}")))?;
        if !query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(query.iter().map(|(k, v)| (*k, v.as_str())));
        }
        Ok(url)
    }

    /// Exécute un appel REST ; `parse` convertit un corps 2xx.
    async fn call<T>(
        &self,
        c: RestCall<'_>,
        parse: impl Fn(&[u8]) -> Result<T, ColabError>,
    ) -> Result<T, ColabError> {
        let url = self.url(c.path, c.query)?;
        let ctx = CallCtx {
            op: c.op,
            target: Target::Rest { path: c.path },
            // Tous les appels REST du §2 sont idempotents (04 §4) : GET,
            // DELETE avec allowMissing, POST avec requestId.
            idempotent: true,
            timeout: c.timeout,
            policy: self.config.retry,
            deadline: c.deadline.map(|at| Deadline {
                clock: &*self.clock,
                at,
            }),
        };
        // Jeton envoyé à la dernière tentative, et demande de rafraîchissement
        // posée par `judge` après un premier 401 (04 §4).
        let last_token: Mutex<Option<AccessToken>> = Mutex::new(None);
        let refresh = AtomicBool::new(false);
        let mut unauthorized_once = false;
        let result = execute(
            &self.client,
            &ctx,
            || -> PrepareFuture<'_, ColabError> {
                let (method, url, body, limit, op) =
                    (c.method.clone(), url.clone(), c.body.clone(), c.limit, c.op);
                let rejected = if refresh.swap(false, Ordering::SeqCst) {
                    last_token
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone()
                } else {
                    None
                };
                let last_token = &last_token;
                Box::pin(async move {
                    let token = match rejected {
                        Some(r) => {
                            tracing::info!(op, "jeton OAuth refusé (401) : rafraîchissement forcé");
                            self.tokens.refresh_after_rejection(&r).await?
                        }
                        None => self.tokens.access_token().await?,
                    };
                    *last_token.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(token.clone());
                    let permit = self.limiter.acquire(limit).await.map_err(|_| {
                        tracing::error!(op, "limiteur fermé : invariant cassé");
                        ColabError::Unavailable { http_status: None }
                    })?;
                    let mut req = reqwest::Request::new(method, url);
                    let mut auth =
                        HeaderValue::from_str(&format!("Bearer {}", token.0.expose_secret()))
                            .map_err(|_| violation("jeton OAuth non représentable en en-tête"))?;
                    auth.set_sensitive(true);
                    req.headers_mut().insert(AUTHORIZATION, auth);
                    if let Some(b) = body {
                        req.headers_mut()
                            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                        *req.body_mut() = Some(b.into());
                    }
                    Ok(Prepared {
                        request: req,
                        permit: Some(permit),
                    })
                })
            },
            |outcome| {
                if let Ok(reply) = &outcome {
                    self.observe_date(reply);
                }
                let v = judge(outcome, &parse, &mut unauthorized_once);
                if matches!(
                    v,
                    Verdict::RetryNow {
                        error: ColabError::Unauthorized,
                        ..
                    }
                ) {
                    refresh.store(true, Ordering::SeqCst);
                }
                v
            },
        )
        .await;
        if let Err(ColabError::ContractViolation { revision, detail }) = &result {
            tracing::error!(
                op = c.op,
                revision = revision.as_str(),
                detail = detail.as_str(),
                "COLAB_CONTRACT_VIOLATION"
            );
        }
        result
    }

    /// `runtimes.get`, avec l'échéance éventuelle de l'appelant.
    async fn get_runtime_until(
        &self,
        name: &RuntimeName,
        deadline: Option<Duration>,
    ) -> Result<RemoteRuntime, ColabError> {
        let path = runtime_path(name);
        self.call(
            RestCall {
                op: "get_runtime",
                method: Method::GET,
                path: &path,
                query: &[],
                body: None,
                timeout: self.rest_timeout(),
                limit: LimitKind::Counted,
                deadline,
            },
            |b| decode::<WireRuntime>(b, "Runtime")?.into_domain(""),
        )
        .await
    }

    /// Instant monotone de l'horloge injectée.
    fn now(&self) -> Duration {
        self.clock.monotonic().since_origin()
    }

    /// Attend la fin de l'opération jusqu'à l'échéance `deadline` (horloge
    /// injectée), relances comprises (ENF-COL-004). Échéance atteinte sans
    /// réponse : `Pending` ; échéance atteinte pendant des relances :
    /// [`ColabError::Timeout`]. `budget` : durée totale demandée par
    /// l'appelant, utilisée telle quelle pour le premier appel.
    async fn wait_until(
        &self,
        op: &OperationRef,
        deadline: Duration,
        budget: Duration,
    ) -> Result<OperationStatus, ColabError> {
        check_operation_name(&op.name)?;
        let remaining = || deadline.saturating_sub(self.now());
        let mut use_get = false;
        let mut left = budget;
        loop {
            let wait = left.min(self.config.timeouts.wait_call);
            match self.wait_once(op, wait, use_get, deadline).await {
                Ok(WireOperationStatus::Status(OperationStatus::Pending)) => {}
                Ok(WireOperationStatus::Status(done)) => return Ok(done),
                Ok(WireOperationStatus::WaitUnimplemented) => {
                    tracing::warn!(
                        operation = op.name.as_str(),
                        "`:wait` non pris en charge (501) : lecture de l'opération par GET"
                    );
                    use_get = true;
                    left = remaining();
                    continue;
                }
                Err(e) if remaining().is_zero() => {
                    tracing::error!(
                        operation = op.name.as_str(),
                        error = %e,
                        "échéance atteinte pendant les relances de l'attente"
                    );
                    return Err(ColabError::Timeout);
                }
                Err(e) => return Err(e),
            }
            left = remaining();
            if left.is_zero() {
                return Ok(OperationStatus::Pending);
            }
            // `:wait` est « au mieux » et peut rendre la main tout de suite.
            tokio::time::sleep(self.config.wait_poll_interval.min(left)).await;
        }
    }

    fn rest_timeout(&self) -> Duration {
        self.config.timeouts.rest
    }

    async fn wait_once(
        &self,
        op: &OperationRef,
        wait: Duration,
        use_get: bool,
        deadline: Duration,
    ) -> Result<WireOperationStatus, ColabError> {
        let path = format!("v1/{}{}", op.name, if use_get { "" } else { ":wait" });
        let query = if use_get {
            vec![]
        } else {
            vec![("timeout", google_duration(wait))]
        };
        let r = self
            .call(
                RestCall {
                    op: if use_get {
                        "get_operation"
                    } else {
                        "wait_operation"
                    },
                    method: Method::GET,
                    path: &path,
                    query: &query,
                    body: None,
                    timeout: if use_get {
                        self.rest_timeout()
                    } else {
                        wait.saturating_add(self.rest_timeout())
                    },
                    limit: LimitKind::Counted,
                    deadline: Some(deadline),
                },
                |b| decode::<WireOperation>(b, "Operation")?.status(),
            )
            .await;
        match r {
            Ok(s) => Ok(WireOperationStatus::Status(s)),
            // `:wait` non pris en charge : UNIMPLEMENTED (contrat de `operations.wait`).
            Err(ColabError::Rejected {
                http_status: Some(501),
                ..
            }) if !use_get => Ok(WireOperationStatus::WaitUnimplemented),
            Err(e) => Err(e),
        }
    }
}

enum WireOperationStatus {
    Status(OperationStatus),
    WaitUnimplemented,
}

/// `google-duration` : secondes avec au plus 3 décimales, suffixe `s`.
fn google_duration(d: Duration) -> String {
    let ms = d.subsec_millis();
    if ms == 0 {
        format!("{}s", d.as_secs())
    } else {
        format!("{}.{ms:03}s", d.as_secs())
    }
}

/// Classement d'une tentative (04 §4).
fn judge<T>(
    outcome: Result<Reply, Transport>,
    parse: &impl Fn(&[u8]) -> Result<T, ColabError>,
    unauthorized_once: &mut bool,
) -> Verdict<T, ColabError> {
    let reply = match outcome {
        Err(Transport::Timeout) => {
            return Verdict::Retry {
                code: "TIMEOUT",
                error: ColabError::Timeout,
                retry_after: None,
            };
        }
        Err(Transport::Network) => {
            return Verdict::Retry {
                code: "COLAB_UNAVAILABLE",
                error: ColabError::Unavailable { http_status: None },
                retry_after: None,
            };
        }
        Ok(r) => r,
    };
    let status = reply.status;
    if (200..300).contains(&status) {
        return match parse(&reply.body) {
            Ok(v) => Verdict::Done(v),
            Err(e) => Verdict::Fail {
                code: "COLAB_CONTRACT_VIOLATION",
                error: e,
                warn: false,
            },
        };
    }
    let wire::ErrorBody {
        status: google_status,
        reason,
        message,
    } = wire::error_body(&reply.body);
    match status {
        429 => Verdict::Retry {
            code: "COLAB_RATE_LIMITED",
            error: ColabError::RateLimited,
            retry_after: reply.retry_after(),
        },
        401 if !*unauthorized_once => {
            *unauthorized_once = true;
            Verdict::RetryNow {
                code: "COLAB_UNAUTHORIZED",
                error: ColabError::Unauthorized,
            }
        }
        401 => Verdict::Fail {
            code: "COLAB_UNAUTHORIZED",
            error: ColabError::Unauthorized,
            warn: false,
        },
        403 => Verdict::Fail {
            code: "COLAB_PERMISSION_DENIED",
            error: ColabError::PermissionDenied { reason },
            warn: false,
        },
        404 => Verdict::Fail {
            code: "COLAB_NOT_FOUND",
            error: ColabError::NotFound,
            warn: true,
        },
        400 if google_status.as_deref() == Some("FAILED_PRECONDITION") => Verdict::Fail {
            code: "COLAB_FAILED_PRECONDITION",
            error: ColabError::FailedPrecondition { reason, message },
            warn: false,
        },
        500 | 502 | 503 | 504 => Verdict::Retry {
            code: "COLAB_UNAVAILABLE",
            error: ColabError::Unavailable {
                http_status: Some(status),
            },
            retry_after: reply.retry_after(),
        },
        _ => Verdict::Fail {
            code: "COLAB_REJECTED",
            error: ColabError::Rejected {
                http_status: Some(status),
                rpc_code: None,
                status: google_status,
                reason,
            },
            warn: false,
        },
    }
}

fn runtime_path(name: &RuntimeName) -> String {
    format!("v1beta/{}", name.resource_name())
}

/// `operations/<id>` : forme imposée par le motif de `operations.wait`
/// (`^operations/[^/]+$`) ; le nom vient de l'API, il est vérifié avant
/// d'être placé dans un chemin.
fn check_operation_name(name: &str) -> Result<(), ColabError> {
    match name.strip_prefix("operations/") {
        Some(id)
            if !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) =>
        {
            Ok(())
        }
        _ => Err(violation("Operation.name : forme operations/{id} attendue")),
    }
}

#[async_trait]
impl ColabControl for ColabClient {
    async fn get_subscription(&self) -> Result<Subscription, ColabError> {
        self.call(
            RestCall {
                op: "get_subscription",
                method: Method::GET,
                path: "v1beta/subscription",
                query: &[],
                body: None,
                timeout: self.rest_timeout(),
                limit: LimitKind::Counted,
                deadline: None,
            },
            |b| decode::<WireSubscription>(b, "Subscription")?.into_domain(),
        )
        .await
    }

    async fn list_runtime_specs(&self) -> Result<Vec<RuntimeSpec>, ColabError> {
        self.call(
            RestCall {
                op: "list_runtime_specs",
                method: Method::GET,
                path: "v1beta/runtimespecs",
                query: &[],
                body: None,
                timeout: self.rest_timeout(),
                limit: LimitKind::Counted,
                deadline: None,
            },
            |b| decode::<WireRuntimeSpecs>(b, "ListRuntimeSpecsResponse")?.into_domain(),
        )
        .await
    }

    async fn create_runtime(&self, req: CreateRuntime) -> Result<OperationRef, ColabError> {
        // Le contrat exige une UUID v4 (et non nulle) pour `requestId`.
        if req.request_id.get_version() != Some(uuid::Version::Random)
            || req.request_id.get_variant() != uuid::Variant::RFC4122
        {
            return Err(violation("requestId : UUID v4 exigée par le contrat"));
        }
        let body = WireCreateRuntime {
            runtime_spec: WireKey::from_domain(&req.spec)?,
            version: req.version.clone(),
        };
        let body =
            serde_json::to_vec(&body).map_err(|e| violation(format!("corps de création : {e}")))?;
        let query = [
            ("runtimeId", req.name.id().as_str().to_owned()),
            // Toujours fourni : rend la création idempotente (04 §2).
            ("requestId", req.request_id.hyphenated().to_string()),
        ];
        self.call(
            RestCall {
                op: "create_runtime",
                method: Method::POST,
                path: "v1beta/runtimes",
                query: &query,
                body: Some(body),
                timeout: self.rest_timeout(),
                limit: LimitKind::Creation,
                deadline: None,
            },
            |b| {
                let op = decode::<WireOperation>(b, "Operation")?;
                let name = op
                    .name
                    .ok_or_else(|| violation("champ requis absent : Operation.name"))?;
                check_operation_name(&name)?;
                Ok(OperationRef { name })
            },
        )
        .await
    }

    async fn wait_operation(
        &self,
        op: &OperationRef,
        max: Duration,
    ) -> Result<OperationStatus, ColabError> {
        self.wait_until(op, self.now().saturating_add(max), max)
            .await
    }

    async fn get_runtime(&self, name: &RuntimeName) -> Result<RemoteRuntime, ColabError> {
        self.get_runtime_until(name, None).await
    }

    async fn list_runtimes(&self) -> Result<Vec<RemoteRuntime>, ColabError> {
        self.call(
            RestCall {
                op: "list_runtimes",
                method: Method::GET,
                path: "v1beta/runtimes",
                query: &[],
                body: None,
                timeout: self.rest_timeout(),
                limit: LimitKind::Counted,
                deadline: None,
            },
            |b| decode::<WireRuntimes>(b, "ListRuntimesResponse")?.into_domain(),
        )
        .await
    }

    async fn delete_runtime(&self, name: &RuntimeName) -> Result<(), ColabError> {
        let path = runtime_path(name);
        self.call(
            RestCall {
                op: "delete_runtime",
                method: Method::DELETE,
                path: &path,
                query: &[("allowMissing", "true".to_owned())],
                body: None,
                timeout: self.rest_timeout(),
                limit: LimitKind::Priority,
                deadline: None,
            },
            // `Empty` : un objet JSON.
            |b| decode::<serde_json::Map<String, serde_json::Value>>(b, "Empty").map(drop),
        )
        .await
    }
}
