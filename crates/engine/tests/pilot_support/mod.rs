//! Banc commun des tests du pilotage (jalon 3) : faux Colab en mémoire,
//! sessions Jupyter et confirmation simulées, horloge simulée.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use collabview_core::clock::{MonoInstant, UtcDateTime};
use collabview_core::colab::{RuntimeSpec, RuntimeSpecKey, Shape, Variant};
use collabview_core::expiry::RefreshExpiry;
use collabview_core::ports::Clock;
use collabview_core::{InstallationId, RuntimeId};
use collabview_engine::pilot::{
    AuthStatus, Pilot, PilotPorts, PilotSettings, PilotSnapshot, PilotStart, RuntimeStatus,
};
use collabview_engine::supervisor::Supervisor;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::pilot::{MemColab, MemPilotStore, MemSessions, ScriptedConfirm};
use time::UtcOffset;

pub const INSTALLATION: &str = "abcd1234";

/// Clé de la proposition de réutilisation (EXF-RTM-006).
pub const REUSE_KEY: &str = "confirm.runtime_reuse";
/// Clé de la confirmation des créations rapprochées (EXF-RTM-011).
pub const BURST_KEY: &str = "confirm.runtime_create_burst";

pub fn key(variant: Variant, acc: &str) -> RuntimeSpecKey {
    RuntimeSpecKey {
        variant,
        accelerator: acc.to_owned(),
        shape: Shape::Standard,
    }
}

pub fn t4() -> RuntimeSpecKey {
    key(Variant::Gpu, "T4")
}
pub fn a100() -> RuntimeSpecKey {
    key(Variant::Gpu, "A100")
}
pub fn h100() -> RuntimeSpecKey {
    key(Variant::Gpu, "H100")
}
pub fn tpu() -> RuntimeSpecKey {
    key(Variant::Tpu, "V5E1")
}

pub fn specs() -> Vec<RuntimeSpec> {
    vec![
        RuntimeSpec {
            key: t4(),
            eligible: true,
        },
        RuntimeSpec {
            key: a100(),
            eligible: true,
        },
        RuntimeSpec {
            key: h100(),
            eligible: false,
        },
        RuntimeSpec {
            key: tpu(),
            eligible: true,
        },
    ]
}

pub fn settings() -> PilotSettings {
    PilotSettings {
        installation: InstallationId::parse(INSTALLATION).unwrap(),
        max_app_runtimes: 1,
        creation_timeout: Duration::from_secs(15 * 60),
        startup_timeout: Duration::from_secs(10 * 60),
        idle_timeout: Duration::from_secs(30 * 60),
        session_cap_cu: 10.0,
        daily_cap_cu: 30.0,
        expensive_accelerators: vec!["A100".into(), "G4".into(), "H100".into()],
        rates: BTreeMap::from([
            ("NONE".to_owned(), 0.08),
            ("T4".to_owned(), 1.24),
            ("A100".to_owned(), 8.16),
        ]),
        burst_max_creations: 3,
        burst_window: Duration::from_secs(10 * 60),
        local_offset: UtcOffset::UTC,
    }
}

pub fn rid(s: &str) -> RuntimeId {
    RuntimeId::parse(s).unwrap()
}

/// Horloge qui suit le temps de tokio (suspendu dans les tests
/// `start_paused`) : les délais de 10 et 15 min passent sans attente
/// réelle, et l'horloge du port avance avec les `sleep` du moteur.
#[derive(Debug, Clone)]
pub struct TokioClock {
    origin: tokio::time::Instant,
    wall: UtcDateTime,
    jump: Arc<Mutex<time::Duration>>,
}

impl TokioClock {
    pub fn new() -> Self {
        Self {
            origin: tokio::time::Instant::now(),
            wall: test_epoch(),
            jump: Arc::new(Mutex::new(time::Duration::ZERO)),
        }
    }
}

impl Clock for TokioClock {
    fn now(&self) -> UtcDateTime {
        self.wall
            + self.origin.elapsed()
            + *self.jump.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn monotonic(&self) -> MonoInstant {
        MonoInstant::from_origin(self.origin.elapsed())
    }
}

pub struct Bench {
    pub pilot: Pilot,
    pub colab: MemColab,
    pub sessions: MemSessions,
    pub confirm: ScriptedConfirm,
    pub store: MemPilotStore,
    pub sup: Supervisor,
}

impl Bench {
    /// Démarre sur des données de démarrage fournies (posées aussi dans la
    /// base en mémoire, comme si elles y avaient été lues).
    pub fn start(clock: Arc<dyn Clock>, settings: PilotSettings, start: PilotStart) -> Self {
        let store = MemPilotStore::new();
        for r in &start.records {
            store.put_runtime(r.clone());
        }
        Self::with(clock, settings, start, MemColab::new(specs()), store)
    }

    /// Redémarrage : relit la base `store` (`Pilot::load`) et retrouve le
    /// même Colab.
    pub async fn restart(
        clock: Arc<dyn Clock>,
        settings: PilotSettings,
        colab: MemColab,
        store: MemPilotStore,
    ) -> Self {
        let ports = Self::ports(
            clock.clone(),
            &colab,
            &MemSessions::new(),
            &ScriptedConfirm::always(true),
            &store,
        );
        let start = Pilot::load(&ports, &settings).await.unwrap();
        Self::with(clock, settings, start, colab, store)
    }

    /// Redémarrage sur une base en lecture seule (`Pilot::load_read_only`,
    /// décision du 2026-12-12) : `store` lui-même reste inscriptible, pour
    /// prouver que la garde du pilotage suffit.
    #[allow(dead_code)] // utilisé par une partie des binaires de test
    pub async fn restart_read_only(
        clock: Arc<dyn Clock>,
        settings: PilotSettings,
        colab: MemColab,
        store: MemPilotStore,
    ) -> Self {
        let ports = Self::ports(
            clock.clone(),
            &colab,
            &MemSessions::new(),
            &ScriptedConfirm::always(true),
            &store,
        );
        let start = Pilot::load_read_only(
            &ports,
            &settings,
            collabview_core::repo::StoreError::ReadOnly {
                file: "collabview.sqlite3",
            },
        )
        .await
        .unwrap();
        Self::with(clock, settings, start, colab, store)
    }

    /// Relecture de `store` au démarrage (`Pilot::load`), sans démarrer.
    pub async fn load(
        clock: Arc<dyn Clock>,
        settings: &PilotSettings,
        store: &MemPilotStore,
    ) -> PilotStart {
        let ports = Self::ports(
            clock,
            &MemColab::new(specs()),
            &MemSessions::new(),
            &ScriptedConfirm::always(true),
            store,
        );
        Pilot::load(&ports, settings).await.unwrap()
    }

    fn ports(
        clock: Arc<dyn Clock>,
        colab: &MemColab,
        sessions: &MemSessions,
        confirm: &ScriptedConfirm,
        store: &MemPilotStore,
    ) -> PilotPorts {
        PilotPorts {
            colab: Arc::new(colab.clone()),
            sessions: Arc::new(sessions.clone()),
            skew: Arc::new(collabview_core::expiry::ClockSkewCell::new()),
            confirm: Arc::new(confirm.clone()),
            clock,
            runtimes: Arc::new(store.clone()),
            guard_events: Arc::new(store.clone()),
            writes: Arc::new(store.clone()),
            app_state: Arc::new(store.clone()),
        }
    }

    fn with(
        clock: Arc<dyn Clock>,
        settings: PilotSettings,
        start: PilotStart,
        colab: MemColab,
        store: MemPilotStore,
    ) -> Self {
        let sessions = MemSessions::new();
        let confirm = ScriptedConfirm::always(true);
        // Par défaut, la proposition de réutilisation (EXF-RTM-006) est
        // déclinée : les tests qui ne la visent pas créent un runtime.
        confirm.answer_for(REUSE_KEY, false);
        store.observe(&colab);
        let mut sup = Supervisor::new();
        let pilot = Pilot::start(
            &mut sup,
            Self::ports(clock, &colab, &sessions, &confirm, &store),
            settings,
            start,
        );
        pilot
            .set_auth(AuthStatus::Connected {
                full: true,
                expiry: RefreshExpiry::Unknown,
            })
            .unwrap();
        Self {
            pilot,
            colab,
            sessions,
            confirm,
            store,
            sup,
        }
    }

    pub fn sim(settings: PilotSettings) -> (Self, SimClock) {
        let clock = SimClock::new(test_epoch());
        (
            Self::start(Arc::new(clock.clone()), settings, PilotStart::default()),
            clock,
        )
    }

    pub async fn until(&self, what: &str, pred: impl Fn(&PilotSnapshot) -> bool) -> PilotSnapshot {
        match self.pilot.wait_for(Duration::from_secs(10), pred).await {
            Ok(s) => s,
            Err(s) => panic!("délai dépassé en attendant : {what}\n{s:#?}"),
        }
    }

    pub async fn rt(&self, id: &RuntimeId) -> RuntimeStatus {
        // Laisse l'acteur traiter les messages en attente.
        self.pilot.tick().await.unwrap();
        self.pilot
            .snapshot()
            .runtime(id)
            .cloned()
            .expect("runtime connu")
    }

    /// Runtime dans l'instantané courant, sans passe des garde-fous (base
    /// en échec : la passe rendrait une erreur).
    pub fn rt_unchecked(&self, id: &RuntimeId) -> RuntimeStatus {
        self.pilot
            .snapshot()
            .runtime(id)
            .cloned()
            .expect("runtime connu")
    }

    /// Crée un runtime et attend `ready`.
    pub async fn ready(&self, k: collabview_core::colab::RuntimeSpecKey) -> RuntimeId {
        let id = self.pilot.create(k).await.unwrap();
        let id2 = id.clone();
        self.until("ready", move |s| {
            s.runtime(&id2)
                .is_some_and(|r| r.record.state == collabview_core::state::RuntimeState::Ready)
        })
        .await;
        id
    }

    /// Processus « tué » : tout est abandonné sans arrêt propre (aucune
    /// écriture de fin). Rend le Colab et la base, qui survivent. Attend que
    /// l'acteur ait disparu : ses tâches filles sont alors annulées et ne
    /// seront plus jamais exécutées.
    pub async fn kill(self) -> (MemColab, MemPilotStore) {
        let pilot = self.pilot.clone();
        let kept = (self.colab.clone(), self.store.clone());
        drop(self);
        for _ in 0..500 {
            if pilot.tick().await.is_err() {
                return kept;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("acteur toujours vivant après l'abandon");
    }

    pub async fn shutdown(self) {
        let report = self.sup.shutdown(Duration::from_secs(5)).await;
        assert!(report.aborted.is_empty(), "{report:?}");
    }
}

/// Avance l'horloge simulée par pas de `step` jusqu'à `total`, avec une
/// passe des garde-fous à chaque pas (période réelle : 30 s).
pub async fn advance_with_ticks(pilot: &Pilot, clock: &SimClock, total: Duration, step: Duration) {
    let mut done = Duration::ZERO;
    while done < total {
        let s = step.min(total - done);
        clock.advance(s);
        done += s;
        pilot.tick().await.unwrap();
    }
}
