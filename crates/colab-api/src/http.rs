//! Client HTTP unique (ENF-ARC-005) et exécution d'un appel sortant :
//! délai par requête (ENF-COL-004), relances bornées des seuls appels
//! idempotents (ENF-COL-001, 002), journal de départ, d'arrivée et de
//! chaque relance (ENF-OBS-001, ENF-COL-003). L'arrivée de chaque
//! tentative et chaque relance portent le champ `metric` (`call`, `retry`) :
//! ce sont aussi les mesures d'ENF-OBS-010 (10 §4).
//!
//! Aucun secret n'est journalisé : pour l'API REST, le chemin seulement
//! (pas de jeton dans les chemins) ; pour un runtime, l'hôte seulement
//! (l'URL complète est « authenticated URL », 04 §2). Jamais d'en-tête,
//! jamais de corps.

use std::fmt::Display;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, SystemTime};

use collabview_core::ports::Clock;
use reqwest::header::HeaderMap;
use tokio::time::Instant;
use uuid::Uuid;

use crate::config::{RetryPolicy, Timeouts};
use crate::endpoint::{BuildKind, ClientBuildError};
use crate::retry::{backoff_delay, parse_retry_after};

/// Fabrique du client HTTP unique (ENF-ARC-005) : reqwest + rustls,
/// certificats vérifiés par le magasin du système (rustls-platform-verifier),
/// délai de connexion de 10 s, aucune redirection suivie, aucune relance
/// interne de reqwest (toutes les relances sont celles d'ENF-COL-001,
/// journalisées), HTTPS seul dans le binaire publié.
#[derive(Debug, Clone)]
pub struct HttpFactory {
    pub(crate) client: reqwest::Client,
}

impl HttpFactory {
    /// Construit le client.
    ///
    /// # Errors
    /// [`ClientBuildError::Http`] si la pile TLS ou le magasin de
    /// certificats du système est inutilisable.
    pub fn new(timeouts: &Timeouts) -> Result<Self, ClientBuildError> {
        let client = reqwest::Client::builder()
            .tls_backend_rustls()
            .connect_timeout(timeouts.connect)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .https_only(BuildKind::current() == BuildKind::Published)
            .build()
            .map_err(|e| ClientBuildError::Http(e.to_string()))?;
        Ok(Self { client })
    }
}

/// Réponse HTTP complète.
pub(crate) struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// `Debug` sans le corps : celui de `runtimes.get`/`list` et de
/// l'opération de création contient `connectionInfo.token` en clair
/// (CONNAISSANCES).
impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reply")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .finish_non_exhaustive()
    }
}

impl Reply {
    /// `Retry-After`, s'il est présent et lisible.
    pub fn retry_after(&self) -> Option<Duration> {
        self.headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| parse_retry_after(v, SystemTime::now()))
    }
}

/// Échec de transport (aucune réponse HTTP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transport {
    /// Délai dépassé (ENF-COL-004).
    Timeout,
    /// Connexion impossible ou coupée.
    Network,
}

impl Transport {
    fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "délai dépassé",
            Self::Network => "erreur réseau",
        }
    }

    /// Statut de la métrique `call` (10 §4, ENF-OBS-010).
    fn metric_label(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Network => "network",
        }
    }
}

/// Décision prise sur le résultat d'une tentative.
pub(crate) enum Verdict<T, E> {
    /// Succès.
    Done(T),
    /// Échec relançable (si l'appel est idempotent), après attente.
    Retry {
        code: &'static str,
        error: E,
        retry_after: Option<Duration>,
    },
    /// Rejeu immédiat, une seule fois (401 après rafraîchissement du jeton).
    RetryNow { code: &'static str, error: E },
    /// Échec définitif. `warn` : niveau `WARN` (état attendu, ex. 404)
    /// plutôt que `ERROR`.
    Fail {
        code: &'static str,
        error: E,
        warn: bool,
    },
}

/// Cible journalisée d'un appel.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Target<'a> {
    /// API REST : chemin de la requête (sans secret).
    Rest { path: &'a str },
    /// Runtime : hôte seulement.
    Runtime { host: &'a str },
}

/// Échéance d'un appel sur l'horloge injectée (ex. délai total de
/// création, ENF-COL-004) : aucune relance n'est lancée au-delà.
#[derive(Clone, Copy)]
pub(crate) struct Deadline<'a> {
    pub clock: &'a dyn Clock,
    /// Instant monotone de l'échéance (depuis l'origine de l'horloge).
    pub at: Duration,
}

impl Deadline<'_> {
    /// Temps restant avant l'échéance (zéro si elle est passée).
    pub fn remaining(&self) -> Duration {
        self.at
            .saturating_sub(self.clock.monotonic().since_origin())
    }
}

/// Description d'un appel.
pub(crate) struct CallCtx<'a> {
    pub op: &'static str,
    pub target: Target<'a>,
    pub idempotent: bool,
    pub timeout: Duration,
    pub policy: RetryPolicy,
    /// Échéance de l'appelant, relances comprises.
    pub deadline: Option<Deadline<'a>>,
}

/// Requête prête à partir, avec le permis du limiteur s'il y en a un
/// (libéré à la fin de la tentative).
pub(crate) struct Prepared {
    pub request: reqwest::Request,
    pub permit: Option<crate::limiter::InFlightPermit>,
}

/// Préparation asynchrone d'une tentative (futur `Send` en boîte : les
/// fermetures asynchrones ne garantissent pas `Send` pour toutes les durées
/// de vie, ce qu'exige `async-trait`).
pub(crate) type PrepareFuture<'a, E> =
    Pin<Box<dyn Future<Output = Result<Prepared, E>> + Send + 'a>>;

pub(crate) fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Exécute un appel : `prepare` construit la requête de chaque tentative
/// (jeton OAuth courant, permis du limiteur), `judge` classe le résultat.
pub(crate) async fn execute<'a, T, E: Display>(
    client: &reqwest::Client,
    ctx: &CallCtx<'_>,
    mut prepare: impl FnMut() -> PrepareFuture<'a, E>,
    mut judge: impl FnMut(Result<Reply, Transport>) -> Verdict<T, E>,
) -> Result<T, E> {
    let request_id = Uuid::new_v4();
    let started = Instant::now();
    let mut attempt: u32 = 1;
    let mut retry_index: u32 = 0;
    loop {
        let prepared = match prepare().await {
            Ok(p) => p,
            Err(e) => {
                tracing::error!(%request_id, op = ctx.op, attempt, error = %e, "appel impossible avant l'envoi");
                return Err(e);
            }
        };
        log_departure(ctx, request_id, attempt);
        let t0 = Instant::now();
        let send = client.execute(prepared.request);
        let result = tokio::time::timeout(ctx.timeout, async move {
            let resp = send.await?;
            let status = resp.status().as_u16();
            let headers = resp.headers().clone();
            let body = resp.bytes().await?.to_vec();
            Ok::<_, reqwest::Error>(Reply {
                status,
                headers,
                body,
            })
        })
        .await;
        drop(prepared.permit);
        let duration_ms = millis(t0.elapsed());
        let outcome = match result {
            Err(_elapsed) => Err(Transport::Timeout),
            Ok(Err(e)) if e.is_timeout() => Err(Transport::Timeout),
            Ok(Err(_)) => Err(Transport::Network),
            Ok(Ok(r)) => Ok(r),
        };
        let http_status = outcome.as_ref().ok().map(|r| r.status);
        let transport = outcome.as_ref().err().copied();
        let verdict = judge(outcome);
        let (code, error, wait) = match verdict {
            Verdict::Done(v) => {
                log_arrival_ok(ctx, request_id, attempt, http_status, duration_ms);
                return Ok(v);
            }
            Verdict::Fail { code, error, warn } => {
                log_arrival_failed(
                    ctx,
                    request_id,
                    attempt,
                    http_status,
                    transport,
                    duration_ms,
                    code,
                    warn,
                );
                return Err(error);
            }
            Verdict::RetryNow { code, error } => (code, error, Duration::ZERO),
            Verdict::Retry {
                code,
                error,
                retry_after,
            } => {
                let wait = backoff_delay(&ctx.policy, retry_index, fastrand::f64(), retry_after);
                retry_index += 1;
                (code, error, wait)
            }
        };
        if !ctx.idempotent {
            log_arrival_failed(
                ctx,
                request_id,
                attempt,
                http_status,
                transport,
                duration_ms,
                code,
                false,
            );
            tracing::error!(%request_id, op = ctx.op, attempt, error_code = code, "appel non idempotent : aucune relance (04 §4)");
            return Err(error);
        }
        log_arrival_failed(
            ctx,
            request_id,
            attempt,
            http_status,
            transport,
            duration_ms,
            code,
            true,
        );
        let past_deadline = started.elapsed().saturating_add(wait) > ctx.policy.deadline;
        // Échéance de l'appelant : la relance finirait après elle.
        let past_caller_deadline = ctx.deadline.is_some_and(|d| d.remaining() <= wait);
        if attempt >= ctx.policy.max_attempts || past_deadline || past_caller_deadline {
            tracing::error!(
                %request_id,
                op = ctx.op,
                attempts = attempt,
                error_code = code,
                deadline_reached = past_deadline,
                caller_deadline_reached = past_caller_deadline,
                error = %error,
                "relances épuisées"
            );
            return Err(error);
        }
        attempt += 1;
        tracing::warn!(%request_id, metric = "retry", op = ctx.op, attempt, wait_ms = millis(wait), error_code = code, "relance");
        tokio::time::sleep(wait).await;
    }
}

pub(crate) fn log_departure(ctx: &CallCtx<'_>, request_id: Uuid, attempt: u32) {
    match ctx.target {
        Target::Rest { path } => {
            tracing::debug!(%request_id, op = ctx.op, attempt, path, "appel sortant");
        }
        Target::Runtime { host } => {
            tracing::debug!(%request_id, op = ctx.op, attempt, host, "appel sortant");
        }
    }
}

pub(crate) fn log_arrival_ok(
    ctx: &CallCtx<'_>,
    request_id: Uuid,
    attempt: u32,
    http_status: Option<u16>,
    duration_ms: u64,
) {
    let http_status = http_status.unwrap_or_default();
    match ctx.target {
        Target::Rest { path } => {
            tracing::info!(%request_id, metric = "call", op = ctx.op, attempt, path, http_status, duration_ms, "réponse reçue");
        }
        Target::Runtime { host } => {
            tracing::info!(%request_id, metric = "call", op = ctx.op, attempt, host, http_status, duration_ms, "réponse reçue");
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn log_arrival_failed(
    ctx: &CallCtx<'_>,
    request_id: Uuid,
    attempt: u32,
    http_status: Option<u16>,
    transport: Option<Transport>,
    duration_ms: u64,
    code: &'static str,
    warn: bool,
) {
    macro_rules! failed {
        ($lvl:ident, $key:ident) => {
            match (http_status, transport) {
                (Some(http_status), _) => tracing::$lvl!(
                    %request_id, metric = "call", op = ctx.op, attempt, $key, http_status,
                    duration_ms, error_code = code, "réponse en échec"
                ),
                (None, t) => tracing::$lvl!(
                    %request_id, metric = "call", op = ctx.op, attempt, $key,
                    transport = t.map_or("", Transport::metric_label),
                    error = t.map_or("", Transport::as_str), duration_ms, error_code = code,
                    "réponse en échec"
                ),
            }
        };
    }
    match (ctx.target, warn) {
        (Target::Rest { path }, true) => failed!(warn, path),
        (Target::Rest { path }, false) => failed!(error, path),
        (Target::Runtime { host }, true) => failed!(warn, host),
        (Target::Runtime { host }, false) => failed!(error, host),
    }
}
