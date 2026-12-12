//! Types du port `Clock` (02 §2, EXF-DAT-007).

use std::time::Duration;

/// Heure murale UTC : persistance et « jour local » (02 §2).
pub use time::UtcDateTime;

/// Instant monotone (durées en cours, EXF-DAT-007).
///
/// **Type minimal créé au lot 1a** : durée écoulée depuis une origine
/// propre à l'horloge (début du processus pour l'horloge réelle, zéro pour
/// l'horloge simulée). `std::time::Instant` ne se construit pas à la main,
/// ce qui empêcherait l'horloge simulée de `collabview-testkit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonoInstant(Duration);

impl MonoInstant {
    /// Instant situé `elapsed` après l'origine de l'horloge.
    #[must_use]
    pub fn from_origin(elapsed: Duration) -> Self {
        Self(elapsed)
    }

    /// Durée depuis l'origine de l'horloge.
    #[must_use]
    pub fn since_origin(self) -> Duration {
        self.0
    }

    /// Durée écoulée depuis `earlier` ; zéro si `earlier` est postérieur
    /// (deux instants de deux horloges différentes, erreur d'appel).
    #[must_use]
    pub fn saturating_duration_since(self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }
}

/// Compte à rebours mesuré sur l'horloge monotone (EXF-DAT-007) : un saut
/// de l'heure murale ne le modifie pas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Countdown {
    start: MonoInstant,
    total: Duration,
}

impl Countdown {
    /// Compte à rebours de `total` parti de `start` (`Clock::monotonic`).
    #[must_use]
    pub fn new(start: MonoInstant, total: Duration) -> Self {
        Self { start, total }
    }

    /// Durée restante à l'instant monotone `now` ; zéro une fois écoulé.
    #[must_use]
    pub fn remaining(&self, now: MonoInstant) -> Duration {
        self.total
            .saturating_sub(now.saturating_duration_since(self.start))
    }

    /// Vrai si le compte à rebours est écoulé à l'instant `now`.
    #[must_use]
    pub fn is_elapsed(&self, now: MonoInstant) -> bool {
        self.remaining(now).is_zero()
    }
}

/// Durée en cours depuis un instant monotone (inactivité, durée de
/// session ; EXF-DAT-007).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopwatch {
    start: MonoInstant,
}

impl Stopwatch {
    /// Chronomètre parti de `start` (`Clock::monotonic`).
    #[must_use]
    pub fn new(start: MonoInstant) -> Self {
        Self { start }
    }

    /// Durée écoulée à l'instant monotone `now` (jamais négative).
    #[must_use]
    pub fn elapsed(&self, now: MonoInstant) -> Duration {
        now.saturating_duration_since(self.start)
    }
}

/// Écart entre deux heures murales persistées (après redémarrage, quand
/// l'horloge monotone d'origine n'existe plus ; EXF-DAT-007).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallElapsed {
    /// `later` est postérieur ou égal à `earlier`.
    Elapsed(Duration),
    /// `later` est antérieur à `earlier` de cette durée (horloge murale
    /// reculée) : l'appelant ramène la durée à zéro et journalise un `WARN`
    /// (`collabview_engine::timing::persisted_elapsed`).
    Negative(Duration),
}

impl WallElapsed {
    /// Écart de `earlier` à `later`.
    #[must_use]
    pub fn between(earlier: UtcDateTime, later: UtcDateTime) -> Self {
        let diff = later - earlier;
        if diff.is_negative() {
            Self::Negative(diff.unsigned_abs())
        } else {
            Self::Elapsed(diff.unsigned_abs())
        }
    }
}
