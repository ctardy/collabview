//! Horloge simulée (port `Clock`, EXF-DAT-007, ENF-TST-003).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use collabview_core::clock::{MonoInstant, UtcDateTime};
use collabview_core::ports::Clock;

#[derive(Debug)]
struct State {
    wall: UtcDateTime,
    mono: Duration,
    /// Origine réelle si l'horloge suit aussi le temps réel.
    real_origin: Option<std::time::Instant>,
}

impl State {
    fn real_elapsed(&self) -> Duration {
        self.real_origin.map_or(Duration::ZERO, |o| o.elapsed())
    }
}

/// Horloge simulée : arrêtée ([`SimClock::new`], n'avance que par
/// [`SimClock::advance`]) ou qui suit le temps réel en plus des avances
/// ([`SimClock::following_real_time`]). Les clones partagent le même état.
#[derive(Debug, Clone)]
pub struct SimClock(Arc<Mutex<State>>);

impl SimClock {
    /// Horloge arrêtée à `start` ; l'instant monotone part de zéro.
    #[must_use]
    pub fn new(start: UtcDateTime) -> Self {
        Self(Arc::new(Mutex::new(State {
            wall: start,
            mono: Duration::ZERO,
            real_origin: None,
        })))
    }

    /// Horloge partie de `start` qui avance avec le temps réel, plus les
    /// avances de [`SimClock::advance`].
    #[must_use]
    pub fn following_real_time(start: UtcDateTime) -> Self {
        Self(Arc::new(Mutex::new(State {
            wall: start,
            mono: Duration::ZERO,
            real_origin: Some(std::time::Instant::now()),
        })))
    }

    /// Avance l'heure murale et l'instant monotone de `by`.
    pub fn advance(&self, by: Duration) {
        let mut s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        s.wall += by;
        s.mono += by;
    }

    /// Saut de l'heure murale seule (réglage de l'horloge du système,
    /// changement manuel) : `by` peut être négatif ; l'instant monotone ne
    /// bouge pas (EXF-DAT-007).
    pub fn jump_wall(&self, by: time::Duration) {
        let mut s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        s.wall += by;
    }
}

impl Clock for SimClock {
    fn now(&self) -> UtcDateTime {
        let s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        s.wall + s.real_elapsed()
    }

    fn monotonic(&self) -> MonoInstant {
        let s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        MonoInstant::from_origin(s.mono + s.real_elapsed())
    }
}
