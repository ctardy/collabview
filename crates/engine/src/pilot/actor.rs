//! L'acteur du pilotage : état des runtimes, décisions, publication.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use collabview_core::clock::{Countdown, MonoInstant, UtcDateTime};
use collabview_core::colab::{
    ColabError, CreateRuntime, OperationRef, RemoteRuntime, RuntimeSpecKey,
};
use collabview_core::cost::{CuRate, estimated_cu};
use collabview_core::expiry::RefreshExpiry;
use collabview_core::gateway::GatewayError;
use collabview_core::guard::{
    Activity, CapLevel, CreateContext, CreatePlan, DailyMeter, GUARD_COUNTDOWN, GuardEvent,
    GuardEventKind, GuardReason, admit_create, cap_level, idle_stop_due, preventive_stop_due,
    resets_idle,
};
use collabview_core::reconcile::{
    Decision, LocalView, RECONCILE_PERIOD, ReconcileContext, RemoteSeen, Resolve,
    creation_window_open, next_reconcile_period, plan,
};
use collabview_core::repo::{PilotWrite, StoreError};
use collabview_core::runtime::{
    JupyterRequest, Origin, RuntimeRecord, StopReason, after_jupyter_answer, after_jupyter_failure,
    is_other_installation,
};
use collabview_core::state::{RuntimeState, StateMachine as _};
use collabview_core::{RuntimeId, RuntimeName, Ulid};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::flows::{self, Creation};
use super::{
    AuthStatus, BlindCause, CountdownStatus, EVENT_LOG_CAPACITY, GlobalStop, Notice, PilotError,
    PilotPorts, PilotSettings, PilotSnapshot, PilotStart, RuntimeStatus, StopAllReport,
    StopConfirmation, StopOutcome, UnknownRun,
};
use crate::runtime::RuntimeAccessError;
use crate::supervisor::ActorSender;
use crate::timing::persisted_elapsed;
use crate::transition::transition;
use tracing::Instrument as _;

type Reply<T> = oneshot::Sender<T>;

/// Motif d'un arrêt global.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopAllReason {
    /// Arrêt d'urgence (EXF-CST-014).
    Emergency,
    /// Fermeture avec arrêt des runtimes (ENF-CNC-003).
    AppExit,
}

/// Ordre reçu par l'acteur.
#[derive(Debug)]
pub enum Msg {
    /// Admission d'une création : réserve une place sous le jeton choisi
    /// par l'appelant (sa garde de réservation existe avant l'envoi : une
    /// demande abandonnée libère toujours sa place).
    Admit {
        /// Jeton de réservation.
        token: u64,
        /// Type.
        key: RuntimeSpecKey,
        /// Éligibilité lue chez Colab.
        eligible: bool,
        /// Taux applicable.
        rate: Option<CuRate>,
        /// Réponse : confirmations exigées.
        reply: Reply<Result<CreatePlan, PilotError>>,
    },
    /// Abandon d'une réservation.
    Release {
        /// Jeton.
        token: u64,
    },
    /// Engagement de la création, confirmations obtenues.
    Commit {
        /// Jeton.
        token: u64,
        /// Type cher confirmé.
        confirmed_expensive: bool,
        /// Réponse.
        reply: Reply<Result<RuntimeId, PilotError>>,
    },
    /// Fermeture de l'application : heure enregistrée (EXF-RTM-031).
    RecordExit {
        /// Réponse, une fois l'heure validée en base.
        reply: Reply<Result<(), PilotError>>,
    },
    /// Arrêt demandé par l'utilisateur.
    Stop {
        /// Runtime.
        id: RuntimeId,
        /// Confirmation native obtenue (runtime `discovered`).
        confirmed: bool,
        /// Réponse.
        reply: Reply<Result<(), PilotError>>,
    },
    /// Arrêt de tous les runtimes `app`.
    StopAll {
        /// Motif.
        reason: StopAllReason,
        /// Réponse, quand toutes les suppressions ont répondu.
        reply: Reply<Result<StopAllReport, PilotError>>,
    },
    /// Délai de l'arrêt propre écoulé (ENF-CNC-003).
    StopAllExpired {
        /// Rapport, suppressions inachevées en `TimedOut`.
        reply: Reply<Result<StopAllReport, PilotError>>,
    },
    /// Activité (EXF-CST-011).
    Activity {
        /// Runtime.
        id: RuntimeId,
        /// Nature.
        activity: Activity,
    },
    /// Annulation du compte à rebours d'inactivité.
    CancelCountdown {
        /// Runtime.
        id: RuntimeId,
        /// Réponse.
        reply: Reply<Result<(), PilotError>>,
    },
    /// Relèvement confirmé du plafond de session.
    RaiseCap {
        /// Runtime.
        id: RuntimeId,
        /// Nouveau plafond.
        new_cap_cu: f64,
        /// Réponse.
        reply: Reply<Result<(), PilotError>>,
    },
    /// État de la connexion.
    SetAuth {
        /// État.
        status: AuthStatus,
    },
    /// Passe des garde-fous.
    Tick {
        /// Réponse, si l'appelant attend la fin de la passe.
        reply: Option<Reply<Result<(), PilotError>>>,
    },
    /// Réconciliation.
    Reconcile {
        /// Réponse : décisions prises.
        reply: Reply<Result<Vec<Decision>, PilotError>>,
    },
    /// Résultat d'une tâche fille.
    Internal(Internal),
}

/// Résultat d'une tâche fille.
#[derive(Debug)]
pub enum Internal {
    /// `POST` accepté : nom de l'opération (à persister aussitôt).
    OperationKnown { id: RuntimeId, op: OperationRef },
    /// Opération terminée : runtime créé.
    Started {
        id: RuntimeId,
        remote: RemoteRuntime,
    },
    /// Création refusée, rien n'a été créé ; jamais relancée (ENF-COL-006).
    CreationRefused { id: RuntimeId, error: ColabError },
    /// Issue inconnue : l'enregistrement reste `requested`.
    OutcomeUnknown { id: RuntimeId, error: ColabError },
    /// Création annulée avant le `POST`.
    CreationAborted { id: RuntimeId },
    /// Opération non terminée dans `creation_timeout`.
    CreationTimedOut { id: RuntimeId },
    /// Opération enregistrée inconnue de Colab (404) lors d'une reprise :
    /// le runtime est absent de la liste (EXF-RTM-003, décision du
    /// 2026-12-11).
    OperationGone { id: RuntimeId },
    /// Jupyter répond.
    Ready { id: RuntimeId },
    /// Délai de démarrage dépassé (EXF-RTM-004).
    StartupTimedOut { id: RuntimeId },
    /// Session Jupyter impossible (URL refusée).
    StartupFailed { id: RuntimeId, error: GatewayError },
    /// Résultat d'un `delete`.
    Deleted {
        id: RuntimeId,
        result: Result<(), ColabError>,
    },
    /// Résultat de `runtimes.list`.
    Listed {
        result: Result<Vec<RemoteRuntime>, ColabError>,
        reply: Reply<Result<Vec<Decision>, PilotError>>,
    },
    /// Lecture unique des runs (EXF-RTM-010) et issue de l'accès à
    /// Jupyter (ENF-RES-012).
    RunScan {
        id: RuntimeId,
        result: UnknownRun,
        jupyter: Result<(), RuntimeAccessError>,
    },
}

/// Runtime suivi par l'acteur.
#[derive(Debug)]
struct Entry {
    rec: RuntimeRecord,
    /// Dernière activité, horloge monotone (EXF-DAT-007).
    activity: MonoInstant,
    /// Inactivité déjà écoulée avant `activity` (recalculée au démarrage
    /// depuis `last_activity_at`, EXF-DAT-007) ; zéro après une activité.
    idle_base: Duration,
    /// Coût de session : durée déjà comptée + ancre monotone.
    cost_base: Duration,
    cost_anchor: MonoInstant,
    /// Tâche de création ou sonde en cours.
    creating: bool,
    /// Arrêt demandé pendant la création : appliqué à son issue.
    cancel_requested: bool,
    /// Rejeu du POST en cours (EXF-RTM-003) : un refus est suivi d'un
    /// `delete` par précaution (06 §2).
    replaying: bool,
    /// Annule le `POST` non encore envoyé, ou la sonde.
    task_token: CancellationToken,
    delete_issued: bool,
    delete_in_flight: bool,
    /// Arrêt en cours décidé par un arrêt d'urgence ou de fermeture
    /// (décision du 2026-12-12, 06 §2) : ses `delete` partent avant
    /// l'écriture et même si elle échoue. Tient à l'arrêt en cours, pas au
    /// motif enregistré ; jamais relu après un redémarrage.
    forced_stop: bool,
    stopping_since: Option<MonoInstant>,
    countdown: Option<(GuardReason, Countdown)>,
    alerted: bool,
    cap_not_applicable_noted: bool,
    unknown_run: UnknownRun,
    other_installation: bool,
    stop_failed: Option<String>,
    creation_error: Option<String>,
    /// Création lancée par cette installation : âge à l'ancre + ancre
    /// monotone (créations rapprochées, EXF-RTM-011).
    created: Option<(Duration, MonoInstant)>,
    /// Passage en `lost` (horloge monotone) : si le runtime réapparaît, il
    /// a tourné depuis (somme du jour).
    lost_at: Option<MonoInstant>,
}

impl Entry {
    fn new(rec: RuntimeRecord, now: MonoInstant, cost_base: Duration) -> Self {
        Self {
            rec,
            activity: now,
            idle_base: Duration::ZERO,
            cost_base,
            cost_anchor: now,
            creating: false,
            cancel_requested: false,
            replaying: false,
            task_token: CancellationToken::new(),
            delete_issued: false,
            delete_in_flight: false,
            forced_stop: false,
            stopping_since: None,
            countdown: None,
            alerted: false,
            cap_not_applicable_noted: false,
            unknown_run: UnknownRun::NotChecked,
            other_installation: false,
            stop_failed: None,
            creation_error: None,
            created: None,
            lost_at: None,
        }
    }

    /// Facturé : de la demande à l'arrêt (06 §3, `RuntimeRecord::usage`).
    fn billed(&self) -> bool {
        matches!(
            self.rec.state,
            RuntimeState::Requested
                | RuntimeState::Starting
                | RuntimeState::Ready
                | RuntimeState::Busy
                | RuntimeState::Unreachable
                | RuntimeState::Stopping
        )
    }

    /// Âge de la création lancée par cette installation, s'il y en a une.
    fn creation_age(&self, now: MonoInstant) -> Option<Duration> {
        self.created
            .map(|(age, anchor)| age + now.saturating_duration_since(anchor))
    }

    fn session_elapsed(&self, now: MonoInstant) -> Duration {
        self.cost_base + now.saturating_duration_since(self.cost_anchor)
    }

    fn stoppable(&self) -> bool {
        matches!(
            self.rec.state,
            RuntimeState::Ready | RuntimeState::Busy | RuntimeState::Unreachable
        )
    }
}

struct StopAllWait {
    reason: StopAllReason,
    pending: BTreeSet<String>,
    results: BTreeMap<String, (RuntimeId, StopOutcome)>,
    discovered: Vec<RuntimeId>,
    replies: Vec<Reply<Result<StopAllReport, PilotError>>>,
    /// Première écriture refusée pendant l'arrêt, rendue dans le rapport
    /// (jamais avalée ; décision du 2026-12-12).
    store_error: Option<StoreError>,
}

/// Action distante dont la trace doit d'abord être validée en base
/// (06 §2) : lancée seulement si l'écriture de fin de message réussit.
enum Effect {
    /// `delete_runtime` (après `stop_reason` et `stopping`, ou `failed`).
    /// `forced` : arrêt d'urgence (EXF-CST-014) ou de fermeture
    /// (ENF-CNC-002/003), lancé **avant** l'écriture et même si elle échoue
    /// (décision du 2026-12-12, 06 §2).
    Delete { id: RuntimeId, forced: bool },
    /// Reprise d'une opération enregistrée, ou rejeu du même `POST`
    /// (EXF-RTM-003).
    Create(Creation),
}

/// Réponse remise après la publication de l'instantané ; reçoit l'erreur
/// d'écriture en base du message, s'il y en a une.
type Delivery = Box<dyn FnOnce(Option<&StoreError>) + Send>;

/// Recul des retentatives d'écriture (décision du 2026-12-12, 06 §2) :
/// premier délai, puis doublé à chaque échec jusqu'au plafond.
const WRITE_BACKOFF_MIN: Duration = Duration::from_secs(1);
const WRITE_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Issue de l'écriture de fin de message.
enum Flush {
    /// Validée (`true` : quelque chose a été écrit).
    Written(bool),
    /// Refusée par la base.
    Failed(StoreError),
    /// Non tentée : recul en cours après un échec, et rien dans le message
    /// n'en dépend (ni action distante ni réponse vérifiée). Vaut échec.
    Deferred(StoreError),
}

/// Recul en cours après un échec d'écriture.
struct Backoff {
    error: StoreError,
    from: MonoInstant,
    delay: Duration,
}

pub(super) struct Actor {
    ports: PilotPorts,
    settings: Arc<PilotSettings>,
    entries: BTreeMap<String, Entry>,
    reservations: BTreeMap<u64, (RuntimeSpecKey, Option<CuRate>, bool)>,
    /// Jetons de réservation annulés par un arrêt global (confirmations en
    /// attente abandonnées, décision du 2026-12-11).
    cancelled: BTreeSet<u64>,
    /// Jeton des arrêts globaux : chaque arrêt d'urgence ou de fermeture
    /// l'annule et le remplace ; les confirmations ouvertes sous l'ancien
    /// sont abandonnées.
    global_stop: GlobalStop,
    /// Somme du jour, accumulée sur l'horloge monotone (EXF-CST-013).
    meter: DailyMeter,
    /// Dernier instant compté dans la mesure `cu_estimated` (ENF-OBS-010).
    cu_last: MonoInstant,
    events: VecDeque<GuardEvent>,
    /// `GuardEvent` pas encore validés en base (écrits en fin de message,
    /// avant toute action distante ou réponse).
    pending_events: VecDeque<GuardEvent>,
    /// Dernier état validé en base de chaque runtime : toute différence avec
    /// l'enregistrement courant est écrite en fin de message.
    persisted: BTreeMap<String, RuntimeRecord>,
    /// Actions distantes du message en cours, lancées après l'écriture.
    effects: Vec<Effect>,
    /// `delete` forcés lancés avant l'écriture du message en cours.
    forced_launched: Vec<RuntimeId>,
    /// Une réponse du message dépend de l'écriture : elle est tentée même
    /// pendant le recul.
    write_needed: bool,
    /// Recul des retentatives après un échec d'écriture.
    backoff: Option<Backoff>,
    /// Dernière erreur d'écriture en base (bandeau), effacée à la première
    /// écriture complète réussie.
    store_error: Option<String>,
    notices: Vec<Notice>,
    auth: AuthStatus,
    guards_blind: Option<BlindCause>,
    first_reconcile_done: bool,
    reconcile_period: Duration,
    rate_limited_until: Option<UtcDateTime>,
    closed_at: Option<UtcDateTime>,
    closure_reported: bool,
    /// Base en lecture seule (06 §2, décision du 2026-12-12) : créations
    /// refusées avec cette erreur ; aucune action distante hors des
    /// suppressions forcées (arrêt d'urgence, fermeture).
    read_only: Option<StoreError>,
    /// Arrêt de fermeture reçu (`StopAll(AppExit)`) : admission fermée
    /// pour toujours (06 §2, décision du 2026-12-12).
    exiting: bool,
    stop_all: Option<StopAllWait>,
    state_tx: watch::Sender<PilotSnapshot>,
    self_tx: mpsc::Sender<Msg>,
    tasks: JoinSet<()>,
    /// Réponses à remettre **après** l'écriture en base et la publication
    /// de l'instantané : un appelant qui relit l'instantané après la
    /// réponse voit l'effet de sa demande, et cet effet est durable.
    outbox: Vec<Delivery>,
}

impl Actor {
    pub(super) fn new(
        ports: PilotPorts,
        settings: Arc<PilotSettings>,
        start: PilotStart,
        state_tx: watch::Sender<PilotSnapshot>,
        sender: ActorSender<Msg>,
        global_stop: GlobalStop,
    ) -> Self {
        let mono = ports.clock.monotonic();
        let now = ports.clock.now();
        let meter = DailyMeter::start(&start.records, now, mono, settings.local_offset);
        let mut entries = BTreeMap::new();
        // Les enregistrements fournis viennent de la base (`Pilot::load`).
        let persisted: BTreeMap<String, RuntimeRecord> = start
            .records
            .iter()
            .map(|r| (r.id.as_str().to_owned(), r.clone()))
            .collect();
        let mut events: VecDeque<GuardEvent> = start.events.into_iter().collect();
        while events.len() > EVENT_LOG_CAPACITY {
            events.pop_front();
        }
        for rec in start.records {
            let since = rec.requested_at.unwrap_or(rec.first_seen_at);
            let base = persisted_elapsed("runtime_session_cost", since, now);
            let mut e = Entry::new(rec, mono, base);
            // Inactivité recalculée depuis l'heure murale persistée.
            e.idle_base = persisted_elapsed("runtime_idle", e.rec.last_activity_at, now);
            // `stopping` lu en base : aucun `delete` n'est en vol après un
            // redémarrage, quelle que soit `stopping_since` (03 §4) ;
            // nouvelle tentative dès la première réconciliation
            // (`stopping_since` monotone absente).
            // Création lancée par cette installation avant le redémarrage :
            // elle compte dans la fenêtre des créations rapprochées.
            if let (Origin::App, Some(_), Some(at)) =
                (e.rec.origin, e.rec.request_id, e.rec.requested_at)
            {
                e.created = Some((persisted_elapsed("runtime_created", at, now), mono));
            }
            entries.insert(e.rec.id.as_str().to_owned(), e);
        }
        Self {
            ports,
            settings,
            entries,
            reservations: BTreeMap::new(),
            cancelled: BTreeSet::new(),
            global_stop,
            meter,
            cu_last: mono,
            events,
            pending_events: VecDeque::new(),
            persisted,
            effects: Vec::new(),
            forced_launched: Vec::new(),
            write_needed: false,
            backoff: None,
            store_error: None,
            notices: Vec::new(),
            auth: AuthStatus::Disconnected,
            guards_blind: None,
            first_reconcile_done: false,
            reconcile_period: RECONCILE_PERIOD,
            rate_limited_until: None,
            closed_at: start.closed_at,
            read_only: start.read_only,
            exiting: false,
            closure_reported: false,
            stop_all: None,
            state_tx,
            self_tx: sender.raw(),
            tasks: JoinSet::new(),
            outbox: Vec::new(),
        }
    }

    /// Boucle de l'acteur. Les arrêts globaux (urgence, fermeture) arrivent
    /// par `prio`, servie en premier : ils ne font jamais la queue derrière
    /// les ordres ordinaires (décision du 2026-12-12, 06 §2).
    pub(super) async fn run(
        self,
        rx: mpsc::Receiver<Msg>,
        prio: mpsc::Receiver<Msg>,
        token: CancellationToken,
    ) {
        let mut rx = rx;
        let mut prio = prio;
        // Déclaré en dernier, donc détruit en premier si la tâche est
        // abandonnée : les tâches filles (`JoinSet`) sont annulées avant que
        // les canaux ne se ferment. Un appelant qui voit le pilotage arrêté
        // ne verra plus aucun appel distant d'une tâche fille.
        let mut actor = self;
        actor.publish();
        loop {
            let msg = tokio::select! {
                biased;
                () = token.cancelled() => break,
                Some(msg) = prio.recv() => msg,
                msg = rx.recv() => match msg {
                    Some(msg) => msg,
                    None => break,
                },
            };
            actor.process(msg).await;
        }
        // Dernière tentative pour ce qui n'a pas pu être écrit.
        actor.write_needed = true;
        if let Flush::Failed(e) = actor.flush().await {
            tracing::error!(
                op = "pilot_store",
                error = %e,
                "écriture en base impossible à l'arrêt du pilotage"
            );
        }
        // Les tâches filles sont interrompues avec l'acteur.
        actor.tasks.abort_all();
    }

    async fn process(&mut self, msg: Msg) {
        // La consommation écoulée est attribuée à l'état d'avant le
        // message (un arrêt traité ici compte jusqu'à maintenant).
        self.advance_meter();
        self.handle(msg).await;
        // Arrêt d'urgence ou de fermeture : `delete` lancés avant
        // l'écriture, qui peut attendre `busy_timeout` (EXF-CST-014 : < 2 s).
        self.launch_forced();
        let flushed = self.flush().await;
        let failure = match &flushed {
            Flush::Written(_) => None,
            Flush::Failed(e) | Flush::Deferred(e) => Some(e.clone()),
        };
        self.after_flush(flushed);
        while let Some(done) = self.tasks.try_join_next() {
            if let Err(e) = done
                && e.is_panic()
            {
                tracing::error!(
                    op = "runtime_manager",
                    "tâche fille terminée par une panique"
                );
            }
        }
        self.publish();
        for deliver in self.outbox.drain(..) {
            deliver(failure.as_ref());
        }
    }

    fn launch_forced(&mut self) {
        let effects = std::mem::take(&mut self.effects);
        for effect in effects {
            match effect {
                Effect::Delete { id, forced: true } => {
                    tracing::info!(
                        op = "stop_all",
                        runtime_id = id.as_str(),
                        "suppression forcée lancée avant l'écriture en base"
                    );
                    self.forced_launched.push(id.clone());
                    self.launch(Effect::Delete { id, forced: true });
                }
                other => self.effects.push(other),
            }
        }
    }

    // --- Persistance --------------------------------------------------------

    /// Écrit en base, dans **une seule transaction** (décision du
    /// 2026-12-12, 03 §3.2), chaque enregistrement modifié et chaque
    /// `GuardEvent` en attente : tout ou rien. Ce qui échoue reste en
    /// attente et sera réécrit plus tard ; rien n'est perdu ni supposé
    /// écrit.
    ///
    /// Après un échec, les retentatives reculent (1 s doublé jusqu'à 30 s) :
    /// pendant le recul, un message dont rien ne dépend de l'écriture (ni
    /// action distante ni réponse vérifiée) ne la retente pas, pour ne pas
    /// bloquer l'acteur `busy_timeout` à chaque message.
    async fn flush(&mut self) -> Flush {
        let needed = std::mem::take(&mut self.write_needed) || !self.effects.is_empty();
        let batch = PilotWrite {
            runtimes: self
                .entries
                .iter()
                .filter(|(k, e)| self.persisted.get(*k) != Some(&e.rec))
                .map(|(_, e)| e.rec.clone())
                .collect(),
            events: self.pending_events.iter().cloned().collect(),
        };
        if batch.is_empty() {
            return Flush::Written(false);
        }
        let mono = self.ports.clock.monotonic();
        if !needed
            && let Some(b) = &self.backoff
            && mono.saturating_duration_since(b.from) < b.delay
        {
            tracing::debug!(
                op = "pilot_store",
                runtimes = batch.runtimes.len(),
                events = batch.events.len(),
                "écriture reportée (recul après échec)"
            );
            return Flush::Deferred(b.error.clone());
        }
        let runtimes = batch.runtimes.clone();
        let events = batch.events.len();
        match self.ports.writes.commit_batch(batch).await {
            Ok(()) => {
                for rec in runtimes {
                    self.persisted.insert(rec.id.as_str().to_owned(), rec);
                }
                self.pending_events.drain(..events);
                self.backoff = None;
                Flush::Written(true)
            }
            Err(e) => {
                let delay = self
                    .backoff
                    .as_ref()
                    .map_or(WRITE_BACKOFF_MIN, |b| (b.delay * 2).min(WRITE_BACKOFF_MAX));
                tracing::error!(
                    op = "pilot_store",
                    runtimes = runtimes.len(),
                    events,
                    retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                    error = %e,
                    "écriture groupée du pilotage impossible"
                );
                self.backoff = Some(Backoff {
                    error: e.clone(),
                    from: self.ports.clock.monotonic(),
                    delay,
                });
                Flush::Failed(e)
            }
        }
    }

    /// Lance les actions distantes du message si leur trace est validée en
    /// base ; sinon, aucune n'est lancée (06 §2) : l'erreur est publiée
    /// (bandeau), les demandes en cours reçoivent `PilotError::Store`, et
    /// les décisions seront reprises par les règles habituelles
    /// (réconciliation) une fois la base de nouveau inscriptible.
    fn after_flush(&mut self, flushed: Flush) {
        let effects = std::mem::take(&mut self.effects);
        let forced = std::mem::take(&mut self.forced_launched);
        let (err, deferred) = match flushed {
            Flush::Written(wrote) => {
                // Le bandeau tombe à la première écriture réussie.
                if wrote {
                    self.store_error = None;
                }
                for effect in effects {
                    self.launch(effect);
                }
                return;
            }
            Flush::Failed(err) => (err, false),
            Flush::Deferred(err) => (err, true),
        };
        if !deferred {
            tracing::error!(
                op = "pilot_store",
                error = %err,
                dropped = effects.len(),
                "écriture en base impossible : actions distantes non lancées"
            );
        }
        // Décision du 2026-12-12 (06 §2) : l'arrêt d'urgence et la fermeture
        // arrêtent les frais même sans trace ; un runtime absent de Colab au
        // redémarrage est classé par la réconciliation, jamais recréé.
        for id in forced {
            tracing::error!(
                op = "stop_all",
                runtime_id = id.as_str(),
                error = %err,
                "suppression lancée sans trace en base"
            );
        }
        self.store_error = Some(err.to_string());
        for effect in effects {
            self.abandon(&effect);
        }
        // L'arrêt global en cours continue (suppressions parties) : l'erreur
        // est rendue dans son rapport (décision du 2026-12-12).
        if let Some(w) = self.stop_all.as_mut() {
            w.store_error.get_or_insert(err);
        }
    }

    fn launch(&mut self, effect: Effect) {
        // Lecture seule : seules les suppressions forcées partent (06 §2) ;
        // toute autre action distante est abandonnée, explicitement.
        if self.read_only.is_some() && !matches!(effect, Effect::Delete { forced: true, .. }) {
            let (what, id) = match &effect {
                Effect::Delete { id, .. } => ("delete", id.as_str()),
                Effect::Create(c) => ("create", c.id.as_str()),
            };
            tracing::warn!(
                op = "pilot_read_only",
                effect = what,
                runtime_id = id,
                "base en lecture seule : action distante non lancée"
            );
            self.abandon(&effect);
            return;
        }
        match effect {
            Effect::Delete { id, .. } => {
                let span = flows::runtime_span(&id);
                self.tasks.spawn(
                    flows::delete_flow(self.ports.clone(), self.self_tx.clone(), id)
                        .instrument(span),
                );
            }
            Effect::Create(creation) => {
                let span = flows::runtime_span(&creation.id);
                self.tasks.spawn(
                    flows::creation_flow(self.ports.clone(), self.self_tx.clone(), creation)
                        .instrument(span),
                );
            }
        }
    }

    /// Action distante non lancée : l'entrée redevient disponible pour les
    /// règles habituelles (réconciliation).
    fn abandon(&mut self, effect: &Effect) {
        match effect {
            Effect::Delete { id, .. } => {
                if let Some(e) = self.entries.get_mut(id.as_str()) {
                    // `delete_issued` reste vrai : la décision est prise ;
                    // la réconciliation relancera le `delete`.
                    e.delete_in_flight = false;
                }
            }
            Effect::Create(c) => {
                if let Some(e) = self.entries.get_mut(c.id.as_str()) {
                    e.creating = false;
                    e.replaying = false;
                }
            }
        }
    }

    async fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Admit {
                token,
                key,
                eligible,
                rate,
                reply,
            } => {
                let r = self.admit(&key, eligible, rate, None);
                if let Ok(plan) = &r {
                    self.reservations
                        .insert(token, (key, rate, plan.confirm_expensive));
                }
                // Aucune écriture : réponse remise telle quelle.
                self.reply_raw(reply, r);
            }
            Msg::Release { token } => {
                self.reservations.remove(&token);
                self.cancelled.remove(&token);
            }
            Msg::Commit {
                token,
                confirmed_expensive,
                reply,
            } => {
                // L'enregistrement `requested` est validé en base dans
                // `commit`, avant le `POST` : la réponse en dépend seule.
                let r = self.commit(token, confirmed_expensive).await;
                self.reply_raw(reply, r);
            }
            Msg::RecordExit { reply } => {
                let now = self.ports.clock.now();
                let r = self
                    .ports
                    .app_state
                    .set_closed_at(now)
                    .await
                    .map_err(PilotError::Store);
                match &r {
                    Ok(()) => tracing::info!(
                        op = "app_exit",
                        "heure de fermeture enregistrée (EXF-RTM-031)"
                    ),
                    Err(e) => tracing::error!(
                        op = "app_exit",
                        error = %e,
                        "heure de fermeture non enregistrée"
                    ),
                }
                self.reply_raw(reply, r);
            }
            Msg::Stop {
                id,
                confirmed,
                reply,
            } => {
                let r = self.user_stop(&id, confirmed);
                self.reply(reply, r);
            }
            Msg::StopAll { reason, reply } => self.stop_all(reason, reply),
            Msg::StopAllExpired { reply } => self.stop_all_expired(reply),
            Msg::Activity { id, activity } => self.activity(&id, activity),
            Msg::CancelCountdown { id, reply } => {
                let r = self.cancel_countdown(&id);
                self.reply(reply, r);
            }
            Msg::RaiseCap {
                id,
                new_cap_cu,
                reply,
            } => {
                let r = self.raise_cap(&id, new_cap_cu);
                self.reply(reply, r);
            }
            Msg::SetAuth { status } => self.set_auth(status),
            Msg::Tick { reply } => {
                self.tick();
                if let Some(reply) = reply {
                    self.reply(reply, Ok(()));
                }
            }
            Msg::Reconcile { reply } => {
                let ports = self.ports.clone();
                let tx = self.self_tx.clone();
                self.tasks.spawn(flows::list_flow(ports, tx, reply));
            }
            Msg::Internal(event) => self.internal(event),
        }
    }

    /// Réponse qui dépend de l'écriture de fin de message : remplacée par
    /// `PilotError::Store` si cette écriture échoue.
    fn reply<T: Send + 'static>(
        &mut self,
        reply: Reply<Result<T, PilotError>>,
        value: Result<T, PilotError>,
    ) {
        self.write_needed = true;
        self.outbox.push(Box::new(move |failure| match failure {
            Some(e) => send(reply, Err(PilotError::Store(e.clone()))),
            None => send(reply, value),
        }));
    }

    /// Réponse indépendante de l'écriture de fin de message.
    fn reply_raw<T: Send + 'static>(&mut self, reply: Reply<T>, value: T) {
        self.outbox.push(Box::new(move |_| send(reply, value)));
    }

    // --- Événements et journaux -------------------------------------------

    fn event(
        &mut self,
        runtime: Option<&RuntimeId>,
        kind: GuardEventKind,
        detail: Vec<(&'static str, String)>,
    ) {
        // EXF-CST-017 : chaque action d'un garde-fou est journalisée en INFO.
        let text = detail
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(" ");
        match runtime {
            Some(id) => tracing::info!(
                op = "guard_event",
                kind = kind.as_str(),
                runtime_id = id.as_str(),
                detail = text.as_str(),
                "garde-fou"
            ),
            None => tracing::info!(
                op = "guard_event",
                kind = kind.as_str(),
                detail = text.as_str(),
                "garde-fou"
            ),
        }
        let ev = GuardEvent {
            at: self.ports.clock.now(),
            runtime_id: runtime.cloned(),
            kind,
            detail,
        };
        // Écrit en base en fin de message, avant toute action distante ou
        // réponse (GuardEventRepo).
        self.pending_events.push_back(ev.clone());
        if self.events.len() == EVENT_LOG_CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(ev);
    }

    fn set_state(&mut self, key: &str, to: RuntimeState) -> bool {
        let Some(e) = self.entries.get_mut(key) else {
            return false;
        };
        let from = e.rec.state;
        match transition(e.rec.id.as_str(), from, to) {
            Ok(s) => {
                // Écrit en base en fin de message (`flush`).
                e.rec.state = s;
                record_state_metric(e.rec.id.as_str(), from, s, e.rec.stop_reason);
                // Fin de l'arrêt en cours, ou runtime de nouveau suivi
                // (`lost → ready`) : l'exception d'urgence ne le suit pas.
                if matches!(
                    s,
                    RuntimeState::Stopped | RuntimeState::Ready | RuntimeState::Lost
                ) {
                    e.forced_stop = false;
                }
                true
            }
            Err(_) => false,
        }
    }

    // --- Création -----------------------------------------------------------

    fn active_app(&self) -> u32 {
        let n = self
            .entries
            .values()
            .filter(|e| e.rec.counts_toward_max())
            .count()
            + self.reservations.len();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    fn records(&self) -> Vec<RuntimeRecord> {
        self.entries.values().map(|e| e.rec.clone()).collect()
    }

    fn admit(
        &self,
        key: &RuntimeSpecKey,
        eligible: bool,
        rate: Option<CuRate>,
        exclude_reservation: Option<u64>,
    ) -> Result<CreatePlan, PilotError> {
        // Lecture seule : refus avant toute confirmation, sans `POST`.
        if let Some(e) = &self.read_only {
            return Err(PilotError::Store(e.clone()));
        }
        // Fermeture engagée : une création ne serait jamais supprimée.
        if self.exiting {
            return Err(PilotError::Stopped);
        }
        let now = self.ports.clock.now();
        let (connected_full, expiry) = match self.auth {
            AuthStatus::Connected { full, expiry } => (full, expiry),
            AuthStatus::ReauthRequired | AuthStatus::Disconnected => {
                (false, RefreshExpiry::Unknown)
            }
        };
        let active = self
            .active_app()
            .saturating_sub(u32::from(exclude_reservation.is_some()));
        let mono = self.ports.clock.monotonic();
        let recent = self
            .entries
            .values()
            .filter_map(|e| e.creation_age(mono))
            .filter(|age| *age < self.settings.burst_window)
            .count();
        let ctx = CreateContext {
            connected_full,
            key,
            eligible,
            rate,
            expensive_accelerators: &self.settings.expensive_accelerators,
            active_app_runtimes: active,
            max_app_runtimes: self.settings.max_app_runtimes,
            daily: self.meter.estimate(),
            daily_cap_cu: self.settings.daily_cap_cu,
            refresh_expiry: expiry,
            now,
            recent_creations: u32::try_from(recent).unwrap_or(u32::MAX),
            burst_limit: self.settings.burst_max_creations,
        };
        admit_create(&ctx).map_err(|refusal| {
            tracing::warn!(
                op = "runtime_create",
                accelerator = key.accelerator.as_str(),
                error = %refusal,
                "création refusée avant tout appel"
            );
            PilotError::Refused(refusal)
        })
    }

    async fn commit(
        &mut self,
        token: u64,
        confirmed_expensive: bool,
    ) -> Result<RuntimeId, PilotError> {
        if self.cancelled.remove(&token) {
            tracing::info!(
                op = "runtime_create",
                "création abandonnée : demande annulée par un arrêt global"
            );
            return Err(PilotError::CancelledByEmergency);
        }
        let Some((key, rate, needs_expensive)) = self.reservations.get(&token).cloned() else {
            return Err(PilotError::ReservationLost);
        };
        if needs_expensive && !confirmed_expensive {
            self.reservations.remove(&token);
            return Err(PilotError::NotConfirmed);
        }
        // Revérification au moment d'engager : le temps de la confirmation,
        // le plafond journalier a pu être atteint (06 §2 étape 1).
        let recheck = self.admit(&key, true, rate, Some(token));
        self.reservations.remove(&token);
        recheck?;
        let now = self.ports.clock.now();
        let id = RuntimeId::for_app(&self.settings.installation, new_ulid(now));
        let request_id = Uuid::new_v4();
        let rec = RuntimeRecord::requested(
            id.clone(),
            key.clone(),
            request_id,
            now,
            rate,
            needs_expensive && confirmed_expensive,
        );
        // EXF-RTM-002 : l'enregistrement `requested` (`request_id`,
        // `requested_at`) est écrit et validé en base ICI, avant le POST ;
        // un échec d'écriture est rendu tel quel, sans POST.
        if let Err(e) = self.ports.runtimes.insert(rec.clone()).await {
            tracing::error!(
                op = "runtime_create",
                runtime_id = id.as_str(),
                error = %e,
                "enregistrement « requested » impossible : aucun POST (EXF-RTM-002)"
            );
            self.store_error = Some(e.to_string());
            return Err(PilotError::Store(e));
        }
        self.persisted.insert(id.as_str().to_owned(), rec.clone());
        self.store_error = None;
        let mono = self.ports.clock.monotonic();
        let mut entry = Entry::new(rec, mono, Duration::ZERO);
        entry.creating = true;
        entry.created = Some((Duration::ZERO, mono));
        let cancel = entry.task_token.clone();
        self.entries.insert(id.as_str().to_owned(), entry);
        tracing::info!(
            op = "runtime_create",
            runtime_id = id.as_str(),
            request_id = %request_id,
            accelerator = key.accelerator.as_str(),
            "création enregistrée (requested) avant le POST"
        );
        let creation = Creation {
            id: id.clone(),
            req: CreateRuntime {
                name: RuntimeName::from_id(id.clone()),
                request_id,
                spec: key,
                version: None,
            },
            resume: None,
            creation_timeout: self.settings.creation_timeout,
            cancel,
        };
        let span = flows::runtime_span(&creation.id);
        self.tasks.spawn(
            flows::creation_flow(self.ports.clone(), self.self_tx.clone(), creation)
                .instrument(span),
        );
        Ok(id)
    }

    fn spawn_delete(&mut self, key: &str) {
        let Some(e) = self.entries.get_mut(key) else {
            return;
        };
        if e.delete_in_flight {
            return;
        }
        e.delete_issued = true;
        e.delete_in_flight = true;
        // Lancé après l'écriture de fin de message (`stop_reason`,
        // `stopping` ou `failed` d'abord, 06 §2), sauf arrêt d'urgence ou
        // de fermeture en cours (lancé avant, même sans trace).
        self.effects.push(Effect::Delete {
            id: e.rec.id.clone(),
            forced: e.forced_stop,
        });
    }

    fn spawn_probe(&mut self, key: &str, remote: RemoteRuntime) {
        let Some(e) = self.entries.get_mut(key) else {
            return;
        };
        e.creating = true;
        e.task_token = CancellationToken::new();
        let cancel = e.task_token.clone();
        let id = e.rec.id.clone();
        let span = flows::runtime_span(&id);
        self.tasks.spawn(
            flows::probe_flow(
                self.ports.clone(),
                self.self_tx.clone(),
                id,
                remote.connection,
                self.settings.startup_timeout,
                cancel,
            )
            .instrument(span),
        );
    }

    /// `requested` ou `starting` → `failed`, avec motif ; `delete` si un
    /// runtime peut exister.
    fn fail_creation(&mut self, key: &str, delete: bool) {
        let now = self.ports.clock.now();
        if let Some(e) = self.entries.get_mut(key) {
            e.creating = false;
            e.task_token.cancel();
            if e.rec.stop_reason.is_none() {
                e.rec.stop_reason = Some(StopReason::CreationFailed);
            }
            // Fin de la période comptée (06 §3) ; la confirmation du
            // `delete` la reporte à l'heure de la suppression.
            if e.rec.stopped_at.is_none() {
                e.rec.stopped_at = Some(now);
            }
        }
        self.set_state(key, RuntimeState::Failed);
        if delete {
            // Un arrêt global en attente est conclu par le `delete`.
            self.spawn_delete(key);
        } else {
            self.stop_all_note(key, StopOutcome::Stopped);
        }
    }

    // --- Résultats des tâches filles --------------------------------------

    fn internal(&mut self, event: Internal) {
        match event {
            Internal::OperationKnown { id, op } => {
                if let Some(e) = self.entries.get_mut(id.as_str()) {
                    // `operation_name` dès la réponse, écrit en fin de
                    // message (EXF-RTM-003 a).
                    e.rec.operation_name = Some(op.name);
                }
            }
            Internal::Started { id, remote } => {
                let key = id.as_str().to_owned();
                let Some(e) = self.entries.get_mut(&key) else {
                    return;
                };
                // Arrêt demandé dans ce processus (`cancel_requested`) ou
                // avant un redémarrage (`stop_reason` autre que
                // `creation_failed`, lu en base) : jamais de rattachement
                // contre la volonté de l'utilisateur (06 §5).
                let wanted_gone =
                    !matches!(e.rec.stop_reason, None | Some(StopReason::CreationFailed));
                if e.cancel_requested || wanted_gone {
                    tracing::info!(
                        op = "runtime_create",
                        runtime_id = id.as_str(),
                        "création terminée après une demande d'arrêt : suppression"
                    );
                    self.fail_creation(&key, true);
                    return;
                }
                if e.rec.state == RuntimeState::Requested || e.rec.state == RuntimeState::Failed {
                    e.rec.stop_reason = None;
                    e.rec.stopped_at = None;
                    if self.set_state(&key, RuntimeState::Starting) {
                        self.spawn_probe(&key, remote);
                    }
                }
            }
            Internal::CreationRefused { id, error } => {
                let key = id.as_str().to_owned();
                let shown = display_error(&error);
                tracing::warn!(
                    op = "runtime_create",
                    runtime_id = id.as_str(),
                    error_code = error.kind().as_str(),
                    error = shown.as_str(),
                    "création refusée par Colab : aucune nouvelle tentative (ENF-COL-006)"
                );
                let replay = self.entries.get_mut(&key).is_some_and(|e| {
                    e.creation_error = Some(shown);
                    std::mem::take(&mut e.replaying)
                });
                // Rejeu en erreur : failed + delete par précaution (06 §2,
                // EXF-RTM-003 c) ; première création refusée : rien n'existe.
                self.fail_creation(&key, replay);
            }
            Internal::OutcomeUnknown { id, error } => {
                let key = id.as_str().to_owned();
                tracing::warn!(
                    op = "runtime_create",
                    runtime_id = id.as_str(),
                    error = %error,
                    "issue de la création inconnue : enregistrement laissé « requested », la réconciliation tranchera"
                );
                let cancel = if let Some(e) = self.entries.get_mut(&key) {
                    e.creating = false;
                    e.creation_error = Some(display_error(&error));
                    e.cancel_requested
                } else {
                    false
                };
                if cancel {
                    // Arrêt demandé : suppression par précaution
                    // (allowMissing), la réconciliation finira.
                    self.spawn_delete(&key);
                }
            }
            Internal::CreationAborted { id } => {
                self.fail_creation(id.as_str(), false);
            }
            Internal::OperationGone { id } => self.operation_gone(&id),
            Internal::CreationTimedOut { id } => {
                tracing::warn!(
                    op = "runtime_create",
                    runtime_id = id.as_str(),
                    "opération de création non terminée dans le délai : suppression par précaution"
                );
                self.fail_creation(id.as_str(), true);
            }
            Internal::Ready { id } => {
                let key = id.as_str().to_owned();
                let now = self.ports.clock.now();
                let mono = self.ports.clock.monotonic();
                let Some(e) = self.entries.get_mut(&key) else {
                    return;
                };
                if e.rec.state != RuntimeState::Starting {
                    return;
                }
                e.creating = false;
                e.rec.ready_at = Some(now);
                e.rec.last_activity_at = now;
                e.activity = mono;
                e.idle_base = Duration::ZERO;
                self.set_state(&key, RuntimeState::Ready);
            }
            Internal::StartupTimedOut { id } => {
                tracing::warn!(
                    op = "runtime_probe",
                    runtime_id = id.as_str(),
                    "Jupyter jamais prêt dans le délai de démarrage : suppression (EXF-RTM-004)"
                );
                if self
                    .entries
                    .get(id.as_str())
                    .is_some_and(|e| e.rec.state == RuntimeState::Starting)
                {
                    self.fail_creation(id.as_str(), true);
                }
            }
            Internal::StartupFailed { id, error } => {
                tracing::error!(
                    op = "runtime_probe",
                    runtime_id = id.as_str(),
                    error = %error,
                    "session Jupyter impossible : suppression"
                );
                if let Some(e) = self.entries.get_mut(id.as_str()) {
                    e.creation_error = Some(error.to_string());
                }
                self.fail_creation(id.as_str(), true);
            }
            Internal::Deleted { id, result } => self.deleted(&id, result),
            Internal::Listed { result, reply } => {
                let r = self.listed(result);
                self.reply(reply, r);
            }
            Internal::RunScan {
                id,
                result,
                jupyter,
            } => {
                self.jupyter_access(&id, &jupyter);
                if let Some(e) = self.entries.get_mut(id.as_str()) {
                    match &result {
                        UnknownRun::Running => tracing::warn!(
                            op = "run_scan",
                            runtime_id = id.as_str(),
                            "run inconnu en cours : arrêt à l'inactivité suspendu"
                        ),
                        UnknownRun::ScanFailed(err) => tracing::warn!(
                            op = "run_scan",
                            runtime_id = id.as_str(),
                            error = err.as_str(),
                            "lecture des runs impossible : arrêt à l'inactivité suspendu"
                        ),
                        _ => {}
                    }
                    e.unknown_run = result;
                }
            }
        }
    }

    /// Santé de Jupyter (03 §3.2, ENF-RES-012) d'après une requête que
    /// l'application a faite au runtime : échec persistant → `unreachable`
    /// (bandeau de l'application, `WARN`) ; réponse → `unreachable → ready`.
    /// Un échec du rafraîchissement du jeton court (Colab) ne dit rien de
    /// Jupyter : aucun changement, la réconciliation tranche.
    fn jupyter_access(&mut self, id: &RuntimeId, access: &Result<(), RuntimeAccessError>) {
        let key = id.as_str();
        let Some(state) = self.entries.get(key).map(|e| e.rec.state) else {
            return;
        };
        match access {
            Ok(()) => {
                if let Some(next) = after_jupyter_answer(state)
                    && self.set_state(key, next)
                {
                    tracing::info!(
                        op = "runtime_health",
                        runtime_id = key,
                        state = next.as_str(),
                        "Jupyter de nouveau joignable"
                    );
                }
            }
            Err(RuntimeAccessError::Gateway(error)) => {
                if let Some(next) = after_jupyter_failure(state, JupyterRequest::AppRequest, error)
                    && self.set_state(key, next)
                {
                    tracing::warn!(
                        op = "runtime_health",
                        runtime_id = key,
                        error_code = "RUNTIME_UNREACHABLE",
                        error = %error,
                        from = state.as_str(),
                        "Jupyter injoignable après les relances : runtime « unreachable »"
                    );
                }
            }
            Err(
                RuntimeAccessError::Refresh(_)
                | RuntimeAccessError::Clock(_)
                | RuntimeAccessError::ClockSkewTooLarge { .. },
            ) => {}
        }
    }

    fn deleted(&mut self, id: &RuntimeId, result: Result<(), ColabError>) {
        let key = id.as_str().to_owned();
        let now = self.ports.clock.now();
        let Some(e) = self.entries.get_mut(&key) else {
            return;
        };
        e.delete_in_flight = false;
        match result {
            Ok(()) => {
                e.stop_failed = None;
                if e.rec.state == RuntimeState::Stopping {
                    e.rec.stopped_at = Some(now);
                    self.set_state(&key, RuntimeState::Stopped);
                } else if e.rec.state == RuntimeState::Failed {
                    // Facturé jusqu'à la suppression confirmée (06 §3).
                    e.rec.stopped_at = Some(now);
                }
                tracing::info!(
                    op = "runtime_delete",
                    runtime_id = id.as_str(),
                    "runtime supprimé"
                );
                self.stop_all_note(&key, StopOutcome::Stopped);
            }
            Err(err) => {
                let shown = display_error(&err);
                e.stop_failed = Some(shown.clone());
                tracing::error!(
                    op = "runtime_delete",
                    runtime_id = id.as_str(),
                    error = shown.as_str(),
                    "suppression en échec"
                );
                self.event(
                    Some(id),
                    GuardEventKind::StopFailed,
                    vec![("error", shown.clone())],
                );
                self.stop_all_note(&key, StopOutcome::Failed(shown));
            }
        }
    }

    // --- Arrêts ---------------------------------------------------------------

    /// Engage l'arrêt de l'entrée `key` avec `reason` : `stopping` +
    /// `delete`, ou annulation de la création en cours. Rend l'issue
    /// immédiate pour un arrêt global (`None` : `delete` en cours).
    fn begin_stop(&mut self, key: &str, reason: Option<StopReason>) -> Option<StopOutcome> {
        let mono = self.ports.clock.monotonic();
        let now = self.ports.clock.now();
        let e = self.entries.get_mut(key)?;
        e.countdown = None;
        match e.rec.state {
            RuntimeState::Ready | RuntimeState::Busy | RuntimeState::Unreachable => {
                e.rec.stop_reason = reason;
                e.stopping_since = Some(mono);
                e.rec.stopping_since = Some(now);
                self.set_state(key, RuntimeState::Stopping);
                self.spawn_delete(key);
                None
            }
            RuntimeState::Stopping => {
                if e.rec.stop_reason.is_none() {
                    e.rec.stop_reason = reason;
                }
                if !e.delete_in_flight {
                    self.spawn_delete(key);
                }
                None
            }
            RuntimeState::Requested if e.creating => {
                // POST pas encore envoyé : il ne le sera pas ; sinon la
                // suppression suit l'issue de l'opération.
                e.cancel_requested = true;
                e.rec.stop_reason = reason;
                e.task_token.cancel();
                Some(StopOutcome::CancellationPending)
            }
            RuntimeState::Requested | RuntimeState::Starting => {
                e.cancel_requested = true;
                e.rec.stop_reason = reason;
                self.fail_creation(key, true);
                None
            }
            RuntimeState::Stopped | RuntimeState::Lost | RuntimeState::Failed => {
                Some(StopOutcome::Stopped)
            }
        }
    }

    fn user_stop(&mut self, id: &RuntimeId, confirmed: bool) -> Result<(), PilotError> {
        let key = id.as_str();
        let Some(e) = self.entries.get(key) else {
            return Err(PilotError::UnknownRuntime(key.to_owned()));
        };
        if !e.rec.is_active() {
            return Err(PilotError::NotActive {
                id: key.to_owned(),
                state: collabview_core::state::StateMachine::as_str(e.rec.state),
            });
        }
        // EXF-RTM-008 : un discovered n'est arrêté qu'après confirmation ;
        // EXF-RTM-010 et 06 §5 : un runtime reclassé avec un run inconnu en
        // cours, ou dont la lecture des runs a échoué, aussi (un run serait
        // interrompu). La raison rendue fixe le texte de la confirmation.
        if !confirmed {
            if e.rec.origin == Origin::Discovered {
                return Err(PilotError::NeedsConfirmation(StopConfirmation::Discovered));
            }
            if e.unknown_run.asks_stop_confirmation(e.rec.state) {
                return Err(PilotError::NeedsConfirmation(StopConfirmation::UnknownRun));
            }
        }
        tracing::info!(
            op = "runtime_stop",
            runtime_id = key,
            "arrêt demandé par l'utilisateur"
        );
        self.begin_stop(key, Some(StopReason::User));
        Ok(())
    }

    fn stop_all(&mut self, reason: StopAllReason, reply: Reply<Result<StopAllReport, PilotError>>) {
        if reason == StopAllReason::AppExit {
            self.exiting = true;
        }
        if let Some(w) = self.stop_all.as_mut() {
            w.replies.push(reply);
            return;
        }
        let stop_reason = match reason {
            StopAllReason::Emergency => StopReason::Emergency,
            StopAllReason::AppExit => StopReason::AppExit,
        };
        // Décision du 2026-12-11 : un arrêt global abandonne toutes les
        // confirmations de création en attente ; ces créations ne partent
        // jamais (les places réservées sont libérées).
        let abandoned: Vec<u64> = std::mem::take(&mut self.reservations).into_keys().collect();
        if !abandoned.is_empty() {
            tracing::info!(
                op = "stop_all",
                abandoned = abandoned.len(),
                "créations en attente de confirmation abandonnées"
            );
        }
        self.cancelled.extend(abandoned);
        {
            let mut stop = self
                .global_stop
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            stop.cancel();
            *stop = CancellationToken::new();
        }
        let keys: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.rec.origin == Origin::App && e.rec.is_active())
            .map(|(k, _)| k.clone())
            .collect();
        let discovered = self
            .entries
            .values()
            .filter(|e| e.rec.origin == Origin::Discovered && e.rec.is_active())
            .map(|e| e.rec.id.clone())
            .collect();
        let mut wait = StopAllWait {
            reason,
            pending: BTreeSet::new(),
            results: BTreeMap::new(),
            discovered,
            replies: vec![reply],
            store_error: None,
        };
        for key in &keys {
            let Some(id) = self.entries.get(key).map(|e| e.rec.id.clone()) else {
                continue;
            };
            if reason == StopAllReason::Emergency {
                self.event(Some(&id), GuardEventKind::Emergency, vec![]);
            }
            if let Some(e) = self.entries.get_mut(key) {
                e.forced_stop = true;
            }
            match self.begin_stop(key, Some(stop_reason)) {
                // Fermeture : on attend l'issue de la création en vol (au
                // plus le budget de l'arrêt propre), puis le `delete`
                // (décision du 2026-12-11, 06 §2). L'arrêt d'urgence ne
                // bloque pas : la suppression suit l'issue de l'opération,
                // ou la reprise (`stop_reason = emergency` persisté).
                Some(StopOutcome::CancellationPending) if reason == StopAllReason::AppExit => {
                    wait.pending.insert(key.clone());
                }
                Some(outcome) => {
                    wait.results.insert(key.clone(), (id, outcome));
                }
                None => {
                    wait.pending.insert(key.clone());
                }
            }
        }
        tracing::info!(
            op = "stop_all",
            reason = ?reason,
            runtimes = keys.len(),
            "arrêt de tous les runtimes de l'application"
        );
        self.stop_all = Some(wait);
        self.stop_all_maybe_done();
    }

    fn stop_all_note(&mut self, key: &str, outcome: StopOutcome) {
        let id = self.entries.get(key).map(|e| e.rec.id.clone());
        if let (Some(w), Some(id)) = (self.stop_all.as_mut(), id)
            && w.pending.remove(key)
        {
            w.results.insert(key.to_owned(), (id, outcome));
        }
        self.stop_all_maybe_done();
    }

    fn stop_all_maybe_done(&mut self) {
        if self.stop_all.as_ref().is_some_and(|w| w.pending.is_empty())
            && let Some(w) = self.stop_all.take()
        {
            let report = StopAllReport {
                results: w.results.into_values().collect(),
                discovered: w.discovered,
                store_error: w.store_error,
            };
            for r in w.replies {
                self.reply_report(r, report.clone());
            }
        }
    }

    fn stop_all_expired(&mut self, reply: Reply<Result<StopAllReport, PilotError>>) {
        let Some(mut w) = self.stop_all.take() else {
            self.reply(reply, Ok(StopAllReport::default()));
            return;
        };
        let pending: Vec<String> = std::mem::take(&mut w.pending).into_iter().collect();
        for key in pending {
            let Some(id) = self.entries.get(&key).map(|e| e.rec.id.clone()) else {
                continue;
            };
            tracing::error!(
                op = "stop_all",
                runtime_id = id.as_str(),
                "suppression non confirmée dans le délai de l'arrêt propre"
            );
            self.event(
                Some(&id),
                GuardEventKind::StopFailed,
                vec![("error", "délai de l'arrêt propre écoulé".to_owned())],
            );
            w.results.insert(key, (id, StopOutcome::TimedOut));
        }
        let report = StopAllReport {
            results: w.results.into_values().collect(),
            discovered: w.discovered,
            store_error: w.store_error,
        };
        tracing::error!(
            op = "stop_all",
            reason = ?w.reason,
            "arrêt global inachevé dans le délai"
        );
        for r in w.replies {
            self.reply_report(r, report.clone());
        }
        // Les `stop_failed` ci-dessus sont écrits avant cette réponse
        // (ENF-CNC-003) ; un refus de la base est rendu dans le rapport.
        self.write_needed = true;
        self.reply_report(reply, report);
    }

    /// Rapport d'un arrêt global : jamais remplacé par une erreur (les
    /// suppressions sont parties) ; une écriture refusée pendant l'arrêt ou
    /// dans ce message est rendue dans `store_error` (décision du
    /// 2026-12-12).
    fn reply_report(
        &mut self,
        reply: Reply<Result<StopAllReport, PilotError>>,
        report: StopAllReport,
    ) {
        let mut report = report;
        self.outbox.push(Box::new(move |failure| {
            if report.store_error.is_none() {
                report.store_error = failure.cloned();
            }
            send(reply, Ok(report));
        }));
    }

    // --- Activité, comptes à rebours, plafonds ----------------------------

    fn activity(&mut self, id: &RuntimeId, activity: Activity) {
        if !resets_idle(activity) {
            return;
        }
        let now = self.ports.clock.now();
        let mono = self.ports.clock.monotonic();
        let mut cancelled = false;
        if let Some(e) = self.entries.get_mut(id.as_str()) {
            e.activity = mono;
            e.idle_base = Duration::ZERO;
            e.rec.last_activity_at = now;
            if matches!(e.countdown, Some((GuardReason::Idle, _))) {
                e.countdown = None;
                cancelled = true;
            }
        }
        if cancelled {
            self.event(
                Some(id),
                GuardEventKind::CountdownCancelled,
                vec![("guard", GuardReason::Idle.as_str().to_owned())],
            );
        }
    }

    fn cancel_countdown(&mut self, id: &RuntimeId) -> Result<(), PilotError> {
        let Some(e) = self.entries.get(id.as_str()) else {
            return Err(PilotError::UnknownRuntime(id.as_str().to_owned()));
        };
        match e.countdown {
            Some((GuardReason::Idle, cd)) if !cd.is_elapsed(self.ports.clock.monotonic()) => {
                self.activity(id, Activity::UserAction);
                Ok(())
            }
            Some((GuardReason::SessionCap, _)) => Err(PilotError::CountdownNeedsCapRaise(
                GuardReason::SessionCap.as_str(),
            )),
            Some((GuardReason::DailyCap, _)) => Err(PilotError::CountdownNeedsCapRaise(
                GuardReason::DailyCap.as_str(),
            )),
            _ => Err(PilotError::NoCountdown(id.as_str().to_owned())),
        }
    }

    fn effective_session_cap(&self, e: &Entry) -> Option<f64> {
        (e.rec.origin == Origin::App && e.rec.rate.is_some())
            .then(|| e.rec.session_cap_cu.unwrap_or(self.settings.session_cap_cu))
    }

    fn raise_cap(&mut self, id: &RuntimeId, new_cap: f64) -> Result<(), PilotError> {
        let Some(e) = self.entries.get(id.as_str()) else {
            return Err(PilotError::UnknownRuntime(id.as_str().to_owned()));
        };
        let Some(current) = self.effective_session_cap(e) else {
            return Err(PilotError::InvalidCap(
                "plafond de session inapplicable".to_owned(),
            ));
        };
        if !(new_cap.is_finite() && new_cap > current) {
            return Err(PilotError::InvalidCap(format!(
                "{new_cap} (plafond courant {current})"
            )));
        }
        if let Some(e) = self.entries.get_mut(id.as_str()) {
            // Écrit en base (`session_cap_cu`) avec ce GuardEvent.
            e.rec.session_cap_cu = Some(new_cap);
            e.alerted = false;
            if matches!(e.countdown, Some((GuardReason::SessionCap, _))) {
                e.countdown = None;
            }
        }
        self.event(
            Some(id),
            GuardEventKind::SessionCapRaised,
            vec![
                ("old_cap_cu", format!("{current}")),
                ("new_cap_cu", format!("{new_cap}")),
            ],
        );
        Ok(())
    }

    fn set_auth(&mut self, status: AuthStatus) {
        self.auth = status;
        let any_app = self
            .entries
            .values()
            .any(|e| e.rec.origin == Origin::App && e.rec.is_active());
        match status {
            AuthStatus::Connected { expiry, .. } => {
                if self.guards_blind == Some(BlindCause::NotConnected) {
                    self.guards_blind = None;
                }
                // EXF-CST-018 : reconnexion pendant le compte à rebours →
                // aucun arrêt si l'échéance n'est plus proche.
                let now = self.ports.clock.now();
                if !preventive_stop_due(expiry, now) {
                    let ids: Vec<RuntimeId> = self
                        .entries
                        .values_mut()
                        .filter(|e| matches!(e.countdown, Some((GuardReason::Preventive, _))))
                        .map(|e| {
                            e.countdown = None;
                            e.rec.id.clone()
                        })
                        .collect();
                    for id in ids {
                        self.event(
                            Some(&id),
                            GuardEventKind::CountdownCancelled,
                            vec![("guard", GuardReason::Preventive.as_str().to_owned())],
                        );
                    }
                }
            }
            AuthStatus::ReauthRequired | AuthStatus::Disconnected => {
                if any_app && self.guards_blind.is_none() {
                    tracing::warn!(op = "cost_guard", "garde-fous aveugles : pas de connexion");
                    self.event(
                        None,
                        GuardEventKind::GuardsBlind,
                        vec![("cause", "not_connected".to_owned())],
                    );
                }
                if any_app {
                    self.guards_blind = Some(BlindCause::NotConnected);
                }
            }
        }
    }

    fn start_countdown(
        &mut self,
        key: &str,
        reason: GuardReason,
        detail: Vec<(&'static str, String)>,
    ) {
        let mono = self.ports.clock.monotonic();
        let Some(e) = self.entries.get_mut(key) else {
            return;
        };
        e.countdown = Some((reason, Countdown::new(mono, GUARD_COUNTDOWN)));
        let id = e.rec.id.clone();
        let mut d = vec![("guard", reason.as_str().to_owned())];
        d.extend(detail);
        self.event(Some(&id), GuardEventKind::CountdownStarted, d);
        self.tasks
            .spawn(flows::wake_after(self.self_tx.clone(), GUARD_COUNTDOWN));
    }

    /// Passe `CostGuard` (06 §4).
    fn tick(&mut self) {
        let now = self.ports.clock.now();
        let mono = self.ports.clock.monotonic();
        let daily = self.meter.estimate();
        let daily_reached =
            cap_level(daily.known_cu, self.settings.daily_cap_cu) == CapLevel::Reached;
        let expiry = match self.auth {
            AuthStatus::Connected { expiry, .. } => expiry,
            _ => RefreshExpiry::Unknown,
        };
        let keys: Vec<String> = self.entries.keys().cloned().collect();
        for key in keys {
            let Some(e) = self.entries.get(&key) else {
                continue;
            };
            if e.rec.origin != Origin::App || !e.stoppable() {
                continue;
            }
            let id = e.rec.id.clone();
            let session_used = e.rec.rate.map(|r| estimated_cu(r, e.session_elapsed(mono)));
            let session_cap = self.effective_session_cap(e);
            // Compte à rebours en cours : arrêt s'il est écoulé.
            if let Some((reason, cd)) = e.countdown {
                if cd.is_elapsed(mono) {
                    let idle_for = e.idle_base + mono.saturating_duration_since(e.activity);
                    let detail = match reason {
                        GuardReason::Idle => vec![
                            ("idle_minutes", format!("{}", idle_for.as_secs() / 60)),
                            (
                                "threshold",
                                format!("{}", self.settings.idle_timeout.as_secs() / 60),
                            ),
                        ],
                        GuardReason::SessionCap => vec![
                            ("used_cu", format!("{:.3}", session_used.unwrap_or(0.0))),
                            ("cap_cu", format!("{}", session_cap.unwrap_or(0.0))),
                        ],
                        GuardReason::DailyCap => vec![
                            ("used_cu", format!("{:.3}", daily.known_cu)),
                            ("cap_cu", format!("{}", self.settings.daily_cap_cu)),
                            ("partial", format!("{}", daily.is_partial())),
                        ],
                        GuardReason::Preventive => vec![(
                            "refresh_expires_at",
                            match expiry {
                                RefreshExpiry::Known { at, .. } => at.to_string(),
                                RefreshExpiry::Unknown => "unknown".to_owned(),
                            },
                        )],
                    };
                    self.event(Some(&id), reason.stop_event(), detail);
                    self.begin_stop(&key, Some(reason.stop_reason()));
                }
                continue;
            }
            // Plafond journalier (EXF-CST-013).
            if daily_reached {
                self.start_countdown(
                    &key,
                    GuardReason::DailyCap,
                    vec![
                        ("used_cu", format!("{:.3}", daily.known_cu)),
                        ("cap_cu", format!("{}", self.settings.daily_cap_cu)),
                    ],
                );
                continue;
            }
            // Plafond de session (EXF-CST-012) ; inapplicable sans taux
            // (EXF-CST-002).
            match (session_used, session_cap) {
                (Some(used), Some(cap)) => match cap_level(used, cap) {
                    CapLevel::Reached => {
                        self.start_countdown(
                            &key,
                            GuardReason::SessionCap,
                            vec![
                                ("used_cu", format!("{used:.3}")),
                                ("cap_cu", format!("{cap}")),
                            ],
                        );
                        continue;
                    }
                    CapLevel::Alert => {
                        if !e.alerted {
                            if let Some(e) = self.entries.get_mut(&key) {
                                e.alerted = true;
                            }
                            self.event(
                                Some(&id),
                                GuardEventKind::SessionCapAlert,
                                vec![
                                    ("used_cu", format!("{used:.3}")),
                                    ("cap_cu", format!("{cap}")),
                                ],
                            );
                        }
                    }
                    CapLevel::Below => {}
                },
                _ => {
                    if e.rec.rate.is_none() && !e.cap_not_applicable_noted {
                        if let Some(e) = self.entries.get_mut(&key) {
                            e.cap_not_applicable_noted = true;
                        }
                        self.event(
                            Some(&id),
                            GuardEventKind::CapNotApplicable,
                            vec![("reason", "unknown_rate".to_owned())],
                        );
                    }
                }
            }
            let Some(e) = self.entries.get(&key) else {
                continue;
            };
            // Arrêt préventif (EXF-CST-018).
            if preventive_stop_due(expiry, now) {
                self.start_countdown(&key, GuardReason::Preventive, vec![]);
                continue;
            }
            // Inactivité (EXF-CST-010), suspendue par un run inconnu
            // (EXF-RTM-010).
            let idle_for = e.idle_base + mono.saturating_duration_since(e.activity);
            if idle_stop_due(
                e.rec.origin,
                e.rec.state,
                idle_for,
                self.settings.idle_timeout,
                e.unknown_run.suspends_idle(e.rec.state),
            ) {
                self.start_countdown(
                    &key,
                    GuardReason::Idle,
                    vec![
                        ("idle_minutes", format!("{}", idle_for.as_secs() / 60)),
                        (
                            "threshold",
                            format!("{}", self.settings.idle_timeout.as_secs() / 60),
                        ),
                    ],
                );
            }
        }
    }

    // --- Réconciliation ---------------------------------------------------

    /// `runtimes.list` en échec : garde-fous aveugles (EXF-CST-016) si un
    /// runtime `app` est actif ; un seul `GuardEvent` `guards_blind` tant
    /// que l'aveuglement dure. Levé par la première liste réussie.
    fn colab_blind(&mut self, e: &ColabError) {
        let any_app = self
            .entries
            .values()
            .any(|e| e.rec.origin == Origin::App && e.rec.is_active());
        if !any_app {
            return;
        }
        if self.guards_blind.is_none() {
            self.event(
                None,
                GuardEventKind::GuardsBlind,
                vec![("cause", e.to_string())],
            );
        }
        self.guards_blind = Some(BlindCause::ColabUnreachable(e.to_string()));
    }

    fn listed(
        &mut self,
        result: Result<Vec<RemoteRuntime>, ColabError>,
    ) -> Result<Vec<Decision>, PilotError> {
        let now = self.ports.clock.now();
        let remote = match result {
            Ok(list) => list,
            Err(ColabError::RateLimited) => {
                self.reconcile_period = next_reconcile_period(self.reconcile_period, true);
                let next_attempt = now + self.reconcile_period;
                self.rate_limited_until = Some(next_attempt);
                tracing::warn!(
                    op = "reconcile",
                    error_code = "COLAB_RATE_LIMITED",
                    period_s = self.reconcile_period.as_secs(),
                    next_attempt = %next_attempt,
                    "quota de l'API dépassé : réconciliation espacée"
                );
                // Colab ne répond plus à la réconciliation : garde-fous
                // aveugles (EXF-CST-016, décision du 2026-12-12).
                self.colab_blind(&ColabError::RateLimited);
                return Err(PilotError::RateLimited { next_attempt });
            }
            Err(e) => {
                self.colab_blind(&e);
                return Err(PilotError::Colab(e));
            }
        };
        self.reconcile_period = next_reconcile_period(self.reconcile_period, false);
        self.rate_limited_until = None;
        if matches!(self.guards_blind, Some(BlindCause::ColabUnreachable(_))) {
            self.guards_blind = None;
        }
        let mono = self.ports.clock.monotonic();
        let daily = self.meter.estimate();
        let remote_seen: Vec<RemoteSeen> = remote
            .iter()
            .map(|r| RemoteSeen {
                id: r.name.id().clone(),
                key: r.spec.clone(),
            })
            .collect();
        let decisions = {
            let views: Vec<LocalView<'_>> = self
                .entries
                .values()
                .map(|e| LocalView {
                    record: &e.rec,
                    creating: e.creating,
                    delete_issued: e.delete_issued,
                    stopping_for: e.stopping_since.map(|s| mono.saturating_duration_since(s)),
                })
                .collect();
            let ctx = ReconcileContext {
                installation: &self.settings.installation,
                now,
                creation_timeout: self.settings.creation_timeout,
                daily_cap_reached: cap_level(daily.known_cu, self.settings.daily_cap_cu)
                    == CapLevel::Reached,
                max_app_runtimes: self.settings.max_app_runtimes,
                expensive_accelerators: &self.settings.expensive_accelerators,
            };
            plan(&views, &remote_seen, &ctx)
        };
        let by_id: BTreeMap<&str, &RemoteRuntime> =
            remote.iter().map(|r| (r.name.id().as_str(), r)).collect();
        if !self.closure_reported {
            self.report_closure(now);
        }
        for d in &decisions {
            self.apply(d, &by_id);
        }
        if !self.first_reconcile_done {
            tracing::info!(op = "reconcile", "première réconciliation faite");
        }
        self.first_reconcile_done = true;
        Ok(decisions)
    }

    /// EXF-RTM-031 : consommation estimée pendant la fermeture.
    fn report_closure(&mut self, now: UtcDateTime) {
        self.closure_reported = true;
        let Some(closed) = self.closed_at else {
            return;
        };
        for e in self.entries.values() {
            if !e.stoppable() {
                continue;
            }
            let start = e
                .rec
                .requested_at
                .unwrap_or(e.rec.first_seen_at)
                .max(closed);
            let duration = persisted_elapsed("closure_cost", start, now);
            self.notices.push(Notice::ClosureCost {
                id: e.rec.id.clone(),
                duration,
                cu: e.rec.rate.map(|r| estimated_cu(r, duration)),
            });
        }
    }

    /// Taux configuré du type. Un taux invalide (configuration pourtant
    /// validée) n'est jamais avalé : `WARN` explicite, et le runtime compte
    /// comme « taux inconnu » (somme partielle, 06 §3).
    fn rate_of(&self, key: &RuntimeSpecKey) -> Option<CuRate> {
        let &value = self.settings.rates.get(&key.accelerator)?;
        match CuRate::new(value) {
            Ok(rate) => Some(rate),
            Err(e) => {
                tracing::warn!(
                    op = "rate",
                    accelerator = key.accelerator.as_str(),
                    value,
                    error = %e,
                    "taux configuré invalide : coût inconnu, somme du jour partielle"
                );
                None
            }
        }
    }

    fn apply(&mut self, d: &Decision, remote: &BTreeMap<&str, &RemoteRuntime>) {
        let now = self.ports.clock.now();
        let mono = self.ports.clock.monotonic();
        match d {
            Decision::Refresh(id) => {
                tracing::debug!(
                    op = "reconcile",
                    runtime_id = id.as_str(),
                    "runtime présent"
                );
            }
            Decision::Reclassify { id, key } => {
                let rec = RuntimeRecord::observed(
                    id.clone(),
                    Origin::App,
                    key.clone(),
                    now,
                    self.rate_of(key),
                );
                let mut e = Entry::new(rec, mono, Duration::ZERO);
                e.unknown_run = UnknownRun::Checking;
                self.entries.insert(id.as_str().to_owned(), e);
                self.event(
                    Some(id),
                    GuardEventKind::Reclassified,
                    vec![("origin", "app".to_owned())],
                );
                if let Some(r) = remote.get(id.as_str()) {
                    self.tasks.spawn(
                        flows::scan_flow(
                            self.ports.clone(),
                            self.self_tx.clone(),
                            id.clone(),
                            (*r).clone(),
                        )
                        .instrument(flows::runtime_span(id)),
                    );
                }
            }
            Decision::Attach(id) => {
                let key = id.as_str().to_owned();
                let state = self.entries.get(&key).map(|e| e.rec.state);
                if matches!(state, Some(RuntimeState::Requested | RuntimeState::Failed)) {
                    if let Some(e) = self.entries.get_mut(&key) {
                        e.rec.stop_reason = None;
                        e.creation_error = None;
                    }
                    self.set_state(&key, RuntimeState::Starting);
                }
                if let (
                    Some(r),
                    Some(RuntimeState::Requested | RuntimeState::Failed | RuntimeState::Starting),
                ) = (remote.get(key.as_str()), state)
                {
                    self.spawn_probe(&key, (*r).clone());
                }
            }
            Decision::Discover {
                id,
                key,
                other_installation,
            } => {
                let rec = RuntimeRecord::observed(
                    id.clone(),
                    Origin::Discovered,
                    key.clone(),
                    now,
                    self.rate_of(key),
                );
                let mut e = Entry::new(rec, mono, Duration::ZERO);
                e.other_installation =
                    *other_installation || is_other_installation(id, &self.settings.installation);
                self.entries.insert(id.as_str().to_owned(), e);
                tracing::info!(
                    op = "reconcile",
                    runtime_id = id.as_str(),
                    "runtime non créé par l'application"
                );
                self.notices.push(Notice::Discovered(id.clone()));
            }
            Decision::Lost(id) => {
                let key = id.as_str().to_owned();
                if let Some(e) = self.entries.get_mut(&key) {
                    e.rec.stop_reason = Some(StopReason::External);
                    e.rec.stopped_at = Some(now);
                    e.countdown = None;
                    e.lost_at = Some(mono);
                }
                tracing::warn!(
                    op = "reconcile",
                    runtime_id = id.as_str(),
                    "runtime disparu sans suppression de notre part"
                );
                self.set_state(&key, RuntimeState::Lost);
                self.notices.push(Notice::Lost(id.clone()));
            }
            Decision::StopConfirmed(id) => {
                let key = id.as_str().to_owned();
                if let Some(e) = self.entries.get_mut(&key) {
                    e.rec.stopped_at = Some(now);
                    e.stop_failed = None;
                }
                self.set_state(&key, RuntimeState::Stopped);
                self.stop_all_note(&key, StopOutcome::Stopped);
            }
            Decision::RetryDelete(id) | Decision::Redelete(id) => {
                self.spawn_delete(id.as_str());
            }
            Decision::ResolveRequested { id, how } => self.resolve(id, how),
            Decision::StartingAbsent(id) => {
                self.fail_creation(id.as_str(), false);
            }
            Decision::Reappeared(id) => self.reappeared(id, remote),
        }
    }

    /// EXF-RTM-003 : résolution d'un `requested` absent de la liste.
    fn resolve(&mut self, id: &RuntimeId, how: &Resolve) {
        let key = id.as_str().to_owned();
        let Some(e) = self.entries.get_mut(&key) else {
            return;
        };
        let req = e.rec.request_id.map(|request_id| CreateRuntime {
            name: RuntimeName::from_id(id.clone()),
            request_id,
            spec: e.rec.key.clone(),
            version: None,
        });
        match (how, req) {
            (Resolve::Operation(op), Some(req)) => {
                e.creating = true;
                let creation = Creation {
                    id: id.clone(),
                    req,
                    resume: Some(OperationRef { name: op.clone() }),
                    creation_timeout: self.settings.creation_timeout,
                    cancel: e.task_token.clone(),
                };
                tracing::info!(
                    op = "reconcile",
                    runtime_id = id.as_str(),
                    "requested : lecture de l'opération enregistrée"
                );
                self.effects.push(Effect::Create(creation));
            }
            (Resolve::Replay, Some(req)) => {
                e.creating = true;
                e.replaying = true;
                e.task_token = CancellationToken::new();
                let creation = Creation {
                    id: id.clone(),
                    req,
                    resume: None,
                    creation_timeout: self.settings.creation_timeout,
                    cancel: e.task_token.clone(),
                };
                tracing::info!(
                    op = "reconcile",
                    runtime_id = id.as_str(),
                    "requested : rejeu du même POST (même requestId, même runtimeId)"
                );
                self.effects.push(Effect::Create(creation));
            }
            (Resolve::WaitInWindow, _) => {
                tracing::info!(
                    op = "reconcile",
                    runtime_id = id.as_str(),
                    "requested absent dans la fenêtre de rejeu, rejeu non permis : aucun POST, en attente"
                );
            }
            (Resolve::Expired, _) | (Resolve::Operation(_) | Resolve::Replay, None) => {
                tracing::info!(
                    op = "reconcile",
                    runtime_id = id.as_str(),
                    "requested absent hors fenêtre : failed, aucun POST"
                );
                self.fail_creation(&key, false);
            }
        }
    }

    /// Runtime `lost` de nouveau présent (décision du 2026-12-11) : traité
    /// comme un reclassement. Il redevient suivi (`lost → ready`), avec
    /// tous les garde-fous ; inactivité comptée depuis maintenant ; lecture
    /// unique des runs (EXF-RTM-010) ; un seul avis.
    fn reappeared(&mut self, id: &RuntimeId, remote: &BTreeMap<&str, &RemoteRuntime>) {
        let key = id.as_str().to_owned();
        let now = self.ports.clock.now();
        let mono = self.ports.clock.monotonic();
        if !self.set_state(&key, RuntimeState::Ready) {
            return;
        }
        // `set_state` vient de réussir : l'entrée existe forcément.
        let Some(origin) = self.entries.get(&key).map(|e| e.rec.origin.as_str()) else {
            return;
        };
        if let Some(e) = self.entries.get_mut(&key) {
            // Il a tourné pendant qu'il était `lost` : compté (06 §3).
            if let Some(at) = e.lost_at.take() {
                let lost_for = mono.saturating_duration_since(at);
                let minimum = e.rec.origin == Origin::Discovered;
                self.meter.add_elapsed(e.rec.rate, lost_for, minimum);
                match e.rec.rate {
                    Some(r) => record_cu(estimated_cu(r, lost_for), 0, minimum),
                    None => record_cu(0.0, 1, minimum),
                }
            }
            e.rec.stop_reason = None;
            e.rec.stopped_at = None;
            e.rec.last_activity_at = now;
            e.activity = mono;
            e.idle_base = Duration::ZERO;
            e.countdown = None;
            e.alerted = false;
            e.unknown_run = UnknownRun::Checking;
        }
        tracing::warn!(
            op = "reconcile",
            runtime_id = id.as_str(),
            "runtime « lost » de nouveau présent : suivi de nouveau, garde-fous appliqués"
        );
        self.event(
            Some(id),
            GuardEventKind::Reclassified,
            vec![("origin", origin.to_owned()), ("from", "lost".to_owned())],
        );
        self.notices.push(Notice::Reappeared(id.clone()));
        if let Some(r) = remote.get(key.as_str()) {
            self.tasks.spawn(
                flows::scan_flow(
                    self.ports.clone(),
                    self.self_tx.clone(),
                    id.clone(),
                    (*r).clone(),
                )
                .instrument(flows::runtime_span(id)),
            );
        }
    }

    /// EXF-RTM-003 (décision du 2026-12-11) : opération enregistrée
    /// inconnue de Colab et runtime absent de la liste. Fenêtre de création
    /// close : `failed`, la place est libérée ; sinon on attend.
    fn operation_gone(&mut self, id: &RuntimeId) {
        let key = id.as_str().to_owned();
        let now = self.ports.clock.now();
        let Some(e) = self.entries.get_mut(&key) else {
            return;
        };
        e.creating = false;
        if e.rec.state != RuntimeState::Requested {
            return;
        }
        if creation_window_open(e.rec.requested_at, now, self.settings.creation_timeout) {
            tracing::info!(
                op = "reconcile",
                runtime_id = id.as_str(),
                "opération inconnue de Colab dans la fenêtre de création : en attente"
            );
        } else {
            tracing::warn!(
                op = "reconcile",
                runtime_id = id.as_str(),
                "opération inconnue de Colab, runtime absent, fenêtre close : failed"
            );
            e.creation_error = Some("opération de création inconnue de Colab".to_owned());
            self.fail_creation(&key, false);
        }
    }

    /// Ajoute à la somme du jour la consommation écoulée depuis le message
    /// précédent, d'après l'état courant (horloge monotone, EXF-CST-013).
    fn advance_meter(&mut self) {
        let now = self.ports.clock.now();
        let mono = self.ports.clock.monotonic();
        let billed: Vec<(Option<CuRate>, bool)> = self
            .entries
            .values()
            .filter(|e| e.billed())
            .map(|e| (e.rec.rate, e.rec.origin == Origin::Discovered))
            .collect();
        let records = self.records();
        self.meter
            .advance(&billed, &records, now, mono, self.settings.local_offset);
        let elapsed = mono.saturating_duration_since(self.cu_last);
        self.cu_last = self.cu_last.max(mono);
        if !billed.is_empty() {
            let mut known_cu = 0.0;
            let mut unknown = 0u32;
            let mut minimum = false;
            for (rate, min) in &billed {
                match rate {
                    Some(r) => known_cu += estimated_cu(*r, elapsed),
                    None => unknown = unknown.saturating_add(1),
                }
                minimum |= *min;
            }
            record_cu(known_cu, unknown, minimum);
        }
    }

    // --- Instantané -----------------------------------------------------------

    fn publish(&mut self) {
        let mono = self.ports.clock.monotonic();
        self.advance_meter();
        let daily = self.meter.estimate();
        let runtimes = self
            .entries
            .values()
            .map(|e| RuntimeStatus {
                record: e.rec.clone(),
                creating: e.creating,
                countdown: e.countdown.map(|(reason, cd)| CountdownStatus {
                    reason,
                    remaining: cd.remaining(mono),
                }),
                session_cu: e.rec.rate.map(|r| estimated_cu(r, e.session_elapsed(mono))),
                session_cap_cu: self.effective_session_cap(e),
                cap_alert: e.alerted,
                unknown_rate: e.rec.rate.is_none(),
                unknown_run: e.unknown_run.clone(),
                other_installation: e.other_installation,
                stop_failed: e.stop_failed.clone(),
                creation_error: e.creation_error.clone(),
            })
            .collect();
        self.state_tx.send_replace(PilotSnapshot {
            runtimes,
            events: self.events.iter().cloned().collect(),
            guards_blind: self.guards_blind.clone(),
            store_error: self.store_error.clone(),
            first_reconcile_done: self.first_reconcile_done,
            reconcile_period: self.reconcile_period,
            rate_limited_until: self.rate_limited_until,
            daily,
            daily_cap_reached: cap_level(daily.known_cu, self.settings.daily_cap_cu)
                == CapLevel::Reached,
            notices: self.notices.clone(),
        });
    }
}

/// Mesure `cu_estimated` d'ENF-OBS-010 (10 §4) : CU consommés depuis la
/// mesure précédente par les runtimes facturés, sur l'horloge monotone,
/// comme la somme du jour (EXF-CST-013). Additionnés depuis le lancement,
/// même si le pilotage redémarre (nouvelle connexion). `DEBUG` : une
/// mesure par message du pilotage tant qu'un runtime est facturé. Mesure
/// globale (tous runtimes facturés), comme la somme du jour : sans
/// `runtime_id` (`op = "session_cost"`, ENF-OBS-002).
fn record_cu(known_cu: f64, unknown_rate_runtimes: u32, minimum: bool) {
    tracing::debug!(
        metric = "cu_estimated",
        op = "session_cost",
        known_cu,
        unknown_rate_runtimes,
        minimum,
        "CU estimés"
    );
}

/// Mesures d'ENF-OBS-010 (10 §4) portées par un changement d'état :
/// `runtime_created` (arc `requested → starting` : opération de création
/// aboutie) ; `runtime_stopped` à l'arrivée en `stopped`, `lost` ou
/// `failed`, avec le `stop_reason` enregistré. Un arrêt sans motif est un
/// défaut : `ERROR`, et la mesure, sans `stop_reason`, est refusée
/// (`rejected_events`), jamais rangée sous un motif voisin.
fn record_state_metric(id: &str, from: RuntimeState, to: RuntimeState, reason: Option<StopReason>) {
    if from == RuntimeState::Requested && to == RuntimeState::Starting {
        tracing::info!(metric = "runtime_created", runtime_id = id, "runtime créé");
    }
    if matches!(
        to,
        RuntimeState::Stopped | RuntimeState::Lost | RuntimeState::Failed
    ) {
        match reason {
            Some(r) => tracing::info!(
                metric = "runtime_stopped",
                stop_reason = r.as_str(),
                runtime_id = id,
                to = to.as_str(),
                "runtime arrêté"
            ),
            None => tracing::error!(
                metric = "runtime_stopped",
                runtime_id = id,
                to = to.as_str(),
                "runtime arrêté sans motif enregistré"
            ),
        }
    }
}

fn send<T>(reply: Reply<T>, value: T) {
    if reply.send(value).is_err() {
        // L'appelant a abandonné sa demande : rien à lui rendre.
        tracing::debug!(
            op = "runtime_manager",
            "réponse non remise : appelant parti"
        );
    }
}

/// Texte affichable d'une erreur Colab : le `message` brut n'est jamais
/// repris (identifiant de compte, CONNAISSANCES) ; seul son texte masqué
/// l'est.
fn display_error(e: &ColabError) -> String {
    match e {
        ColabError::FailedPrecondition { reason, message } => format!(
            "FAILED_PRECONDITION (raison : {}) : {}",
            reason.as_deref().unwrap_or("non précisée"),
            message.as_ref().map_or_else(String::new, |m| m.masked())
        ),
        other => other.to_string(),
    }
}

/// ULID : 48 bits d'heure (ms) + 80 bits aléatoires (UUID v4).
fn new_ulid(now: UtcDateTime) -> Ulid {
    let ms =
        u128::try_from(now.unix_timestamp_nanos() / 1_000_000).unwrap_or(0) & ((1u128 << 48) - 1);
    let random = Uuid::new_v4().as_u128() & ((1u128 << 80) - 1);
    Ulid::from_u128((ms << 80) | random)
}
