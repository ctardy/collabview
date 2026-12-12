//! Horloge réelle (port `Clock`, 02 §2, EXF-DAT-007) : implémentation de
//! production exigée par `ColabClient::new` et `AuthService::start`.

use std::time::Instant;

use collabview_core::clock::{MonoInstant, UtcDateTime};
use collabview_core::ports::Clock;

/// Heure murale du système et instant monotone mesuré depuis la création
/// de l'horloge (origine propre au processus).
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// Horloge dont l'origine monotone est l'instant présent.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> UtcDateTime {
        UtcDateTime::now()
    }

    fn monotonic(&self) -> MonoInstant {
        MonoInstant::from_origin(self.origin.elapsed())
    }
}
