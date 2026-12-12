//! Pilotage des runtimes (jalon 3) : `RuntimeManager`, `CostGuard` et
//! `Reconciler` (02 §3, 06 §2, §4, §5).
//!
//! Un **acteur** unique possède l'état des runtimes connus : il reçoit ses
//! ordres par un canal `mpsc` borné (32, ENF-CNC-004 : canal plein →
//! `Busy`) et publie un instantané par un `watch` (02 §3). Toutes les
//! décisions (admission d'une création, garde-fous, réconciliation) sont
//! prises dans l'acteur, une à la fois : deux créations concurrentes ne
//! peuvent pas dépasser `max_app_runtimes`, et une suppression demandée
//! pendant une création est appliquée à l'issue de celle-ci, jamais
//! perdue. Les appels à Colab et à Jupyter sont faits par des tâches
//! filles, qui rendent leur résultat à l'acteur.
//!
//! Règles appliquées :
//! - **aucune création en double** : un seul `POST` par enregistrement ;
//!   une issue inconnue (réponse perdue, délai, réponse illisible) laisse
//!   l'enregistrement `requested`, et c'est la réconciliation qui tranche
//!   (EXF-RTM-003), au besoin par le rejeu du **même** `requestId` et du
//!   **même** `runtimeId` (idempotent par contrat, 04 §2) ;
//! - un refus de création (`FAILED_PRECONDITION`, dont `NO_RUNTIMES`)
//!   n'est jamais relancé (ENF-COL-006) ;
//! - les garde-fous de coût et le plafond de runtimes sont vérifiés
//!   **avant** la création ; les confirmations natives passent par le port
//!   `UserConfirm` (ENF-SEC-008) ;
//! - les durées en cours (inactivité, comptes à rebours, délais, coût de
//!   session) sont mesurées sur l'horloge monotone du port `Clock`
//!   (EXF-DAT-007) ; l'heure murale ne sert qu'au jour local et aux heures
//!   enregistrées.
//!
//! **Persistance** (ports `RuntimeRepo`, `PilotWriteRepo`,
//! `GuardEventRepo`, `AppStateRepo`, 02 §2 ; règle d'argent de 06 §2) :
//! toute décision qui doit survivre à un arrêt brutal est validée en base
//! **avant** l'action distante ou la réponse qui en dépend :
//! - l'enregistrement `requested` (`request_id`, `requested_at`) est
//!   inséré avant le `POST` (EXF-RTM-002) ; un échec rend
//!   [`PilotError::Store`] et aucun `POST` ne part ;
//! - à la fin de chaque message, l'acteur écrit les enregistrements
//!   modifiés (comparaison avec le dernier état validé) et les `GuardEvent`
//!   en attente **dans une seule transaction** (tout ou rien), **puis**
//!   lance les actions distantes décidées pendant le message (`delete`,
//!   reprise ou rejeu d'une création), publie l'instantané et répond. Si
//!   l'écriture échoue, aucune de ces actions n'est lancée, l'erreur est
//!   publiée (`store_error`) et les demandes reçoivent
//!   [`PilotError::Store`] ; ce qui n'a pas été écrit reste en attente,
//!   retenté avec un recul borné (1 s à 30 s, sauf si une demande en
//!   dépend), et les décisions abandonnées sont reprises par la
//!   réconciliation ;
//! - exception (décisions du 2026-12-12) : l'arrêt d'urgence et la
//!   fermeture passent par une file prioritaire, lancent leurs `delete`
//!   **avant** l'écriture et même si elle échoue, et rendent l'erreur dans
//!   [`StopAllReport::store_error`] ;
//! - au démarrage, [`Pilot::load`] relit les runtimes non terminaux, les
//!   derniers `GuardEvent` et l'heure de la fermeture précédente, puis la
//!   réconciliation tranche (06 §5) ; à la fermeture,
//!   [`Pilot::record_exit`] enregistre l'heure (EXF-RTM-031).

mod actor;
mod flows;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{ColabError, RuntimeSpecKey};
use collabview_core::confirm::{ConfirmError, ConfirmRequest};
use collabview_core::cost::{CuRate, Estimate};
use collabview_core::expiry::{ClockSkewCell, RefreshExpiry};
use collabview_core::guard::{Activity, CreatePlan, CreateRefusal, GuardEvent, GuardReason};
use collabview_core::ports::{Clock, ColabControl, RuntimeSessionFactory, UserConfirm};
use collabview_core::reconcile::Decision;
use collabview_core::repo::{
    AppStateRepo, GuardEventRepo, PilotWriteRepo, RuntimeRepo, StoreError,
};
use collabview_core::runtime::{Origin, RuntimeRecord};
use collabview_core::state::RuntimeState;
use collabview_core::{ErrorKind, InstallationId, RuntimeId};
use time::UtcOffset;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::supervisor::{ActorSender, ChannelError, Supervisor, TaskFailure, actor_channel};

pub use actor::Msg;

/// Ports utilisés par le pilotage.
#[derive(Clone)]
pub struct PilotPorts {
    /// API REST Colab.
    pub colab: Arc<dyn ColabControl>,
    /// Sessions Jupyter (sonde de démarrage, lecture unique d'EXF-RTM-010).
    pub sessions: Arc<dyn RuntimeSessionFactory>,
    /// Écart d'horloge mesuré sur l'en-tête `Date` de Google (ENF-RES-009),
    /// pour l'échéance du jeton court du `RuntimeSupervisor` (EXF-COL-002).
    pub skew: Arc<ClockSkewCell>,
    /// Confirmations natives (ENF-SEC-008).
    pub confirm: Arc<dyn UserConfirm>,
    /// Horloge (EXF-DAT-007).
    pub clock: Arc<dyn Clock>,
    /// Runtimes enregistrés (`runtime_session`).
    pub runtimes: Arc<dyn RuntimeRepo>,
    /// Journal des `GuardEvent` (relecture au démarrage).
    pub guard_events: Arc<dyn GuardEventRepo>,
    /// Écriture groupée de fin de message : lignes et `GuardEvent` dans une
    /// seule transaction (décision du 2026-12-12, 03 §3.2).
    pub writes: Arc<dyn PilotWriteRepo>,
    /// État de l'application (`closed_at`, EXF-RTM-031).
    pub app_state: Arc<dyn AppStateRepo>,
}

impl std::fmt::Debug for PilotPorts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PilotPorts").finish_non_exhaustive()
    }
}

/// Réglages du pilotage, tirés de la configuration validée (02 §5).
#[derive(Debug, Clone, PartialEq)]
pub struct PilotSettings {
    /// Identifiant de cette installation (EXF-DAT-008).
    pub installation: InstallationId,
    /// `runtimes.max_app_runtimes` (EXF-RTM-007).
    pub max_app_runtimes: u32,
    /// `runtimes.creation_timeout_min` (ENF-COL-004, fenêtre de rejeu).
    pub creation_timeout: Duration,
    /// `runtimes.startup_timeout_min` (06 §2).
    pub startup_timeout: Duration,
    /// `guards.idle_timeout_min` (EXF-CST-010).
    pub idle_timeout: Duration,
    /// `guards.session_cap_cu` (EXF-CST-012).
    pub session_cap_cu: f64,
    /// `guards.daily_cap_cu` (EXF-CST-013).
    pub daily_cap_cu: f64,
    /// `guards.expensive_accelerators` (EXF-RTM-005).
    pub expensive_accelerators: Vec<String>,
    /// `[rates]` : CU/h par accélérateur (06 §3).
    pub rates: BTreeMap<String, f64>,
    /// `runtimes.burst_max_creations` (EXF-RTM-011).
    pub burst_max_creations: u32,
    /// `runtimes.burst_window_min` (EXF-RTM-011).
    pub burst_window: Duration,
    /// Décalage du fuseau local, pour le « jour local » (06 §3). Fourni
    /// par la racine de composition : `collabview-core` et cette crate
    /// n'ont pas d'accès au fuseau du système.
    pub local_offset: UtcOffset,
}

impl PilotSettings {
    /// Réglages d'après la configuration.
    #[must_use]
    pub fn from_config(
        config: &Config,
        installation: InstallationId,
        local_offset: UtcOffset,
    ) -> Self {
        let minutes = |m: u32| Duration::from_secs(u64::from(m) * 60);
        Self {
            installation,
            max_app_runtimes: config.runtimes.max_app_runtimes,
            creation_timeout: minutes(config.runtimes.creation_timeout_min),
            startup_timeout: minutes(config.runtimes.startup_timeout_min),
            idle_timeout: minutes(config.guards.idle_timeout_min),
            session_cap_cu: config.guards.session_cap_cu,
            daily_cap_cu: config.guards.daily_cap_cu,
            expensive_accelerators: config.guards.expensive_accelerators.clone(),
            rates: config.rates.clone(),
            burst_max_creations: config.runtimes.burst_max_creations,
            burst_window: minutes(config.runtimes.burst_window_min),
            local_offset,
        }
    }
}

/// État de la connexion vu par les garde-fous.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthStatus {
    /// Connecté ; `full` : scope `colaboratory` (écriture).
    Connected {
        /// Scope `full`.
        full: bool,
        /// Échéance du jeton de rafraîchissement (EXF-AUTH-017).
        expiry: RefreshExpiry,
    },
    /// Reconnexion nécessaire (`reauth_required`) : garde-fous aveugles.
    ReauthRequired,
    /// Pas de connexion.
    Disconnected,
}

/// Cause d'aveuglement des garde-fous (EXF-CST-016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlindCause {
    /// Pas de connexion ou `reauth_required`.
    NotConnected,
    /// `runtimes.list` en échec (Colab injoignable).
    ColabUnreachable(String),
}

/// Lecture unique des runs d'un runtime reclassé (EXF-RTM-010).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnknownRun {
    /// Pas de lecture (runtime non reclassé).
    NotChecked,
    /// Lecture en cours.
    Checking,
    /// Aucun run sans `exit_code`.
    None,
    /// Un run sans `exit_code` : « run inconnu en cours », arrêt à
    /// l'inactivité suspendu.
    Running,
    /// Lecture en échec : **choix signalé**, l'arrêt à l'inactivité est
    /// suspendu (un run peut tourner), les plafonds s'appliquent ; sauf si
    /// le runtime est `unreachable` (décision du 2026-12-12).
    ScanFailed(String),
}

impl UnknownRun {
    /// Vrai si l'arrêt à l'inactivité d'un runtime dans l'état `state` est
    /// suspendu. Un runtime `unreachable` dont la lecture a échoué n'est
    /// **pas** suspendu : aucun run n'y est possible et il reste facturé
    /// (décisions du 2026-12-11 et du 2026-12-12, 06 §5, 03 §3.2).
    #[must_use]
    pub fn suspends_idle(&self, state: RuntimeState) -> bool {
        match self {
            Self::Checking | Self::Running => true,
            Self::ScanFailed(_) => state != RuntimeState::Unreachable,
            Self::NotChecked | Self::None => false,
        }
    }

    /// Vrai si la lecture a échoué **et** que l'arrêt à l'inactivité d'un
    /// runtime dans l'état `state` en reste suspendu : bandeau
    /// `UNKNOWN_RUN_SCAN_FAILED` (06 §5, décision du 2026-12-12). Faux dès
    /// qu'une lecture réussit, et pour un runtime `unreachable` (non
    /// suspendu).
    #[must_use]
    pub fn signals_scan_failure(&self, state: RuntimeState) -> bool {
        matches!(self, Self::ScanFailed(_)) && self.suspends_idle(state)
    }

    /// Vrai si l'arrêt demandé par l'utilisateur d'un runtime dans l'état
    /// `state` exige la confirmation d'un run inconnu : run sans
    /// `exit_code`, ou lecture en échec qui suspend encore l'arrêt à
    /// l'inactivité (décision du 2026-12-12). Un runtime `unreachable` dont
    /// la lecture a échoué n'en demande pas : aucun run n'y est possible
    /// (même règle que [`Self::suspends_idle`]).
    #[must_use]
    pub fn asks_stop_confirmation(&self, state: RuntimeState) -> bool {
        match self {
            Self::Running => true,
            Self::ScanFailed(_) => self.suspends_idle(state),
            Self::NotChecked | Self::Checking | Self::None => false,
        }
    }
}

/// Raison de la confirmation native exigée par un arrêt demandé par
/// l'utilisateur ; elle seule détermine le texte de la confirmation
/// (aucune relecture de l'instantané).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopConfirmation {
    /// Runtime `discovered` (EXF-RTM-008).
    Discovered,
    /// Runtime reclassé avec un run inconnu en cours ou une lecture des
    /// runs en échec (EXF-RTM-010, 06 §5).
    UnknownRun,
}

impl StopConfirmation {
    /// Clé du texte de la confirmation (`ui/src/i18n`).
    #[must_use]
    pub fn message_key(self) -> &'static str {
        match self {
            Self::Discovered => "confirm.runtime_stop_discovered",
            Self::UnknownRun => "confirm.runtime_stop_unknown_run",
        }
    }
}

/// Compte à rebours en cours (EXF-CST-010, 012, 013, 018).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountdownStatus {
    /// Garde-fou.
    pub reason: GuardReason,
    /// Temps restant.
    pub remaining: Duration,
}

/// Un runtime dans l'instantané.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeStatus {
    /// Enregistrement.
    pub record: RuntimeRecord,
    /// Création (POST, attente de l'opération ou sonde) en cours.
    pub creating: bool,
    /// Compte à rebours en cours.
    pub countdown: Option<CountdownStatus>,
    /// CU estimés de la session (horloge monotone), si le taux est connu.
    pub session_cu: Option<f64>,
    /// Plafond de session effectif ; `None` si inapplicable (taux
    /// inconnu, EXF-CST-002) ou si le runtime est `discovered`.
    pub session_cap_cu: Option<f64>,
    /// Alerte à 80 % du plafond de session (EXF-CST-012).
    pub cap_alert: bool,
    /// Bandeau « coût inconnu » (EXF-CST-002).
    pub unknown_rate: bool,
    /// Lecture des runs d'un runtime reclassé (EXF-RTM-010).
    pub unknown_run: UnknownRun,
    /// `cv-` d'une autre installation (libellé, EXF-RTM-009).
    pub other_installation: bool,
    /// Dernier échec de suppression (EXF-CST-016).
    pub stop_failed: Option<String>,
    /// Refus ou échec de la création (message Colab masqué).
    pub creation_error: Option<String>,
}

/// Avis à montrer à l'utilisateur (notifications, bandeaux).
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// Runtime disparu sans `delete` de notre part (ENF-RES-003).
    Lost(RuntimeId),
    /// Runtime `discovered` trouvé : « runtime non créé par
    /// l'application ».
    Discovered(RuntimeId),
    /// Runtime `lost` de nouveau présent : suivi de nouveau, garde-fous
    /// appliqués (décision du 2026-12-11) ; un seul avis.
    Reappeared(RuntimeId),
    /// Consommation estimée pendant la fermeture de l'application
    /// (EXF-RTM-031).
    ClosureCost {
        /// Runtime.
        id: RuntimeId,
        /// Durée estimée pendant la fermeture.
        duration: Duration,
        /// CU estimés (taux connu).
        cu: Option<f64>,
    },
}

/// Instantané publié par l'acteur.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PilotSnapshot {
    /// Runtimes connus.
    pub runtimes: Vec<RuntimeStatus>,
    /// Derniers `GuardEvent` (au plus [`EVENT_LOG_CAPACITY`]), le plus
    /// récent à la fin, y compris ceux relus en base au démarrage.
    pub events: Vec<GuardEvent>,
    /// Garde-fous aveugles (EXF-CST-016).
    pub guards_blind: Option<BlindCause>,
    /// Dernière écriture en base en échec (bandeau rouge) : tant qu'elle
    /// n'est pas résolue, aucune action distante n'est lancée.
    pub store_error: Option<String>,
    /// Première réconciliation faite (EXF-RTM-021).
    pub first_reconcile_done: bool,
    /// Période courante de la réconciliation (ENF-RES-011).
    pub reconcile_period: Duration,
    /// Prochaine tentative possible après un quota dépassé (ENF-RES-011).
    pub rate_limited_until: Option<UtcDateTime>,
    /// Somme estimée du jour local (EXF-CST-013).
    pub daily: Estimate,
    /// Plafond journalier atteint.
    pub daily_cap_reached: bool,
    /// Avis.
    pub notices: Vec<Notice>,
}

impl PilotSnapshot {
    /// Runtime par identifiant.
    #[must_use]
    pub fn runtime(&self, id: &RuntimeId) -> Option<&RuntimeStatus> {
        self.runtimes.iter().find(|r| &r.record.id == id)
    }

    /// Événements d'une nature.
    #[must_use]
    pub fn events_of(&self, kind: collabview_core::guard::GuardEventKind) -> Vec<&GuardEvent> {
        self.events.iter().filter(|e| e.kind == kind).collect()
    }
}

/// Capacité du journal d'événements de l'instantané.
pub const EVENT_LOG_CAPACITY: usize = 512;

/// Capacité de la file prioritaire des arrêts globaux (un arrêt en cours
/// absorbe les suivants ; l'envoi attend une place, jamais refusé).
const PRIORITY_CAPACITY: usize = 8;

/// Issue de l'arrêt d'un runtime lors d'un arrêt global.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopOutcome {
    /// `delete` confirmé.
    Stopped,
    /// `delete` en échec (nouvelle tentative proposée).
    Failed(String),
    /// Création en cours : le runtime sera supprimé à l'issue de la
    /// création.
    CancellationPending,
    /// Délai de l'arrêt propre écoulé (ENF-CNC-003).
    TimedOut,
}

/// Rapport d'un arrêt global (EXF-CST-014, ENF-CNC-003).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StopAllReport {
    /// Résultat par runtime d'origine `app`.
    pub results: Vec<(RuntimeId, StopOutcome)>,
    /// Runtimes `discovered` actifs, à proposer ensuite (EXF-CST-014).
    pub discovered: Vec<RuntimeId>,
    /// Arrêt d'urgence seulement : écriture en base refusée pendant
    /// l'arrêt. Les suppressions sont parties quand même (décision du
    /// 2026-12-12, 06 §2) ; l'erreur est aussi publiée (`store_error`).
    pub store_error: Option<StoreError>,
}

/// Erreur du pilotage.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PilotError {
    /// Création refusée avant tout appel `create`.
    #[error(transparent)]
    Refused(#[from] CreateRefusal),
    /// Type absent de `runtimespecs`.
    #[error("type de runtime inconnu de Colab")]
    UnknownSpec,
    /// Appel à Colab en échec.
    #[error(transparent)]
    Colab(ColabError),
    /// `runtimes.list` en 429 après toutes les relances (ENF-RES-011,
    /// `COLAB_RATE_LIMITED`) : la réconciliation est espacée, prochaine
    /// tentative possible à `next_attempt` (heure murale).
    #[error("quota de requêtes Colab dépassé ; prochaine tentative possible à {next_attempt}")]
    RateLimited {
        /// Heure de la prochaine tentative de la réconciliation.
        next_attempt: UtcDateTime,
    },
    /// L'utilisateur a refusé la confirmation native.
    #[error("action refusée par l'utilisateur")]
    NotConfirmed,
    /// Boîte de dialogue indisponible.
    #[error(transparent)]
    Confirm(#[from] ConfirmError),
    /// Runtime inconnu.
    #[error("runtime inconnu : {0}")]
    UnknownRuntime(String),
    /// Runtime déjà terminé.
    #[error("runtime {id} déjà terminé (état {state})")]
    NotActive {
        /// Runtime.
        id: String,
        /// État.
        state: &'static str,
    },
    /// Aucun compte à rebours annulable : déjà écoulé (arrêt lancé) ou
    /// absent.
    #[error("aucun compte à rebours annulable pour {0}")]
    NoCountdown(String),
    /// Compte à rebours non annulable sans relever le plafond.
    #[error("compte à rebours « {0} » : annulable seulement en relevant le plafond")]
    CountdownNeedsCapRaise(&'static str),
    /// Nouveau plafond invalide (fini, supérieur au plafond courant).
    #[error("plafond invalide : {0}")]
    InvalidCap(String),
    /// Taux configuré invalide (configuration pourtant validée).
    #[error("taux configuré invalide pour {0}")]
    InvalidRate(String),
    /// Demande de création expirée (réservation inconnue).
    #[error("demande de création expirée")]
    ReservationLost,
    /// Canal de l'acteur plein ou fermé (ENF-CNC-004).
    #[error(transparent)]
    Channel(#[from] ChannelError),
    /// L'acteur s'est arrêté avant de répondre.
    #[error("pilotage arrêté")]
    Stopped,
    /// Confirmation native requise, avec sa raison (usage interne du
    /// protocole de [`Pilot::stop`]).
    #[error("confirmation requise")]
    NeedsConfirmation(StopConfirmation),
    /// Demande annulée par l'arrêt d'urgence ou l'arrêt de fermeture : la
    /// confirmation en attente est abandonnée, la création ne part jamais
    /// (décision du 2026-12-11).
    #[error("demande annulée par l'arrêt d'urgence ou de fermeture")]
    CancelledByEmergency,
    /// Écriture ou lecture en base impossible : l'action distante qui en
    /// dépendait n'a pas été lancée.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl PilotError {
    /// Classement (02 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Refused(_)
            | Self::UnknownSpec
            | Self::NotConfirmed
            | Self::UnknownRuntime(_)
            | Self::NotActive { .. }
            | Self::NoCountdown(_)
            | Self::CountdownNeedsCapRaise(_)
            | Self::InvalidCap(_)
            | Self::ReservationLost
            | Self::NeedsConfirmation(_)
            | Self::CancelledByEmergency => ErrorKind::UserAction,
            Self::Colab(e) => e.kind(),
            Self::RateLimited { .. } => ColabError::RateLimited.kind(),
            Self::Confirm(e) => e.kind(),
            Self::Channel(e) => e.kind(),
            Self::InvalidRate(_) | Self::Stopped => ErrorKind::Fatal,
            Self::Store(e) => e.kind(),
        }
    }

    /// Code stable de `AppError` pour un refus de création connu de la
    /// spécification (`MAX_RUNTIMES`, EXF-RTM-007).
    #[must_use]
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Refused(CreateRefusal::MaxRuntimes { .. }) => Some("MAX_RUNTIMES"),
            _ => None,
        }
    }
}

/// Données du démarrage, lues en base par [`Pilot::load`].
#[derive(Debug, Clone, Default)]
pub struct PilotStart {
    /// Runtimes enregistrés (voir `RuntimeRepo::list_for_pilot`).
    pub records: Vec<RuntimeRecord>,
    /// Derniers `GuardEvent`, du plus ancien au plus récent (ENF-CNC-003).
    pub events: Vec<GuardEvent>,
    /// Fermeture précédente de l'application (`app_state.closed_at`,
    /// EXF-RTM-031) ; `None` après un arrêt brutal (période inconnue).
    pub closed_at: Option<UtcDateTime>,
    /// Base en lecture seule (ENF-RES-005, 06 §2, décision du 2026-12-12) :
    /// l'erreur rendue à toute création ; seules les suppressions de l'arrêt
    /// d'urgence et de la fermeture partent, sans trace. `None` : base
    /// inscriptible.
    pub read_only: Option<StoreError>,
}

/// Issue d'une demande de création.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateOutcome {
    /// Runtime créé (création lancée, suite publiée dans l'instantané).
    Created(RuntimeId),
    /// Proposition acceptée : runtime `ready` du même type réutilisé
    /// (EXF-RTM-006), aucune création.
    Reused(RuntimeId),
}

impl CreateOutcome {
    /// Runtime à utiliser.
    #[must_use]
    pub fn id(&self) -> &RuntimeId {
        match self {
            Self::Created(id) | Self::Reused(id) => id,
        }
    }
}

/// Poignée du pilotage (clonable).
#[derive(Clone)]
pub struct Pilot {
    tx: ActorSender<Msg>,
    /// File prioritaire des arrêts globaux (urgence, fermeture), bornée :
    /// l'envoi attend une place au lieu d'être refusé (décision du
    /// 2026-12-12, 06 §2 ; ENF-CNC-004).
    prio: mpsc::Sender<Msg>,
    state: watch::Receiver<PilotSnapshot>,
    ports: PilotPorts,
    settings: Arc<PilotSettings>,
    /// Jetons de réservation, choisis ici pour que la garde existe avant
    /// l'envoi de l'admission.
    next_token: Arc<AtomicU64>,
    /// Jeton des arrêts globaux : annulé (puis remplacé) par chaque arrêt
    /// d'urgence ou de fermeture ; les confirmations ouvertes sous ce jeton
    /// sont abandonnées.
    global_stop: GlobalStop,
    /// Base en lecture seule (06 §2) : erreur rendue à toute création,
    /// avant toute confirmation (réutilisation comprise).
    read_only: Option<StoreError>,
}

/// Jeton courant des arrêts globaux, partagé avec l'acteur.
pub(crate) type GlobalStop = Arc<Mutex<CancellationToken>>;

/// Attend la réponse de l'acteur à un ordre déjà déposé dans son canal, ou
/// constate son arrêt (`actor_gone` : `closed()` de l'émetteur utilisé).
///
/// L'abandon du `oneshot::Sender` ne suffit pas à signaler l'arrêt : avec
/// tokio, un `try_send` (ou `send`) concurrent de la destruction du
/// récepteur réserve sa place avant la fermeture du canal puis dépose le
/// message après son vidage ; le message, et la réponse qu'il porte,
/// restent dans le canal tant qu'un émetteur vit — la poignée elle-même.
/// Sans ce second signal, l'appelant attendrait sans fin (CI du
/// 2026-12-12). Récepteur détruit : plus aucune réponse ne peut partir
/// (les réponses ne sont remises que par l'acteur, dans la tâche qui
/// possède le récepteur) ; une réponse déjà remise est rendue.
async fn await_reply<T>(
    mut rx: oneshot::Receiver<T>,
    actor_gone: impl Future<Output = ()>,
) -> Result<T, PilotError> {
    tokio::select! {
        biased;
        r = &mut rx => r.map_err(|_| PilotError::Stopped),
        () = actor_gone => match rx.try_recv() {
            Ok(v) => Ok(v),
            Err(_) => {
                tracing::warn!(
                    op = "actor_reply",
                    reply = std::any::type_name::<T>(),
                    "réponse jamais remise : pilotage arrêté"
                );
                Err(PilotError::Stopped)
            }
        },
    }
}

fn current(stop: &GlobalStop) -> CancellationToken {
    stop.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

impl std::fmt::Debug for Pilot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pilot").finish_non_exhaustive()
    }
}

/// Garde de réservation : libère la place réservée si la création n'est
/// pas engagée (demande abandonnée à n'importe quel moment, confirmation
/// refusée). Créée **avant** l'envoi de l'admission ; libérer un jeton
/// inconnu de l'acteur est sans effet.
struct Reservation {
    token: u64,
    tx: ActorSender<Msg>,
    committed: bool,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let token = self.token;
        let refused = match self.tx.send(Msg::Release { token }) {
            Ok(()) => return,
            Err(refused) => refused,
        };
        match refused.error {
            // Acteur arrêté : la réservation a disparu avec lui.
            ChannelError::Closed { .. } => {
                tracing::debug!(
                    op = "runtime_create",
                    "réservation abandonnée : pilotage arrêté"
                );
            }
            // Canal plein : libération garantie par un envoi qui attend
            // une place (jamais perdue tant que l'acteur vit).
            ChannelError::Busy { .. } => {
                let raw = self.tx.raw();
                match tokio::runtime::Handle::try_current() {
                    Ok(handle) => {
                        handle.spawn(async move {
                            if raw.send(refused.order).await.is_err() {
                                tracing::debug!(
                                    op = "runtime_create",
                                    "réservation abandonnée : pilotage arrêté"
                                );
                            }
                        });
                    }
                    Err(e) => tracing::error!(
                        op = "runtime_create",
                        error = %e,
                        "réservation non libérée : canal plein hors exécuteur"
                    ),
                }
            }
        }
    }
}

impl Pilot {
    /// Lit en base ce dont le pilotage a besoin au démarrage : les runtimes
    /// non terminaux et les `stopped` du jour local ou de la fenêtre des
    /// créations rapprochées (EXF-CST-013, EXF-RTM-011), les
    /// [`EVENT_LOG_CAPACITY`] derniers `GuardEvent` (ENF-CNC-003) et l'heure
    /// de la fermeture précédente, effacée en la lisant (EXF-RTM-031).
    ///
    /// # Errors
    /// [`PilotError::Store`] : base illisible ; le pilotage ne démarre pas
    /// sur un état supposé.
    pub async fn load(
        ports: &PilotPorts,
        settings: &PilotSettings,
    ) -> Result<PilotStart, PilotError> {
        Self::load_with(ports, settings, None).await
    }

    /// Comme [`Pilot::load`], pour une base ouverte en lecture seule
    /// (ENF-RES-005, décision du 2026-12-12) : aucune écriture. L'heure de
    /// la fermeture précédente est lue sans être effacée (le coût de
    /// fermeture est affiché, et le sera de nouveau au démarrage suivant
    /// tant que la base reste en lecture seule, 03 §4). Le pilotage démarre
    /// en mode dégradé : `cause` est rendue à toute création ; seuls
    /// l'arrêt d'urgence et la fermeture suppriment des runtimes (06 §2).
    ///
    /// # Errors
    /// [`PilotError::Store`] : base illisible.
    pub async fn load_read_only(
        ports: &PilotPorts,
        settings: &PilotSettings,
        cause: StoreError,
    ) -> Result<PilotStart, PilotError> {
        Self::load_with(ports, settings, Some(cause)).await
    }

    async fn load_with(
        ports: &PilotPorts,
        settings: &PilotSettings,
        read_only: Option<StoreError>,
    ) -> Result<PilotStart, PilotError> {
        let now = ports.clock.now();
        // Jour local précédent compris : le décalage local a pu changer
        // depuis minuit (changement d'heure), et le pilotage ne connaît que
        // celui en vigueur au démarrage (03 §4). Les sommes restent
        // bornées au jour local par le compteur du jour.
        let day_start = collabview_core::guard::local_day(now, settings.local_offset).0;
        let since = (day_start - Duration::from_secs(24 * 3600)).min(now - settings.burst_window);
        let records = ports.runtimes.list_for_pilot(since).await?;
        let capacity = u32::try_from(EVENT_LOG_CAPACITY).unwrap_or(u32::MAX);
        let events = ports.guard_events.recent(capacity).await?;
        let closed_at = match &read_only {
            None => ports.app_state.take_closed_at().await?,
            // Lecture seule : lue sans être effacée (03 §4).
            Some(_) => ports.app_state.read_closed_at().await?,
        };
        match &read_only {
            None => tracing::info!(
                op = "pilot_load",
                runtimes = records.len(),
                events = events.len(),
                closed_at = ?closed_at,
                "pilotage relu en base"
            ),
            Some(cause) => tracing::warn!(
                op = "pilot_load",
                runtimes = records.len(),
                events = events.len(),
                closed_at = ?closed_at,
                cause = %cause,
                "pilotage relu en base en lecture seule : mode dégradé"
            ),
        }
        Ok(PilotStart {
            records,
            events,
            closed_at,
            read_only,
        })
    }

    /// Enregistre l'heure de fermeture de l'application (EXF-RTM-031),
    /// à appeler à la fermeture, après le choix d'ENF-CNC-002.
    ///
    /// # Errors
    /// [`PilotError::Store`] : heure non enregistrée.
    pub async fn record_exit(&self) -> Result<(), PilotError> {
        self.ask(|reply| Msg::RecordExit { reply }).await?
    }

    /// Démarre l'acteur sous le superviseur (tâche `runtime_manager`).
    ///
    /// # Panics
    /// Appelée hors d'un exécuteur tokio.
    pub fn start(
        sup: &mut Supervisor,
        ports: PilotPorts,
        settings: PilotSettings,
        start: PilotStart,
    ) -> Self {
        let (tx, rx) = actor_channel::<Msg>("runtime_manager");
        let (prio, prio_rx) = mpsc::channel::<Msg>(PRIORITY_CAPACITY);
        let settings = Arc::new(settings);
        let (state_tx, state_rx) = watch::channel(PilotSnapshot::default());
        let global_stop: GlobalStop = Arc::new(Mutex::new(CancellationToken::new()));
        let read_only = start.read_only.clone();
        let actor = actor::Actor::new(
            ports.clone(),
            settings.clone(),
            start,
            state_tx,
            tx.clone(),
            global_stop.clone(),
        );
        sup.spawn("runtime_manager", move |token| async move {
            actor.run(rx, prio_rx, token).await;
            Ok::<(), TaskFailure>(())
        });
        Self {
            tx,
            prio,
            state: state_rx,
            ports,
            settings,
            next_token: Arc::new(AtomicU64::new(1)),
            global_stop,
            read_only,
        }
    }

    /// Tâche `CostGuard` : une passe toutes les 30 s (06 §4).
    pub fn spawn_cost_guard(&self, sup: &mut Supervisor) {
        let me = self.clone();
        sup.spawn("cost_guard", move |token| async move {
            loop {
                if token
                    .run_until_cancelled(tokio::time::sleep(
                        collabview_core::guard::COST_GUARD_PERIOD,
                    ))
                    .await
                    .is_none()
                {
                    return Ok(());
                }
                if let Err(e) = me.tick().await {
                    tracing::warn!(op = "cost_guard", error = %e, "passe des garde-fous impossible");
                }
            }
        });
    }

    /// Tâche `Reconciler` : au démarrage, puis à la période courante
    /// (60 s, doublée jusqu'à 10 min si le quota est dépassé, ENF-RES-011).
    pub fn spawn_reconciler(&self, sup: &mut Supervisor) {
        let me = self.clone();
        sup.spawn("reconciler", move |token| async move {
            loop {
                if let Err(e) = me.reconcile().await {
                    tracing::warn!(op = "reconcile", error = %e, "réconciliation en échec");
                }
                let period = me.snapshot().reconcile_period;
                if token
                    .run_until_cancelled(tokio::time::sleep(period))
                    .await
                    .is_none()
                {
                    return Ok(());
                }
            }
        });
    }

    /// Instantané courant.
    #[must_use]
    pub fn snapshot(&self) -> PilotSnapshot {
        self.state.borrow().clone()
    }

    /// Abonnement à l'instantané (02 §3, `watch`).
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<PilotSnapshot> {
        self.state.clone()
    }

    /// Ordre par la file prioritaire : attend une place, jamais refusé.
    async fn ask_priority<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> Msg,
    ) -> Result<T, PilotError> {
        let (reply, rx) = oneshot::channel();
        self.prio
            .send(make(reply))
            .await
            .map_err(|_| PilotError::Stopped)?;
        await_reply(rx, self.prio.closed()).await
    }

    async fn ask<T>(&self, make: impl FnOnce(oneshot::Sender<T>) -> Msg) -> Result<T, PilotError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(make(reply))
            .map_err(|e| PilotError::Channel(e.error))?;
        await_reply(rx, self.tx.closed()).await
    }

    /// Crée un runtime du type `key` (06 §2) : éligibilité lue chez Colab,
    /// admission (connexion `full`, EXF-RTM-007, EXF-CST-013), confirmations
    /// natives (EXF-RTM-005, EXF-CST-002, EXF-CST-019), puis enregistrement
    /// `requested` **avant** le `POST` (EXF-RTM-002). Rend l'identifiant dès
    /// que la création est lancée ; la suite est publiée dans l'instantané.
    ///
    /// # Errors
    /// [`PilotError`] : refus, confirmation refusée, Colab en échec.
    pub async fn create(&self, key: RuntimeSpecKey) -> Result<RuntimeId, PilotError> {
        self.create_with_outcome(key).await.map(|o| o.id().clone())
    }

    /// Comme [`Pilot::create`], en distinguant la réutilisation d'un
    /// runtime prêt (EXF-RTM-006) d'une création. Un arrêt d'urgence ou de
    /// fermeture pendant une confirmation l'abandonne : la création ne part
    /// jamais ([`PilotError::CancelledByEmergency`]).
    ///
    /// # Errors
    /// [`PilotError`] : refus, confirmation refusée, Colab en échec.
    pub async fn create_with_outcome(
        &self,
        key: RuntimeSpecKey,
    ) -> Result<CreateOutcome, PilotError> {
        // Refus avant toute confirmation, réutilisation comprise (06 §2).
        if let Some(e) = &self.read_only {
            return Err(PilotError::Store(e.clone()));
        }
        let stop = current(&self.global_stop);
        let specs = self
            .ports
            .colab
            .list_runtime_specs()
            .await
            .map_err(PilotError::Colab)?;
        let spec = specs
            .into_iter()
            .find(|s| s.key == key)
            .ok_or(PilotError::UnknownSpec)?;
        let rate = match self.settings.rates.get(&key.accelerator) {
            Some(&v) => {
                Some(CuRate::new(v).map_err(|_| PilotError::InvalidRate(key.accelerator.clone()))?)
            }
            None => None,
        };
        // EXF-RTM-006 : proposer un runtime `ready` du même type, d'origine
        // `app`, avant toute création.
        if let Some(id) = self.reuse_candidate(&key) {
            let accepted = self
                .until_global_stop(
                    &stop,
                    self.ask_confirm(ConfirmRequest {
                        message_key: "confirm.runtime_reuse".to_owned(),
                        params: vec![
                            ("runtime_id".to_owned(), id.as_str().to_owned()),
                            ("variant".to_owned(), key.variant.api_value().to_owned()),
                            ("accelerator".to_owned(), key.accelerator.clone()),
                            ("shape".to_owned(), key.shape.api_value().to_owned()),
                        ],
                    }),
                )
                .await?;
            if accepted {
                tracing::info!(
                    op = "runtime_create",
                    runtime_id = id.as_str(),
                    "runtime prêt réutilisé : aucune création (EXF-RTM-006)"
                );
                // Réutiliser est une action explicite sur ce runtime
                // (EXF-CST-011).
                self.activity(&id, Activity::UserAction)?;
                return Ok(CreateOutcome::Reused(id));
            }
        }
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let mut reservation = Reservation {
            token,
            tx: self.tx.clone(),
            committed: false,
        };
        let plan = self
            .ask(|reply| Msg::Admit {
                token,
                key: key.clone(),
                eligible: spec.eligible,
                rate,
                reply,
            })
            .await??;
        self.until_global_stop(&stop, self.confirm_creation(&key, rate, plan))
            .await?;
        let id = self
            .ask(|reply| Msg::Commit {
                token,
                confirmed_expensive: plan.confirm_expensive,
                reply,
            })
            .await?;
        // La réservation est consommée par `Commit` (succès ou refus).
        reservation.committed = true;
        id.map(CreateOutcome::Created)
    }

    /// Runtime `ready` d'origine `app` du type `key` (EXF-RTM-006).
    fn reuse_candidate(&self, key: &RuntimeSpecKey) -> Option<RuntimeId> {
        self.state
            .borrow()
            .runtimes
            .iter()
            .find(|r| {
                r.record.origin == Origin::App
                    && r.record.state == RuntimeState::Ready
                    && &r.record.key == key
            })
            .map(|r| r.record.id.clone())
    }

    /// Attend `fut`, sauf si un arrêt global annule `stop` : la demande
    /// est alors abandonnée (décision du 2026-12-11).
    async fn until_global_stop<T>(
        &self,
        stop: &CancellationToken,
        fut: impl std::future::Future<Output = Result<T, PilotError>>,
    ) -> Result<T, PilotError> {
        match stop.run_until_cancelled(fut).await {
            Some(r) => r,
            None => {
                tracing::info!(
                    op = "runtime_create",
                    "confirmation abandonnée : arrêt d'urgence ou de fermeture"
                );
                Err(PilotError::CancelledByEmergency)
            }
        }
    }

    async fn confirm_creation(
        &self,
        key: &RuntimeSpecKey,
        rate: Option<CuRate>,
        plan: CreatePlan,
    ) -> Result<(), PilotError> {
        let type_params = || {
            vec![
                ("variant".to_owned(), key.variant.api_value().to_owned()),
                ("accelerator".to_owned(), key.accelerator.clone()),
                ("shape".to_owned(), key.shape.api_value().to_owned()),
            ]
        };
        if plan.confirm_expensive {
            let mut params = type_params();
            params.push((
                "rate_cu_per_hour".to_owned(),
                rate.map_or_else(|| "unknown".to_owned(), |r| format!("{}", r.cu_per_hour())),
            ));
            params.push((
                "session_cap_cu".to_owned(),
                format!("{}", self.settings.session_cap_cu),
            ));
            self.require(ConfirmRequest {
                message_key: "confirm.runtime_create_expensive".to_owned(),
                params,
            })
            .await?;
        }
        if plan.confirm_unknown_rate {
            self.require(ConfirmRequest {
                message_key: "confirm.runtime_create_unknown_rate".to_owned(),
                params: type_params(),
            })
            .await?;
        }
        if let Some(at) = plan.confirm_expiry {
            let mut params = type_params();
            params.push(("refresh_expires_at".to_owned(), at.to_string()));
            self.require(ConfirmRequest {
                message_key: "confirm.runtime_create_auth_expiry".to_owned(),
                params,
            })
            .await?;
        }
        if let Some(recent) = plan.confirm_burst {
            // EXF-RTM-011 : avertissement et confirmation, jamais un refus.
            tracing::warn!(
                op = "runtime_create",
                recent_creations = recent,
                limit = self.settings.burst_max_creations,
                window_min = self.settings.burst_window.as_secs() / 60,
                "créations rapprochées : risque de refus NO_RUNTIMES, confirmation demandée"
            );
            let mut params = type_params();
            params.push(("recent_creations".to_owned(), recent.to_string()));
            params.push((
                "limit".to_owned(),
                self.settings.burst_max_creations.to_string(),
            ));
            params.push((
                "window_min".to_owned(),
                (self.settings.burst_window.as_secs() / 60).to_string(),
            ));
            self.require(ConfirmRequest {
                message_key: "confirm.runtime_create_burst".to_owned(),
                params,
            })
            .await?;
        }
        Ok(())
    }

    async fn ask_confirm(&self, req: ConfirmRequest) -> Result<bool, PilotError> {
        let key = req.message_key.clone();
        let accepted = self.ports.confirm.confirm(req).await?;
        tracing::info!(
            op = "user_confirm",
            message_key = key.as_str(),
            accepted,
            "confirmation native"
        );
        Ok(accepted)
    }

    async fn require(&self, req: ConfirmRequest) -> Result<(), PilotError> {
        if self.ask_confirm(req).await? {
            Ok(())
        } else {
            Err(PilotError::NotConfirmed)
        }
    }

    /// Arrêt demandé par l'utilisateur (06 §2). Un runtime `discovered`
    /// (EXF-RTM-008), ou reclassé avec un run inconnu en cours ou une
    /// lecture des runs en échec (EXF-RTM-010, 06 §5), exige une
    /// confirmation native (ENF-SEC-008) dont le texte suit la raison rendue
    /// par l'acteur. Pendant une
    /// création, l'arrêt est appliqué à son issue (aucune création n'est
    /// laissée derrière).
    ///
    /// # Errors
    /// [`PilotError`].
    pub async fn stop(&self, id: &RuntimeId) -> Result<(), PilotError> {
        match self
            .ask(|reply| Msg::Stop {
                id: id.clone(),
                confirmed: false,
                reply,
            })
            .await?
        {
            Err(PilotError::NeedsConfirmation(reason)) => {
                self.require(ConfirmRequest {
                    message_key: reason.message_key().to_owned(),
                    params: vec![("runtime_id".to_owned(), id.as_str().to_owned())],
                })
                .await?;
                self.ask(|reply| Msg::Stop {
                    id: id.clone(),
                    confirmed: true,
                    reply,
                })
                .await?
            }
            other => other,
        }
    }

    /// Arrêt d'urgence (EXF-CST-014) : tous les runtimes d'origine `app`,
    /// sans confirmation, suppressions en parallèle ; rend le résultat par
    /// runtime et les `discovered` à proposer. Une réconciliation suit
    /// (06 §5).
    ///
    /// # Errors
    /// [`PilotError`] : acteur indisponible.
    pub async fn emergency_stop(&self) -> Result<StopAllReport, PilotError> {
        let report = self
            .ask_priority(|reply| Msg::StopAll {
                reason: actor::StopAllReason::Emergency,
                reply,
            })
            .await??;
        if let Err(e) = self.reconcile().await {
            tracing::warn!(op = "emergency_stop", error = %e, "réconciliation après l'arrêt d'urgence en échec");
        }
        Ok(report)
    }

    /// Arrêt propre avec suppression des runtimes `app` (choix « arrêter »
    /// à la fermeture, ENF-CNC-002) : suppressions bornées à `budget`
    /// (20 s, ENF-CNC-003) ; chaque échec est journalisé en `ERROR` et
    /// enregistré en `GuardEvent` `stop_failed`.
    ///
    /// # Errors
    /// [`PilotError`] : acteur indisponible.
    pub async fn stop_all_for_exit(&self, budget: Duration) -> Result<StopAllReport, PilotError> {
        let deadline = tokio::time::Instant::now() + budget;
        let (reply, rx) = oneshot::channel();
        let sent = tokio::time::timeout_at(
            deadline,
            self.prio.send(Msg::StopAll {
                reason: actor::StopAllReason::AppExit,
                reply,
            }),
        )
        .await;
        match sent {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(PilotError::Stopped),
            Err(_) => {
                tracing::error!(
                    op = "stop_all",
                    "arrêt de fermeture non transmis dans le délai"
                );
                return Err(PilotError::Stopped);
            }
        }
        match tokio::time::timeout_at(deadline, await_reply(rx, self.prio.closed())).await {
            Ok(r) => r?,
            Err(_) => {
                self.ask_priority(|reply| Msg::StopAllExpired { reply })
                    .await?
            }
        }
    }

    /// Activité sur un runtime (EXF-CST-011).
    ///
    /// # Errors
    /// [`PilotError::Channel`] : ordre refusé.
    pub fn activity(&self, id: &RuntimeId, activity: Activity) -> Result<(), PilotError> {
        self.tx
            .send(Msg::Activity {
                id: id.clone(),
                activity,
            })
            .map_err(|e| PilotError::Channel(e.error))
    }

    /// Annule le compte à rebours d'inactivité (EXF-CST-010) :
    /// `last_activity_at` est remis à maintenant.
    ///
    /// # Errors
    /// [`PilotError::NoCountdown`] si le compte à rebours est déjà écoulé.
    pub async fn cancel_countdown(&self, id: &RuntimeId) -> Result<(), PilotError> {
        self.ask(|reply| Msg::CancelCountdown {
            id: id.clone(),
            reply,
        })
        .await?
    }

    /// Relève le plafond de session d'un runtime, après confirmation
    /// native (EXF-CST-012, ENF-SEC-008).
    ///
    /// # Errors
    /// [`PilotError`].
    pub async fn raise_session_cap(
        &self,
        id: &RuntimeId,
        new_cap_cu: f64,
    ) -> Result<(), PilotError> {
        let current = self
            .snapshot()
            .runtime(id)
            .and_then(|r| r.session_cap_cu)
            .ok_or_else(|| PilotError::UnknownRuntime(id.as_str().to_owned()))?;
        if !(new_cap_cu.is_finite() && new_cap_cu > current) {
            return Err(PilotError::InvalidCap(format!(
                "{new_cap_cu} (plafond courant {current})"
            )));
        }
        self.require(ConfirmRequest {
            message_key: "confirm.raise_session_cap".to_owned(),
            params: vec![
                ("runtime_id".to_owned(), id.as_str().to_owned()),
                ("old_cap_cu".to_owned(), format!("{current}")),
                ("new_cap_cu".to_owned(), format!("{new_cap_cu}")),
            ],
        })
        .await?;
        self.ask(|reply| Msg::RaiseCap {
            id: id.clone(),
            new_cap_cu,
            reply,
        })
        .await?
    }

    /// État de la connexion (création, garde-fous aveugles, arrêt
    /// préventif).
    ///
    /// # Errors
    /// [`PilotError::Channel`] : ordre refusé.
    pub fn set_auth(&self, status: AuthStatus) -> Result<(), PilotError> {
        self.tx
            .send(Msg::SetAuth { status })
            .map_err(|e| PilotError::Channel(e.error))
    }

    /// Une passe des garde-fous (`CostGuard`).
    ///
    /// # Errors
    /// [`PilotError`] : acteur indisponible.
    pub async fn tick(&self) -> Result<(), PilotError> {
        self.ask(|reply| Msg::Tick { reply: Some(reply) }).await?
    }

    /// Une réconciliation (06 §5) : rend les décisions prises. Les appels
    /// qui en découlent (rejeu, suppression, sonde) continuent en tâche de
    /// fond ; leur effet est publié dans l'instantané.
    ///
    /// # Errors
    /// [`PilotError::Colab`] : `runtimes.list` en échec.
    pub async fn reconcile(&self) -> Result<Vec<Decision>, PilotError> {
        self.ask(|reply| Msg::Reconcile { reply }).await?
    }

    /// Attend que l'instantané vérifie `pred`, au plus `max`.
    ///
    /// # Errors
    /// `Err(snapshot)` : délai écoulé, avec le dernier instantané.
    pub async fn wait_for(
        &self,
        max: Duration,
        pred: impl Fn(&PilotSnapshot) -> bool,
    ) -> Result<PilotSnapshot, Box<PilotSnapshot>> {
        let mut rx = self.state.clone();
        match tokio::time::timeout(max, rx.wait_for(|s| pred(s))).await {
            Ok(Ok(s)) => Ok(s.clone()),
            _ => Err(Box::new(self.snapshot())),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Course de tokio (1.54) entre `Sender::try_send` (place réservée,
    /// puis message déposé) et `Drop for Receiver` (fermeture, puis vidage) :
    /// un message déposé après le vidage reste dans le canal tant qu'un
    /// émetteur vit, avec son `oneshot::Sender`. La réponse n'arrive alors
    /// jamais et n'est jamais abandonnée : l'appelant attendait sans fin
    /// (CI du 2026-12-12, `pilot_sqlite`, `Host::kill`). La place réservée
    /// avant la destruction du récepteur reproduit cet état sans hasard.
    #[tokio::test]
    async fn reply_stranded_in_the_channel_of_a_stopped_actor_gives_stopped() {
        let (tx, actor_rx) = mpsc::channel::<oneshot::Sender<u8>>(1);
        let permit = tx.reserve().await.unwrap();
        drop(actor_rx);
        let (reply, rx) = oneshot::channel();
        permit.send(reply);
        // Délai du test seulement (détecteur) : le code livré n'en a pas.
        let r = tokio::time::timeout(Duration::from_secs(5), await_reply(rx, tx.closed()))
            .await
            .expect("appelant bloqué : réponse ni remise ni abandonnée");
        assert_eq!(r, Err(PilotError::Stopped));
    }

    /// Réponse remise juste avant l'arrêt de l'acteur : jamais perdue.
    #[tokio::test]
    async fn reply_sent_before_the_actor_stops_is_returned() {
        let (tx, actor_rx) = mpsc::channel::<u8>(1);
        let (reply, rx) = oneshot::channel();
        reply.send(7).unwrap();
        drop(actor_rx);
        assert_eq!(await_reply(rx, tx.closed()).await, Ok(7));
    }

    /// Réponse remise pendant que l'arrêt est constaté (la branche `rx`,
    /// prioritaire, était encore vide) : rendue par `try_recv`, jamais
    /// remplacée par `Stopped`.
    #[tokio::test]
    async fn reply_delivered_as_the_stop_is_seen_is_returned_by_try_recv() {
        let (reply, rx) = oneshot::channel();
        let gone = async move {
            reply.send(9).unwrap();
        };
        assert_eq!(await_reply(rx, gone).await, Ok(9));
    }

    /// Acteur vivant : la réponse est attendue, même tardive.
    #[tokio::test]
    async fn live_actor_reply_is_awaited() {
        let (tx, _actor_rx) = mpsc::channel::<u8>(1);
        let (reply, rx) = oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            reply.send(3).unwrap();
        });
        assert_eq!(await_reply(rx, tx.closed()).await, Ok(3));
    }

    /// Réponse abandonnée par un acteur vivant : `Stopped`.
    #[tokio::test]
    async fn dropped_reply_gives_stopped() {
        let (tx, _actor_rx) = mpsc::channel::<u8>(1);
        let (reply, rx) = oneshot::channel::<u8>();
        drop(reply);
        assert_eq!(await_reply(rx, tx.closed()).await, Err(PilotError::Stopped));
    }
}
