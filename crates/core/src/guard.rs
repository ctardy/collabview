//! Règles pures des garde-fous de coût et de la création (06 §2 et §4).
//!
//! Le domaine décide ; `collabview_engine::pilot` mesure le temps (horloge
//! monotone, EXF-DAT-007), lance les comptes à rebours, appelle Colab et
//! journalise.

use std::time::Duration;

use time::{UtcDateTime, UtcOffset};

use crate::clock::MonoInstant;
use crate::colab::RuntimeSpecKey;
use crate::cost::{CuRate, Estimate, estimate, estimated_cu};
use crate::expiry::RefreshExpiry;
use crate::ids::RuntimeId;
use crate::runtime::{Origin, RuntimeRecord, StopReason};
use crate::state::RuntimeState;

/// Compte à rebours avant un arrêt par un garde-fou (EXF-CST-010, 012, 013,
/// 018) : 60 s.
pub const GUARD_COUNTDOWN: Duration = Duration::from_secs(60);

/// Période de la tâche `CostGuard` (06 §4) : 30 s.
pub const COST_GUARD_PERIOD: Duration = Duration::from_secs(30);

/// Seuil d'alerte du plafond de session : 80 % (EXF-CST-012).
pub const SESSION_ALERT_RATIO: f64 = 0.8;

/// Bornes du délai d'inactivité, en minutes (EXF-CST-015).
pub const IDLE_TIMEOUT_MIN_BOUNDS: (u32, u32) = (5, 240);

/// Avance de l'arrêt préventif sur l'expiration du jeton de
/// rafraîchissement : 30 min (EXF-CST-018).
pub const PREVENTIVE_STOP_LEAD: Duration = Duration::from_secs(30 * 60);

/// Fin estimée d'une création pour l'avertissement d'expiration : 1 h
/// (EXF-CST-019).
pub const CREATE_EXPIRY_HORIZON: Duration = Duration::from_secs(3600);

/// Créations rapprochées (EXF-RTM-011, quota `NO_RUNTIMES`, Q22) : à
/// partir de ce nombre de créations dans la fenêtre, la suivante exige une
/// confirmation. Défaut 3, seuil à revoir quand Q22 sera tranchée.
pub const BURST_MAX_CREATIONS_DEFAULT: u32 = 3;

/// Bornes de `runtimes.burst_max_creations` (EXF-RTM-011).
pub const BURST_MAX_CREATIONS_BOUNDS: (u32, u32) = (1, 10);

/// Fenêtre des créations rapprochées, en minutes : défaut 10 (EXF-RTM-011).
pub const BURST_WINDOW_MIN_DEFAULT: u32 = 10;

/// Bornes de `runtimes.burst_window_min` (EXF-RTM-011).
pub const BURST_WINDOW_MIN_BOUNDS: (u32, u32) = (1, 60);

/// Nature d'un `GuardEvent` (`guard_event.kind`, 03 §4) : liste fermée de
/// 06 §4 (décision du 2026-12-11), suivie par la contrainte `CHECK` de la
/// colonne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GuardEventKind {
    /// Runtime au préfixe de cette installation reclassé `app`.
    Reclassified,
    /// Plafond de session inapplicable : taux inconnu.
    CapNotApplicable,
    /// Garde-fous aveugles (pas de connexion, `reauth_required`).
    GuardsBlind,
    /// Suppression en échec.
    StopFailed,
    /// Arrêt à l'inactivité.
    IdleStop,
    /// Alerte à 80 % du plafond de session.
    SessionCapAlert,
    /// Arrêt au plafond de session.
    SessionCapStop,
    /// Plafond de session relevé pour ce runtime (confirmé).
    SessionCapRaised,
    /// Arrêt au plafond journalier.
    DailyCapStop,
    /// Arrêt d'urgence.
    Emergency,
    /// Arrêt préventif avant expiration de l'autorisation.
    PreventiveStop,
    /// Compte à rebours lancé.
    CountdownStarted,
    /// Compte à rebours annulé.
    CountdownCancelled,
    /// Nettoyage distant en échec : `in/` ou `out/` d'un run d'un projet
    /// `sensitive` non supprimés sur le runtime (ENF-PRIV-003, décision
    /// du 2026-12-12) ; détail : `run_id`, `error`.
    RemoteCleanupFailed,
}

impl GuardEventKind {
    /// Toutes les valeurs (liste fermée de 06 §4).
    pub const ALL: [Self; 14] = [
        Self::Reclassified,
        Self::CapNotApplicable,
        Self::GuardsBlind,
        Self::StopFailed,
        Self::IdleStop,
        Self::SessionCapAlert,
        Self::SessionCapStop,
        Self::SessionCapRaised,
        Self::DailyCapStop,
        Self::Emergency,
        Self::PreventiveStop,
        Self::CountdownStarted,
        Self::CountdownCancelled,
        Self::RemoteCleanupFailed,
    ];

    /// Valeur lue ; `None` hors de la liste fermée.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == value)
    }

    /// Valeur persistée (`guard_event.kind`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reclassified => "reclassified",
            Self::CapNotApplicable => "cap_not_applicable",
            Self::GuardsBlind => "guards_blind",
            Self::StopFailed => "stop_failed",
            Self::IdleStop => "idle_stop",
            Self::SessionCapAlert => "session_cap_alert",
            Self::SessionCapStop => "session_cap_stop",
            Self::SessionCapRaised => "session_cap_raised",
            Self::DailyCapStop => "daily_cap_stop",
            Self::Emergency => "emergency",
            Self::PreventiveStop => "preventive_stop",
            Self::CountdownStarted => "countdown_started",
            Self::CountdownCancelled => "countdown_cancelled",
            Self::RemoteCleanupFailed => "remote_cleanup_failed",
        }
    }
}

/// Clés des valeurs mesurées d'un `GuardEvent` (`detail_json`, liste
/// fermée de 06 §4).
pub const DETAIL_KEYS: [&str; 15] = [
    "idle_minutes",
    "threshold",
    "used_cu",
    "cap_cu",
    "old_cap_cu",
    "new_cap_cu",
    "partial",
    "refresh_expires_at",
    "guard",
    "reason",
    "cause",
    "error",
    "origin",
    "from",
    "run_id",
];

/// Clé de détail lue (`detail_json`) ; `None` hors de [`DETAIL_KEYS`].
#[must_use]
pub fn detail_key(value: &str) -> Option<&'static str> {
    DETAIL_KEYS.into_iter().find(|k| *k == value)
}

/// Action ou alerte d'un garde-fou (`GuardEvent`, 03 §1 et §4) : runtime,
/// motif, valeurs mesurées (EXF-CST-017).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardEvent {
    /// Heure murale de l'événement.
    pub at: UtcDateTime,
    /// Runtime concerné, s'il y en a un.
    pub runtime_id: Option<RuntimeId>,
    /// Nature.
    pub kind: GuardEventKind,
    /// Valeurs mesurées (`detail_json`), clés stables.
    pub detail: Vec<(&'static str, String)>,
}

impl GuardEvent {
    /// Valeur d'un détail.
    #[must_use]
    pub fn detail(&self, key: &str) -> Option<&str> {
        self.detail
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Garde-fou qui arrête un runtime après un compte à rebours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GuardReason {
    /// Inactivité (EXF-CST-010).
    Idle,
    /// Plafond de session (EXF-CST-012).
    SessionCap,
    /// Plafond journalier (EXF-CST-013).
    DailyCap,
    /// Expiration proche du jeton de rafraîchissement (EXF-CST-018).
    Preventive,
}

impl GuardReason {
    /// Motif d'arrêt enregistré (`stop_reason`, 06 §4 ; `preventive`
    /// pour EXF-CST-018, décision du 2026-12-11).
    #[must_use]
    pub fn stop_reason(self) -> StopReason {
        match self {
            Self::Idle => StopReason::Idle,
            Self::SessionCap => StopReason::SessionCap,
            Self::DailyCap => StopReason::DailyCap,
            Self::Preventive => StopReason::Preventive,
        }
    }

    /// `GuardEvent` de l'arrêt.
    #[must_use]
    pub fn stop_event(self) -> GuardEventKind {
        match self {
            Self::Idle => GuardEventKind::IdleStop,
            Self::SessionCap => GuardEventKind::SessionCapStop,
            Self::DailyCap => GuardEventKind::DailyCapStop,
            Self::Preventive => GuardEventKind::PreventiveStop,
        }
    }

    /// Nom stable (journaux, détail des événements).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::SessionCap => "session_cap",
            Self::DailyCap => "daily_cap",
            Self::Preventive => "preventive",
        }
    }
}

/// Activité signalée sur un runtime (EXF-CST-011).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// Un run en cours.
    RunActive,
    /// Un transfert en cours.
    TransferActive,
    /// Une action explicite de l'utilisateur sur ce runtime.
    UserAction,
    /// Consultation de l'écran : ne compte pas.
    ScreenView,
}

/// Vrai si l'activité remet le compteur d'inactivité à zéro (EXF-CST-011).
#[must_use]
pub fn resets_idle(activity: Activity) -> bool {
    match activity {
        Activity::RunActive | Activity::TransferActive | Activity::UserAction => true,
        Activity::ScreenView => false,
    }
}

/// Vrai si le runtime doit entrer dans le compte à rebours d'inactivité
/// (EXF-CST-010) : origine `app`, état `ready` ou `unreachable` (toujours
/// facturé, aucun run possible : décision du 2026-12-11), inactif depuis
/// au moins `threshold`, et arrêt à l'inactivité non suspendu
/// (EXF-RTM-010). Un `discovered` n'est jamais arrêté automatiquement
/// (EXF-RTM-008).
#[must_use]
pub fn idle_stop_due(
    origin: Origin,
    state: RuntimeState,
    idle_for: Duration,
    threshold: Duration,
    suspended: bool,
) -> bool {
    origin == Origin::App
        && matches!(state, RuntimeState::Ready | RuntimeState::Unreachable)
        && !suspended
        && idle_for >= threshold
}

/// Niveau d'un plafond.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapLevel {
    /// Sous 80 %.
    Below,
    /// De 80 % (inclus) à 100 % (exclu).
    Alert,
    /// 100 % ou plus.
    Reached,
}

/// Niveau de `used` face à `cap` (EXF-CST-012, EXF-CST-013). `cap` est
/// strictement positif (EXF-CST-015) ; un `cap` nul ou invalide est traité
/// comme atteint (jamais comme « pas de plafond »).
#[must_use]
pub fn cap_level(used: f64, cap: f64) -> CapLevel {
    if !(cap.is_finite() && cap > 0.0) || used >= cap {
        CapLevel::Reached
    } else if used >= cap * SESSION_ALERT_RATIO {
        CapLevel::Alert
    } else {
        CapLevel::Below
    }
}

/// Bornes `[début, fin[` du jour local qui contient `now` (06 §3 : « jour
/// local »), en UTC.
#[must_use]
pub fn local_day(now: UtcDateTime, offset: UtcOffset) -> (UtcDateTime, UtcDateTime) {
    let local = now.to_offset(offset);
    let midnight = local.replace_time(time::Time::MIDNIGHT);
    let start = midnight.to_utc();
    (start, start + Duration::from_secs(24 * 3600))
}

/// Somme estimée du jour local, tous runtimes inclus (`discovered` compris,
/// EXF-CST-013). Somme partielle si des taux sont inconnus (06 §3).
#[must_use]
pub fn daily_estimate(records: &[RuntimeRecord], now: UtcDateTime, offset: UtcOffset) -> Estimate {
    let (from, _) = local_day(now, offset);
    let usages: Vec<_> = records.iter().map(|r| r.usage(now)).collect();
    estimate(&usages, from, now)
}

/// Somme du jour local qui ne baisse jamais (décision du 2026-12-11) : la
/// consommation est **accumulée sur l'horloge monotone** ; l'heure murale
/// ne sert qu'à reconnaître les bornes du jour local. Au démarrage et à
/// chaque nouveau jour local (heure murale passée au jour suivant), la
/// somme est recalculée depuis les enregistrements ([`daily_estimate`]).
/// Une heure murale qui recule ne change rien : jamais de retour à un jour
/// précédent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DailyMeter {
    day_start: UtcDateTime,
    acc: Estimate,
    last: MonoInstant,
}

impl DailyMeter {
    /// Somme du jour de `now` d'après les enregistrements.
    #[must_use]
    pub fn start(
        records: &[RuntimeRecord],
        now: UtcDateTime,
        mono: MonoInstant,
        offset: UtcOffset,
    ) -> Self {
        Self {
            day_start: local_day(now, offset).0,
            acc: daily_estimate(records, now, offset),
            last: mono,
        }
    }

    /// Ajoute la consommation des runtimes facturés `billed` (taux,
    /// minimum) depuis le dernier appel, mesurée sur l'horloge monotone.
    /// Si `now` est dans un jour local postérieur, la somme est rattachée
    /// au nouveau jour (recalcul depuis `records`).
    pub fn advance(
        &mut self,
        billed: &[(Option<CuRate>, bool)],
        records: &[RuntimeRecord],
        now: UtcDateTime,
        mono: MonoInstant,
        offset: UtcOffset,
    ) {
        let elapsed = mono.saturating_duration_since(self.last);
        self.last = self.last.max(mono);
        let (start, _) = local_day(now, offset);
        if start > self.day_start {
            self.day_start = start;
            self.acc = daily_estimate(records, now, offset);
            return;
        }
        let mut unknown = 0u32;
        for (rate, minimum) in billed {
            match rate {
                Some(r) => self.acc.known_cu += estimated_cu(*r, elapsed),
                None => unknown = unknown.saturating_add(1),
            }
            self.acc.minimum |= *minimum;
        }
        // Une part inconnue du jour le reste jusqu'au jour suivant.
        self.acc.unknown_rate_runtimes = self.acc.unknown_rate_runtimes.max(unknown);
    }

    /// Ajoute une période facturée découverte après coup (runtime `lost`
    /// qui réapparaît : il a tourné pendant `elapsed`).
    pub fn add_elapsed(&mut self, rate: Option<CuRate>, elapsed: Duration, minimum: bool) {
        match rate {
            Some(r) => self.acc.known_cu += estimated_cu(r, elapsed),
            None => {
                self.acc.unknown_rate_runtimes = self.acc.unknown_rate_runtimes.max(1);
            }
        }
        self.acc.minimum |= minimum;
    }

    /// Somme courante.
    #[must_use]
    pub fn estimate(&self) -> Estimate {
        self.acc
    }
}

/// Vrai si l'arrêt préventif doit commencer (EXF-CST-018) : échéance connue
/// et `now` à moins de 30 min d'elle (ou au-delà).
#[must_use]
pub fn preventive_stop_due(expiry: RefreshExpiry, now: UtcDateTime) -> bool {
    match expiry {
        RefreshExpiry::Known { at, .. } => now + PREVENTIVE_STOP_LEAD >= at,
        RefreshExpiry::Unknown => false,
    }
}

/// Contexte d'une demande de création (06 §2, étape 1).
#[derive(Debug, Clone)]
pub struct CreateContext<'a> {
    /// Connecté avec le scope `full`.
    pub connected_full: bool,
    /// Type demandé.
    pub key: &'a RuntimeSpecKey,
    /// `eligible` lu chez Colab pour ce type.
    pub eligible: bool,
    /// Taux applicable, `None` si inconnu.
    pub rate: Option<CuRate>,
    /// Accélérateurs « chers » (`guards.expensive_accelerators`).
    pub expensive_accelerators: &'a [String],
    /// Runtimes `app` actifs, créations en cours comprises.
    pub active_app_runtimes: u32,
    /// `runtimes.max_app_runtimes`.
    pub max_app_runtimes: u32,
    /// Somme estimée du jour local.
    pub daily: Estimate,
    /// `guards.daily_cap_cu`.
    pub daily_cap_cu: f64,
    /// Échéance du jeton de rafraîchissement.
    pub refresh_expiry: RefreshExpiry,
    /// Heure murale.
    pub now: UtcDateTime,
    /// Créations lancées par cette installation dans la fenêtre des
    /// créations rapprochées (EXF-RTM-011).
    pub recent_creations: u32,
    /// `runtimes.burst_max_creations` (EXF-RTM-011).
    pub burst_limit: u32,
}

/// Refus d'une création, **avant** tout appel `create`.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CreateRefusal {
    /// Pas connecté, ou connecté en lecture seule.
    #[error("création impossible : connexion avec le scope « full » requise")]
    NotConnectedFull,
    /// Type non éligible pour ce compte.
    #[error("type non éligible pour ce compte")]
    NotEligible,
    /// Nombre maximal de runtimes simultanés atteint (`MAX_RUNTIMES`,
    /// EXF-RTM-007).
    #[error("nombre maximal de runtimes simultanés atteint ({active}/{limit})")]
    MaxRuntimes {
        /// Runtimes `app` actifs.
        active: u32,
        /// Limite configurée.
        limit: u32,
    },
    /// Plafond journalier atteint (EXF-CST-013).
    #[error("plafond journalier atteint ({used:.2} CU estimés sur {cap:.2})")]
    DailyCapReached {
        /// Somme estimée du jour (partielle si des taux sont inconnus).
        used: f64,
        /// Plafond.
        cap: f64,
    },
}

/// Confirmations natives exigées avant la création (ENF-SEC-008).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CreatePlan {
    /// Type cher (EXF-RTM-005).
    pub confirm_expensive: bool,
    /// Taux inconnu (EXF-CST-002).
    pub confirm_unknown_rate: bool,
    /// Échéance de l'autorisation avant la fin estimée (EXF-CST-019).
    pub confirm_expiry: Option<UtcDateTime>,
    /// Créations rapprochées : nombre de créations dans la fenêtre, si la
    /// limite est atteinte (EXF-RTM-011 ; avertissement et confirmation,
    /// jamais un refus).
    pub confirm_burst: Option<u32>,
}

/// Vérifications de 06 §2 (étape 1), EXF-RTM-007, EXF-CST-013,
/// EXF-CST-019 et EXF-RTM-011, dans cet ordre.
///
/// # Errors
/// [`CreateRefusal`] : la création ne doit pas être tentée.
pub fn admit_create(ctx: &CreateContext<'_>) -> Result<CreatePlan, CreateRefusal> {
    if !ctx.connected_full {
        return Err(CreateRefusal::NotConnectedFull);
    }
    if !ctx.eligible {
        return Err(CreateRefusal::NotEligible);
    }
    if ctx.active_app_runtimes >= ctx.max_app_runtimes {
        return Err(CreateRefusal::MaxRuntimes {
            active: ctx.active_app_runtimes,
            limit: ctx.max_app_runtimes,
        });
    }
    if cap_level(ctx.daily.known_cu, ctx.daily_cap_cu) == CapLevel::Reached {
        return Err(CreateRefusal::DailyCapReached {
            used: ctx.daily.known_cu,
            cap: ctx.daily_cap_cu,
        });
    }
    let confirm_expiry = match ctx.refresh_expiry {
        RefreshExpiry::Known { at, .. } if ctx.now + CREATE_EXPIRY_HORIZON > at => Some(at),
        _ => None,
    };
    Ok(CreatePlan {
        confirm_expensive: ctx
            .expensive_accelerators
            .iter()
            .any(|a| a == &ctx.key.accelerator),
        confirm_unknown_rate: ctx.rate.is_none(),
        confirm_expiry,
        confirm_burst: (ctx.recent_creations >= ctx.burst_limit).then_some(ctx.recent_creations),
    })
}
