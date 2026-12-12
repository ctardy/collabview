//! Réconciliation, décisions pures (06 §5, EXF-RTM-003, EXF-RTM-009,
//! EXF-RTM-020, ENF-RES-011).
//!
//! Entrées : les enregistrements locaux et la liste distante
//! (`runtimes.list`). Sortie : une décision par runtime, exécutée par
//! `collabview_engine::pilot`. Aucune décision ne crée de runtime : le seul
//! `POST` possible est le **rejeu** du même `requestId` et du même
//! `runtimeId` (06 §2, A-01), idempotent par contrat.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use time::UtcDateTime;

use crate::colab::RuntimeSpecKey;
use crate::ids::{InstallationId, RuntimeId};
use crate::runtime::{Origin, RuntimeRecord, StopReason, classify_unknown, is_other_installation};
use crate::state::RuntimeState;

/// Période normale de la réconciliation (06 §5) : 60 s.
pub const RECONCILE_PERIOD: Duration = Duration::from_secs(60);

/// Période maximale quand le quota de l'API est dépassé (ENF-RES-011).
pub const RECONCILE_MAX_PERIOD: Duration = Duration::from_secs(600);

/// Délai après lequel un runtime resté `stopping` voit son `delete`
/// retenté (06 §5, cas 6) : 2 min.
pub const STOPPING_RETRY_AFTER: Duration = Duration::from_secs(120);

/// Période suivante (ENF-RES-011) : doublée, jusqu'à 10 min, si le quota
/// est dépassé durablement ; sinon la période normale.
#[must_use]
pub fn next_reconcile_period(current: Duration, rate_limited: bool) -> Duration {
    if rate_limited {
        current.saturating_mul(2).min(RECONCILE_MAX_PERIOD)
    } else {
        RECONCILE_PERIOD
    }
}

/// Vue locale d'un runtime pour la réconciliation.
#[derive(Debug, Clone, Copy)]
pub struct LocalView<'a> {
    /// Enregistrement.
    pub record: &'a RuntimeRecord,
    /// Une tâche de création (POST, attente, sonde) est en cours dans ce
    /// processus : la réconciliation ne s'en mêle pas.
    pub creating: bool,
    /// Un `delete` a été émis par ce processus pour ce runtime.
    pub delete_issued: bool,
    /// Durée (monotone) depuis l'entrée en `stopping`.
    pub stopping_for: Option<Duration>,
}

/// Runtime vu dans `runtimes.list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSeen {
    /// Identifiant.
    pub id: RuntimeId,
    /// Type.
    pub key: RuntimeSpecKey,
}

/// Contexte des décisions.
#[derive(Debug, Clone, Copy)]
pub struct ReconcileContext<'a> {
    /// Identifiant de cette installation (EXF-DAT-008).
    pub installation: &'a InstallationId,
    /// Heure murale.
    pub now: UtcDateTime,
    /// `runtimes.creation_timeout_min` : fenêtre de rejeu (06 §2).
    pub creation_timeout: Duration,
    /// Plafond journalier atteint (revérifié avant tout rejeu).
    pub daily_cap_reached: bool,
    /// `runtimes.max_app_runtimes`.
    pub max_app_runtimes: u32,
    /// Accélérateurs chers (confirmation revérifiée avant tout rejeu).
    pub expensive_accelerators: &'a [String],
}

/// Comment résoudre un `requested` absent de la liste (EXF-RTM-003).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolve {
    /// Par l'opération enregistrée.
    Operation(String),
    /// Rejeu du même `POST` (même `requestId`, même `runtimeId`).
    Replay,
    /// Dans la fenêtre, rejeu refusé (plafond, confirmation) : aucun
    /// `POST` ; l'enregistrement reste `requested` jusqu'à la sortie de la
    /// fenêtre, car un 404 n'y suffit jamais pour conclure (A-01).
    WaitInWindow,
    /// Hors fenêtre, absent de la liste : `failed`, aucun `POST`.
    Expired,
}

/// Décision de réconciliation pour un runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Cas 1 : distant connu, local actif.
    Refresh(RuntimeId),
    /// Cas 2 : inconnu localement, préfixe de cette installation → `app`,
    /// `GuardEvent` `reclassified` (EXF-RTM-009).
    Reclassify {
        /// Identifiant.
        id: RuntimeId,
        /// Type.
        key: RuntimeSpecKey,
    },
    /// Cas 3 : local `requested` ou `failed`, présent → rattaché
    /// (`→ starting`).
    Attach(RuntimeId),
    /// Cas 4 : inconnu localement, autre préfixe → `discovered`.
    Discover {
        /// Identifiant.
        id: RuntimeId,
        /// Type.
        key: RuntimeSpecKey,
        /// Préfixe `cv-` d'une autre installation (libellé dédié).
        other_installation: bool,
    },
    /// Cas 5 : local actif, absent, sans `delete` de notre part → `lost`.
    Lost(RuntimeId),
    /// Local `stopping`, absent : la suppression est constatée
    /// (`stopping → stopped`).
    StopConfirmed(RuntimeId),
    /// Cas 6 : `stopping` depuis plus de 2 min, toujours présent.
    RetryDelete(RuntimeId),
    /// Local `requested` absent, sans création en cours (EXF-RTM-003).
    ResolveRequested {
        /// Identifiant.
        id: RuntimeId,
        /// Voie de résolution.
        how: Resolve,
    },
    /// Local `starting` absent, sans sonde en cours : `starting → failed`.
    StartingAbsent(RuntimeId),
    /// **Choix signalé** : runtime dont l'application a demandé la fin
    /// (`delete` émis, ou motif d'arrêt posé), terminé localement mais
    /// encore présent : nouveau `delete` (`allowMissing`), jamais de
    /// rattachement contre la volonté de l'utilisateur.
    Redelete(RuntimeId),
    /// Runtime `lost` de nouveau présent (décision du 2026-12-11) : traité
    /// comme un reclassement, il redevient suivi (`lost → ready`), avec
    /// tous les garde-fous et un seul avis.
    Reappeared(RuntimeId),
}

/// Motifs d'arrêt qui expriment la volonté de mettre fin au runtime.
fn wanted_gone(r: &RuntimeRecord) -> bool {
    !matches!(r.stop_reason, None | Some(StopReason::CreationFailed))
}

/// Vrai si le rejeu est permis (06 §2) : dans la fenêtre, plafond
/// journalier non atteint, place libre (EXF-RTM-007, hors ce runtime), et
/// confirmation « type cher » présente et récente.
fn replay_allowed(v: &LocalView<'_>, ctx: &ReconcileContext<'_>, others_active: u32) -> bool {
    let r = v.record;
    let in_window = r
        .requested_at
        .is_some_and(|at| at <= ctx.now && ctx.now - at < ctx.creation_timeout);
    let expensive = ctx
        .expensive_accelerators
        .iter()
        .any(|a| a == &r.key.accelerator);
    in_window
        && r.request_id.is_some()
        && !ctx.daily_cap_reached
        && others_active < ctx.max_app_runtimes
        && (!expensive || r.confirmed_expensive)
}

fn in_window(r: &RuntimeRecord, ctx: &ReconcileContext<'_>) -> bool {
    creation_window_open(r.requested_at, ctx.now, ctx.creation_timeout)
}

/// Vrai si la fenêtre de création d'un `requested` est encore ouverte
/// (`maintenant − requested_at < creation_timeout`, 06 §2). Une heure
/// murale reculée (`requested_at` dans le futur) laisse la fenêtre
/// ouverte : jamais de conclusion hâtive. Sans `requested_at`, fermée.
#[must_use]
pub fn creation_window_open(
    requested_at: Option<UtcDateTime>,
    now: UtcDateTime,
    creation_timeout: Duration,
) -> bool {
    requested_at.is_some_and(|at| at > now || now - at < creation_timeout)
}

/// Décisions pour `locals` face à `remote` (06 §5).
#[must_use]
pub fn plan(
    locals: &[LocalView<'_>],
    remote: &[RemoteSeen],
    ctx: &ReconcileContext<'_>,
) -> Vec<Decision> {
    let remote_ids: BTreeSet<&str> = remote.iter().map(|r| r.id.as_str()).collect();
    let by_id: BTreeMap<&str, &LocalView<'_>> =
        locals.iter().map(|v| (v.record.id.as_str(), v)).collect();
    let mut out = Vec::new();

    for v in locals {
        let r = v.record;
        let present = remote_ids.contains(r.id.as_str());
        if v.creating {
            continue;
        }
        let decision = match (r.state, present) {
            (RuntimeState::Ready | RuntimeState::Busy | RuntimeState::Unreachable, true) => {
                Some(Decision::Refresh(r.id.clone()))
            }
            (RuntimeState::Ready | RuntimeState::Busy | RuntimeState::Unreachable, false) => {
                Some(Decision::Lost(r.id.clone()))
            }
            (RuntimeState::Stopping, false) => Some(Decision::StopConfirmed(r.id.clone())),
            (RuntimeState::Stopping, true) => v
                .stopping_for
                .is_none_or(|d| d >= STOPPING_RETRY_AFTER)
                .then(|| Decision::RetryDelete(r.id.clone())),
            (RuntimeState::Requested, true) => Some(if wanted_gone(r) {
                Decision::Redelete(r.id.clone())
            } else {
                Decision::Attach(r.id.clone())
            }),
            (RuntimeState::Failed, true) => Some(if v.delete_issued || wanted_gone(r) {
                Decision::Redelete(r.id.clone())
            } else {
                Decision::Attach(r.id.clone())
            }),
            (RuntimeState::Requested, false) => {
                let others_active = u32::try_from(
                    locals
                        .iter()
                        .filter(|o| o.record.id != r.id && o.record.counts_toward_max())
                        .count(),
                )
                .unwrap_or(u32::MAX);
                let how = if let Some(op) = &r.operation_name {
                    Resolve::Operation(op.clone())
                } else if replay_allowed(v, ctx, others_active) && !wanted_gone(r) {
                    Resolve::Replay
                } else if in_window(r, ctx) {
                    Resolve::WaitInWindow
                } else {
                    Resolve::Expired
                };
                Some(Decision::ResolveRequested {
                    id: r.id.clone(),
                    how,
                })
            }
            (RuntimeState::Starting, false) => Some(Decision::StartingAbsent(r.id.clone())),
            // Rattaché après un redémarrage : la sonde reprend (choix
            // signalé), le moteur la relance.
            (RuntimeState::Starting, true) => Some(Decision::Attach(r.id.clone())),
            (RuntimeState::Stopped, true) => Some(Decision::Redelete(r.id.clone())),
            (RuntimeState::Lost, true) => Some(Decision::Reappeared(r.id.clone())),
            (RuntimeState::Stopped | RuntimeState::Lost | RuntimeState::Failed, false) => None,
        };
        out.extend(decision);
    }

    for rs in remote {
        if by_id.contains_key(rs.id.as_str()) {
            continue;
        }
        out.push(match classify_unknown(&rs.id, ctx.installation) {
            Origin::App => Decision::Reclassify {
                id: rs.id.clone(),
                key: rs.key.clone(),
            },
            Origin::Discovered => Decision::Discover {
                id: rs.id.clone(),
                key: rs.key.clone(),
                other_installation: is_other_installation(&rs.id, ctx.installation),
            },
        });
    }
    out
}
