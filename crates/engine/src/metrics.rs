//! Métriques locales (10 §4, ENF-OBS-010) : compteurs et histogrammes en
//! mémoire depuis le lancement, sans export réseau (ENF-PRIV-001).
//!
//! **Source** (choix de conception, décision du 2026-12-12) : les
//! événements `tracing` qui portent le champ `metric`. Les adaptateurs
//! (`collabview-colab`, `collabview-auth`) ne dépendent pas de
//! `collabview-engine` (02 §2) mais émettent déjà les entrées structurées
//! d'ENF-OBS-001 : le champ `metric` en fait des mesures, sans port
//! supplémentaire. La couche [`MetricsLayer`] a son propre filtre : les
//! métriques ne dépendent pas du niveau de journal (ENF-OBS-003).
//!
//! Vocabulaire (contrat de 10 §4) :
//! - `call` : `op`, `http_status` (100 à 599) **ou** `transport`
//!   (`timeout`, `network`), `duration_ms` — une tentative d'appel sortant ;
//! - `retry` : `op` — une relance (ENF-COL-001) ;
//! - `token_refresh` : `token_kind` (`oauth`, `runtime`), `outcome` (`ok`,
//!   `failed`) ;
//! - `runtime_created` — arc `requested → starting` ;
//! - `runtime_stopped` : `stop_reason` (liste fermée de 06 §2) — arrivée en
//!   `stopped`, `lost` ou `failed` ;
//! - `cu_estimated` : `known_cu` (incrément, fini, ≥ 0),
//!   `unknown_rate_runtimes`, `minimum` ;
//! - `error` : `source` (`ipc`, `notice`), `error_code` ;
//! - `transfer` : `direction` (`upload`, `download`), `bytes` — octets
//!   bruts d'un fichier transférés par une requête au runtime (envoi
//!   réussi d'un morceau, octets remis par un téléchargement), émis par
//!   `collabview-colab` (jalon 5, lot A ; octets transférés d'ENF-OBS-010).
//!
//! **Aucune donnée personnelle** : chaque libellé est contrôlé (listes
//! fermées, ou nom `[a-z][a-z0-9_]*` pour `op`, `[A-Z][A-Z0-9_]*` pour un
//! code, 64 caractères au plus). Un événement hors règle n'est jamais rangé
//! sous un libellé voisin : il est compté dans `rejected_events`. Le premier
//! refus de chaque nature dans la session est journalisé en `WARN`
//! (`op = "metrics"`, `metric_kind`, `reason`), jamais avec la valeur
//! refusée ; les suivants sont comptés sans journal (décision du
//! 2026-12-12).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use collabview_core::cost::Estimate;
use collabview_core::runtime::StopReason;
use tracing::field::{Field, Visit};
use tracing::{Event, Metadata, Subscriber};
use tracing_subscriber::filter::{FilterFn, LevelFilter, filter_fn};
use tracing_subscriber::layer::{Context, Layer};

/// Nom du champ qui marque un événement de mesure.
pub const METRIC_FIELD: &str = "metric";

/// Longueur maximale d'un libellé.
const MAX_LABEL_LEN: usize = 64;

/// Latences sous ce seuil (ms) : gardées exactes.
pub const LATENCY_EXACT_BELOW_MS: u64 = 128;

/// Intervalle d'histogramme d'une latence : la valeur elle-même sous
/// [`LATENCY_EXACT_BELOW_MS`], sinon la borne haute d'un intervalle à
/// 7 bits significatifs (écart relatif < 1/64). Mémoire bornée quel que
/// soit le nombre d'appels.
#[must_use]
pub fn latency_bucket(ms: u64) -> u64 {
    if ms < LATENCY_EXACT_BELOW_MS {
        return ms;
    }
    let shift = 64 - ms.leading_zeros() - 7;
    let upper = ((u128::from(ms >> shift) + 1) << shift) - 1;
    u64::try_from(upper).unwrap_or(u64::MAX)
}

/// Résumé des latences d'une `op` : percentiles au rang le plus proche,
/// sur l'histogramme (valeurs de [`latency_bucket`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatencySummary {
    /// Nombre de tentatives mesurées.
    pub count: u64,
    /// Médiane (ms).
    pub p50_ms: u64,
    /// 95ᵉ percentile (ms).
    pub p95_ms: u64,
}

/// Valeurs des métriques depuis le lancement.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MetricsSnapshot {
    /// Tentatives d'appel par `op`, puis par statut (`"200"`, `"429"`,
    /// `"timeout"`, `"network"`).
    pub calls: BTreeMap<String, BTreeMap<String, u64>>,
    /// Relances par `op`.
    pub retries: BTreeMap<String, u64>,
    /// Latence par `op`.
    pub latency_ms: BTreeMap<String, LatencySummary>,
    /// Rafraîchissements de jetons par jeton (`oauth`, `runtime`), puis par
    /// issue (`ok`, `failed`).
    pub token_refreshes: BTreeMap<String, BTreeMap<String, u64>>,
    /// Runtimes créés (arc `requested → starting`).
    pub runtimes_created: u64,
    /// Runtimes arrêtés par `stop_reason`.
    pub runtimes_stopped: BTreeMap<String, u64>,
    /// CU estimés de la session (depuis le lancement) : somme des CU au
    /// taux connu, plus grand nombre de runtimes facturés au taux inconnu
    /// vu (somme partielle), minimum (runtime `discovered`).
    pub session_cu: Estimate,
    /// Erreurs par source (`ipc` : `AppError` rendue par une commande ;
    /// `notice` : mode dégradé levé), puis par code.
    pub errors: BTreeMap<String, BTreeMap<String, u64>>,
    /// Événements marqués refusés (libellé hors règle, champ absent).
    pub rejected_events: u64,
    /// Octets transférés par sens (`upload`, `download`).
    pub transferred_bytes: BTreeMap<String, u64>,
}

#[derive(Debug, Default)]
struct Histogram {
    buckets: BTreeMap<u64, u64>,
    count: u64,
}

impl Histogram {
    fn record(&mut self, ms: u64) {
        *self.buckets.entry(latency_bucket(ms)).or_default() += 1;
        self.count += 1;
    }

    /// Rang le plus proche : plus petite valeur dont le cumul atteint
    /// `ceil(p × n / 100)`.
    fn percentile(&self, p: u64) -> u64 {
        let rank = (p * self.count).div_ceil(100).max(1);
        let mut seen = 0;
        for (value, n) in &self.buckets {
            seen += n;
            if seen >= rank {
                return *value;
            }
        }
        // Inatteignable : le cumul final vaut `count` ≥ `rank`.
        self.buckets.keys().next_back().copied().unwrap_or_default()
    }
}

#[derive(Debug, Default)]
struct Inner {
    calls: BTreeMap<String, BTreeMap<String, u64>>,
    retries: BTreeMap<String, u64>,
    latency: BTreeMap<String, Histogram>,
    token_refreshes: BTreeMap<String, BTreeMap<String, u64>>,
    runtimes_created: u64,
    runtimes_stopped: BTreeMap<String, u64>,
    session_cu: Estimate,
    errors: BTreeMap<String, BTreeMap<String, u64>>,
    rejected_events: u64,
    transferred_bytes: BTreeMap<String, u64>,
    /// Natures dont un refus a déjà été journalisé.
    warned_kinds: BTreeSet<&'static str>,
}

/// Registre partagé des métriques d'un abonné.
#[derive(Debug, Clone, Default)]
pub(crate) struct Metrics(Arc<Mutex<Inner>>);

impl Metrics {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Valeurs courantes.
    pub(crate) fn snapshot(&self) -> MetricsSnapshot {
        let i = self.inner();
        MetricsSnapshot {
            calls: i.calls.clone(),
            retries: i.retries.clone(),
            latency_ms: i
                .latency
                .iter()
                .map(|(op, h)| {
                    (
                        op.clone(),
                        LatencySummary {
                            count: h.count,
                            p50_ms: h.percentile(50),
                            p95_ms: h.percentile(95),
                        },
                    )
                })
                .collect(),
            token_refreshes: i.token_refreshes.clone(),
            runtimes_created: i.runtimes_created,
            runtimes_stopped: i.runtimes_stopped.clone(),
            session_cu: i.session_cu,
            errors: i.errors.clone(),
            rejected_events: i.rejected_events,
            transferred_bytes: i.transferred_bytes.clone(),
        }
    }

    fn apply(&self, m: Measure) {
        let mut i = self.inner();
        match m {
            Measure::Call { op, status, ms } => {
                *i.calls
                    .entry(op.clone())
                    .or_default()
                    .entry(status)
                    .or_default() += 1;
                i.latency.entry(op).or_default().record(ms);
            }
            Measure::Retry { op } => *i.retries.entry(op).or_default() += 1,
            Measure::TokenRefresh { token, outcome } => {
                *i.token_refreshes
                    .entry(token.to_owned())
                    .or_default()
                    .entry(outcome.to_owned())
                    .or_default() += 1;
            }
            Measure::Created => i.runtimes_created += 1,
            Measure::Stopped { reason } => {
                *i.runtimes_stopped.entry(reason.to_owned()).or_default() += 1;
            }
            Measure::Cu(e) => {
                i.session_cu.known_cu += e.known_cu;
                i.session_cu.unknown_rate_runtimes = i
                    .session_cu
                    .unknown_rate_runtimes
                    .max(e.unknown_rate_runtimes);
                i.session_cu.minimum |= e.minimum;
            }
            Measure::Transfer { direction, bytes } => {
                let total = i.transferred_bytes.entry(direction.to_owned()).or_default();
                *total = total.saturating_add(bytes);
            }
            Measure::Error { source, code } => {
                *i.errors
                    .entry(source.to_owned())
                    .or_default()
                    .entry(code)
                    .or_default() += 1;
            }
        }
    }

    /// Compte un refus ; vrai pour le premier refus de cette nature dans
    /// la session (seul journalisé, décision du 2026-12-12).
    fn reject(&self, kind: &'static str) -> bool {
        let mut i = self.inner();
        i.rejected_events += 1;
        i.warned_kinds.insert(kind)
    }
}

/// Mesure validée.
enum Measure {
    Call {
        op: String,
        status: String,
        ms: u64,
    },
    Retry {
        op: String,
    },
    TokenRefresh {
        token: &'static str,
        outcome: &'static str,
    },
    Created,
    Stopped {
        reason: &'static str,
    },
    Cu(Estimate),
    Error {
        source: &'static str,
        code: String,
    },
    Transfer {
        direction: &'static str,
        bytes: u64,
    },
}

/// Champs lus sur un événement marqué. Un champ d'un type inattendu reste
/// absent (l'événement est alors refusé).
#[derive(Default)]
struct Fields {
    metric: Option<String>,
    strs: BTreeMap<&'static str, String>,
    uints: BTreeMap<&'static str, u64>,
    floats: BTreeMap<&'static str, f64>,
    bools: BTreeMap<&'static str, bool>,
    invalid: bool,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == METRIC_FIELD {
            self.metric = Some(value.to_owned());
        } else {
            self.strs.insert(field.name(), value.to_owned());
        }
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.uints.insert(field.name(), value);
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        match u64::try_from(value) {
            Ok(v) => {
                self.uints.insert(field.name(), v);
            }
            // Un entier négatif n'est jamais une mesure valable.
            Err(_) => self.invalid = true,
        }
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.floats.insert(field.name(), value);
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.bools.insert(field.name(), value);
    }
    fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}
}

fn is_name(s: &str, upper: bool) -> bool {
    let first_ok = |c: char| {
        if upper {
            c.is_ascii_uppercase()
        } else {
            c.is_ascii_lowercase()
        }
    };
    let rest_ok = |c: char| {
        c == '_'
            || c.is_ascii_digit()
            || if upper {
                c.is_ascii_uppercase()
            } else {
                c.is_ascii_lowercase()
            }
    };
    !s.is_empty()
        && s.len() <= MAX_LABEL_LEN
        && s.chars().next().is_some_and(first_ok)
        && s.chars().all(rest_ok)
}

fn closed(value: Option<&String>, allowed: &[&'static str]) -> Option<&'static str> {
    let v = value?;
    allowed.iter().copied().find(|a| *a == v.as_str())
}

/// Refus d'une mesure : nature de la métrique et raison, toutes deux
/// statiques. **Jamais la valeur refusée**, qui peut être une donnée
/// personnelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rejection {
    /// Nature (`call`, `retry`…), ou `unknown` pour une nature hors
    /// vocabulaire (la valeur reçue n'est pas reprise).
    pub(crate) kind: &'static str,
    /// Champ absent ou hors règle, ou `unknown_metric`, `negative_integer`.
    pub(crate) reason: &'static str,
}

/// Natures connues (vocabulaire de 10 §4).
const KINDS: &[&str] = &[
    "call",
    "retry",
    "token_refresh",
    "runtime_created",
    "runtime_stopped",
    "cu_estimated",
    "error",
    "transfer",
];

impl Fields {
    // Libellés libres (`op`, code d'erreur) : seule la forme est contrôlée
    // (`is_name`), sans liste fermée ni plafond du nombre de valeurs
    // distinctes. Contrainte des émetteurs (décision du 2026-12-12) : ils
    // passent tous des chaînes statiques (`&'static str` : nom d'opération,
    // `ErrorCode::as_str`), jamais une valeur calculée ; le nombre de
    // libellés, donc la mémoire du registre, reste ainsi borné par le code.
    fn op(&self) -> Result<String, &'static str> {
        self.strs
            .get("op")
            .filter(|s| is_name(s, false))
            .cloned()
            .ok_or("op")
    }

    fn status(&self) -> Result<String, &'static str> {
        match (self.uints.get("http_status"), self.strs.get("transport")) {
            (Some(s), None) if (100..=599).contains(s) => Ok(s.to_string()),
            (None, t @ Some(_)) => closed(t, &["timeout", "network"])
                .map(str::to_owned)
                .ok_or("transport"),
            _ => Err("http_status"),
        }
    }

    fn parse(&self) -> Result<Measure, Rejection> {
        let kind = match self.metric.as_deref() {
            Some(k) => KINDS.iter().copied().find(|x| *x == k),
            None => None,
        };
        let Some(kind) = kind else {
            return Err(Rejection {
                kind: "unknown",
                reason: "unknown_metric",
            });
        };
        if self.invalid {
            return Err(Rejection {
                kind,
                reason: "negative_integer",
            });
        }
        self.measure(kind)
            .map_err(|reason| Rejection { kind, reason })
    }

    fn measure(&self, kind: &'static str) -> Result<Measure, &'static str> {
        let str_field = |name: &'static str| self.strs.get(name).ok_or(name);
        match kind {
            "call" => Ok(Measure::Call {
                op: self.op()?,
                status: self.status()?,
                ms: *self.uints.get("duration_ms").ok_or("duration_ms")?,
            }),
            "retry" => Ok(Measure::Retry { op: self.op()? }),
            "token_refresh" => Ok(Measure::TokenRefresh {
                token: closed(self.strs.get("token_kind"), &["oauth", "runtime"])
                    .ok_or("token_kind")?,
                outcome: closed(self.strs.get("outcome"), &["ok", "failed"]).ok_or("outcome")?,
            }),
            "runtime_created" => Ok(Measure::Created),
            "runtime_stopped" => Ok(Measure::Stopped {
                reason: StopReason::parse(str_field("stop_reason")?)
                    .ok_or("stop_reason")?
                    .as_str(),
            }),
            "cu_estimated" => {
                let known_cu = *self.floats.get("known_cu").ok_or("known_cu")?;
                if !known_cu.is_finite() || known_cu < 0.0 {
                    return Err("known_cu");
                }
                Ok(Measure::Cu(Estimate {
                    known_cu,
                    unknown_rate_runtimes: self
                        .uints
                        .get("unknown_rate_runtimes")
                        .and_then(|v| u32::try_from(*v).ok())
                        .ok_or("unknown_rate_runtimes")?,
                    minimum: *self.bools.get("minimum").ok_or("minimum")?,
                }))
            }
            "error" => Ok(Measure::Error {
                source: closed(self.strs.get("source"), &["ipc", "notice"]).ok_or("source")?,
                code: self
                    .strs
                    .get("error_code")
                    .filter(|s| is_name(s, true))
                    .cloned()
                    .ok_or("error_code")?,
            }),
            "transfer" => Ok(Measure::Transfer {
                direction: closed(self.strs.get("direction"), &["upload", "download"])
                    .ok_or("direction")?,
                bytes: *self.uints.get("bytes").ok_or("bytes")?,
            }),
            _ => Err("unknown_metric"),
        }
    }
}

/// Journalisation d'un refus (`WARN`), hors de la chaîne `tracing` : une
/// couche qui émettrait un événement pendant `on_event` serait perdue
/// (abonné de fil, `tracing-core` refuse la réentrée) ou rebouclée (abonné
/// global). La racine (`telemetry::build_subscriber`) écrit la ligne
/// directement dans le journal JSON, au niveau courant.
pub(crate) type RejectionSink = Arc<dyn Fn(Rejection) + Send + Sync>;

/// Couche d'agrégation des événements marqués.
pub(crate) struct MetricsLayer {
    pub(crate) metrics: Metrics,
    pub(crate) on_reject: RejectionSink,
}

impl<S: Subscriber> Layer<S> for MetricsLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        match fields.parse() {
            Ok(m) => self.metrics.apply(m),
            Err(r) => {
                // Verrou relâché avant l'écriture du journal.
                if self.metrics.reject(r.kind) {
                    (self.on_reject)(r);
                }
            }
        }
    }
}

/// Filtre propre à [`MetricsLayer`] : les seuls événements qui portent le
/// champ `metric`, quel que soit le niveau de journal ; les mesures sont
/// émises en `DEBUG` au plus bas.
pub(crate) fn metric_filter() -> FilterFn<impl Fn(&Metadata<'_>) -> bool> {
    filter_fn(|meta: &Metadata<'_>| meta.is_event() && meta.fields().field(METRIC_FIELD).is_some())
        .with_max_level_hint(LevelFilter::DEBUG)
}
