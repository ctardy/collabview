//! Durées et horloges (EXF-DAT-007).
//!
//! Les durées en cours (comptes à rebours, inactivité, délais, coût pendant
//! la session) se mesurent sur l'horloge monotone du port `Clock`
//! (`collabview_core::clock::{Countdown, Stopwatch}`). L'heure murale ne sert
//! qu'à la persistance et au « jour local ». Après un redémarrage, l'instant
//! monotone d'origine n'existe plus : seule une durée recalculée depuis des
//! heures murales persistées passe par [`persisted_elapsed`].

use std::time::Duration;

use collabview_core::clock::{UtcDateTime, WallElapsed};

/// Durée de `earlier` à `later`, deux heures murales persistées. Une durée
/// négative (heure murale reculée) est ramenée à zéro avec un `WARN`
/// (EXF-DAT-007) ; `what` nomme la durée dans le journal.
#[must_use]
pub fn persisted_elapsed(what: &'static str, earlier: UtcDateTime, later: UtcDateTime) -> Duration {
    match WallElapsed::between(earlier, later) {
        WallElapsed::Elapsed(d) => d,
        WallElapsed::Negative(by) => {
            tracing::warn!(
                op = "persisted_elapsed",
                what,
                negative_ms = u64::try_from(by.as_millis()).unwrap_or(u64::MAX),
                "durée négative calculée depuis l'heure murale (horloge reculée) : ramenée à 0"
            );
            Duration::ZERO
        }
    }
}
