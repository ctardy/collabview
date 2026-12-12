//! Limiteur des requêtes REST Colab (ENF-COL-005) : au plus
//! `max_in_flight` requêtes simultanées, et un seau à jetons de
//! `per_minute` jetons (remplissage continu) pour toutes les requêtes sauf
//! la création et les suppressions. Les requêtes au runtime (Jupyter) ne
//! passent jamais ici.
//!
//! File prioritaire (EXF-CST-020) : une suppression ne prend aucun jeton
//! et passe devant toute requête qui attend une place en vol ; la limite
//! de `max_in_flight` places reste commune (jamais dépassée).

use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use crate::config::RestLimits;

/// Nature d'une requête vis-à-vis du limiteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    /// Compte dans le débit local.
    Counted,
    /// Création de runtime : hors débit local, mais dans la concurrence.
    Creation,
    /// Suppression (EXF-CST-020) : hors débit local, et prioritaire pour
    /// la prochaine place en vol.
    Priority,
}

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

#[derive(Debug)]
struct Slots {
    free: usize,
    priority_waiting: usize,
}

#[derive(Debug)]
struct SlotState {
    slots: Mutex<Slots>,
    changed: Notify,
}

impl SlotState {
    fn lock(&self) -> std::sync::MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Place parmi les requêtes en vol, rendue à la libération.
#[derive(Debug)]
pub struct InFlightPermit {
    state: Arc<SlotState>,
}

impl Drop for InFlightPermit {
    fn drop(&mut self) {
        self.state.lock().free += 1;
        self.state.changed.notify_waiters();
    }
}

/// Inscription d'une suppression en attente ; retirée même si la demande
/// est abandonnée (sinon les autres requêtes attendraient pour rien).
struct PriorityWaiter<'a> {
    state: &'a SlotState,
}

impl Drop for PriorityWaiter<'_> {
    fn drop(&mut self) {
        self.state.lock().priority_waiting -= 1;
        self.state.changed.notify_waiters();
    }
}

/// Le limiteur ne peut plus délivrer de place : impossible par
/// construction, conservé pour signaler explicitement un invariant cassé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimiterClosed;

/// Limiteur partagé par les appels REST d'un client.
#[derive(Debug)]
pub struct RestLimiter {
    limits: RestLimits,
    slots: Arc<SlotState>,
    bucket: Mutex<Bucket>,
    consumed: AtomicU64,
}

impl RestLimiter {
    /// Limiteur au seau plein.
    #[must_use]
    pub fn new(limits: RestLimits) -> Self {
        Self {
            limits,
            slots: Arc::new(SlotState {
                slots: Mutex::new(Slots {
                    free: limits.max_in_flight.max(1),
                    priority_waiting: 0,
                }),
                changed: Notify::new(),
            }),
            bucket: Mutex::new(Bucket {
                tokens: f64::from(limits.per_minute),
                last: Instant::now(),
            }),
            consumed: AtomicU64::new(0),
        }
    }

    /// Jetons consommés depuis la création du limiteur.
    #[must_use]
    pub fn tokens_consumed(&self) -> u64 {
        self.consumed.load(Ordering::SeqCst)
    }

    /// Prend un jeton (requêtes comptées seulement), puis une place parmi
    /// les requêtes en vol ; une suppression en attente passe devant.
    ///
    /// # Errors
    /// [`LimiterClosed`] (impossible par construction).
    pub async fn acquire(&self, kind: LimitKind) -> Result<InFlightPermit, LimiterClosed> {
        if kind == LimitKind::Counted {
            while let Some(wait) = self.try_take() {
                tokio::time::sleep(wait).await;
            }
        }
        let priority = kind == LimitKind::Priority;
        let _waiter = priority.then(|| {
            self.slots.lock().priority_waiting += 1;
            PriorityWaiter { state: &self.slots }
        });
        loop {
            // Inscrit avant le test : aucune libération perdue entre les deux.
            let mut changed = pin!(self.slots.changed.notified());
            changed.as_mut().enable();
            {
                let mut s = self.slots.lock();
                if s.free > 0 && (priority || s.priority_waiting == 0) {
                    s.free -= 1;
                    return Ok(InFlightPermit {
                        state: self.slots.clone(),
                    });
                }
            }
            changed.await;
        }
    }

    /// Prend un jeton s'il y en a un ; sinon rend l'attente avant le suivant.
    /// Le verrou n'est jamais tenu à travers un `.await`.
    fn try_take(&self) -> Option<Duration> {
        let rate_per_sec = f64::from(self.limits.per_minute.max(1)) / 60.0;
        let capacity = f64::from(self.limits.per_minute.max(1));
        let mut b = self.bucket.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let elapsed = now.duration_since(b.last).as_secs_f64();
        b.tokens = (b.tokens + elapsed * rate_per_sec).min(capacity);
        b.last = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            self.consumed.fetch_add(1, Ordering::SeqCst);
            None
        } else {
            Some(Duration::from_secs_f64((1.0 - b.tokens) / rate_per_sec))
        }
    }
}
