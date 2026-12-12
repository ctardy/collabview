//! Pilotage branché sur une **vraie** base SQLite temporaire
//! (`collabview-store`) : scénarios d'argent au redémarrage. Ces tests sont
//! ici parce que `collabview-app` est la racine de composition, seule à
//! pouvoir réunir `collabview-engine` et `collabview-store` (ENF-ARC-003).
//!
//! « Processus tué » : le pilotage est abandonné sans arrêt propre (aucune
//! écriture de fin) ; la base est ensuite fermée puis rouverte. Seul ce qui
//! a été validé en base survit, comme après un arrêt brutal.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use collabview_core::colab::{RuntimeSpec, RuntimeSpecKey, Shape, Variant};
use collabview_core::expiry::RefreshExpiry;
use collabview_core::guard::GuardEventKind;
use collabview_core::ports::Clock;
use collabview_core::repo::{RuntimeRepo, StoreError};
use collabview_core::runtime::StopReason;
use collabview_core::state::RuntimeState;
use collabview_core::{InstallationId, RuntimeId};
use collabview_engine::pilot::{
    AuthStatus, Notice, Pilot, PilotError, PilotPorts, PilotSettings, PilotSnapshot, StopOutcome,
};
use collabview_engine::supervisor::Supervisor;
use collabview_store::Storage;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::pilot::{ColabCall, CreateScript, MemColab, MemSessions, ScriptedConfirm};
use time::UtcOffset;

const BURST_KEY: &str = "confirm.runtime_create_burst";

fn t4() -> RuntimeSpecKey {
    RuntimeSpecKey {
        variant: Variant::Gpu,
        accelerator: "T4".to_owned(),
        shape: Shape::Standard,
    }
}

fn settings() -> PilotSettings {
    PilotSettings {
        installation: InstallationId::parse("abcd1234").unwrap(),
        max_app_runtimes: 1,
        creation_timeout: Duration::from_secs(15 * 60),
        startup_timeout: Duration::from_secs(10 * 60),
        idle_timeout: Duration::from_secs(30 * 60),
        session_cap_cu: 10.0,
        daily_cap_cu: 30.0,
        expensive_accelerators: vec!["A100".into()],
        rates: BTreeMap::from([("T4".to_owned(), 1.24)]),
        burst_max_creations: 3,
        burst_window: Duration::from_secs(10 * 60),
        local_offset: UtcOffset::UTC,
    }
}

/// Une « exécution » de l'application : base ouverte, pilotage relu.
struct Host {
    pilot: Pilot,
    sup: Supervisor,
    colab: MemColab,
    confirm: ScriptedConfirm,
    store: Arc<Storage>,
}

async fn open_store(dir: &Path, clock: &SimClock) -> Arc<Storage> {
    let c: Arc<dyn Clock> = Arc::new(clock.clone());
    let d = dir.to_owned();
    let (store, _) = tokio::task::spawn_blocking(move || Storage::open(&d, c))
        .await
        .unwrap()
        .unwrap();
    Arc::new(store)
}

async fn close_store(store: Arc<Storage>) {
    let s = Arc::try_unwrap(store).unwrap_or_else(|_| panic!("base encore tenue"));
    tokio::task::spawn_blocking(move || s.close())
        .await
        .unwrap()
        .unwrap();
}

fn ports(
    store: &Arc<Storage>,
    clock: &SimClock,
    colab: &MemColab,
    confirm: &ScriptedConfirm,
) -> PilotPorts {
    PilotPorts {
        colab: Arc::new(colab.clone()),
        sessions: Arc::new(MemSessions::new()),
        skew: Arc::new(collabview_core::expiry::ClockSkewCell::new()),
        confirm: Arc::new(confirm.clone()),
        clock: Arc::new(clock.clone()),
        runtimes: store.clone(),
        guard_events: store.clone(),
        writes: store.clone(),
        app_state: store.clone(),
    }
}

impl Host {
    async fn start(dir: &Path, clock: &SimClock, colab: MemColab) -> Self {
        let store = open_store(dir, clock).await;
        let confirm = ScriptedConfirm::always(true);
        confirm.answer_for("confirm.runtime_reuse", false);
        let ports = ports(&store, clock, &colab, &confirm);
        let start = Pilot::load(&ports, &settings()).await.unwrap();
        let mut sup = Supervisor::new();
        let pilot = Pilot::start(&mut sup, ports, settings(), start);
        pilot
            .set_auth(AuthStatus::Connected {
                full: true,
                expiry: RefreshExpiry::Unknown,
            })
            .unwrap();
        Self {
            pilot,
            sup,
            colab,
            confirm,
            store,
        }
    }

    /// Processus tué : pilotage abandonné sans arrêt propre ; la base est
    /// fermée quand plus rien ne la tient (seules les transactions validées
    /// subsistent, comme après un arrêt brutal).
    async fn kill(self) -> MemColab {
        let Self {
            pilot,
            sup,
            colab,
            store,
            ..
        } = self;
        drop(sup);
        for _ in 0..500 {
            if pilot.tick().await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        drop(pilot);
        let mut store = store;
        for _ in 0..500 {
            match Arc::try_unwrap(store) {
                Ok(s) => {
                    tokio::task::spawn_blocking(move || s.close())
                        .await
                        .unwrap()
                        .unwrap();
                    return colab;
                }
                Err(again) => {
                    store = again;
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
        panic!("base toujours tenue après l'abandon du pilotage");
    }

    async fn until(&self, what: &str, pred: impl Fn(&PilotSnapshot) -> bool) -> PilotSnapshot {
        match self.pilot.wait_for(Duration::from_secs(10), pred).await {
            Ok(s) => s,
            Err(s) => panic!("délai dépassé en attendant : {what}\n{s:#?}"),
        }
    }

    async fn ready(&self) -> RuntimeId {
        let id = self.pilot.create(t4()).await.unwrap();
        let i = id.clone();
        self.until("ready", move |s| {
            s.runtime(&i)
                .is_some_and(|r| r.record.state == RuntimeState::Ready)
        })
        .await;
        id
    }
}

fn colab() -> MemColab {
    MemColab::new(vec![RuntimeSpec {
        key: t4(),
        eligible: true,
    }])
}

async fn eventually(what: &str, f: impl Fn() -> bool) {
    for _ in 0..1000 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("délai dépassé en attendant : {what}");
}

// --- EXF-RTM-002 ---------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_002_crash_right_after_the_post_the_record_exists_and_reconciliation_resolves_it() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    h.colab.hold_waits();
    let id = h.pilot.create(t4()).await.unwrap();
    eventually("POST", || h.colab.create_calls() == 1).await;
    // Panne juste après l'appel (l'opération n'est pas encore lue).
    let colab = h.kill().await;
    colab.release_waits();

    clock.advance(Duration::from_secs(30));
    let h = Host::start(dir.path(), &clock, colab).await;
    let rec = RuntimeRepo::get(h.store.as_ref(), &id).await.unwrap();
    assert_eq!(rec.state, RuntimeState::Requested, "enregistrement absent");
    assert!(rec.request_id.is_some() && rec.requested_at.is_some());
    h.pilot.reconcile().await.unwrap();
    h.until("résolu puis ready", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| r.record.state == RuntimeState::Ready)
        }
    })
    .await;
    // Si la panne a précédé l'écriture de `operation_name`, la reprise
    // rejoue le MÊME POST (même requestId, même runtimeId : idempotent,
    // EXF-RTM-003 b) ; jamais un second runtime.
    let posts: Vec<(String, u128)> = h
        .colab
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            ColabCall::Create { id, request_id } => Some((id, request_id)),
            _ => None,
        })
        .collect();
    assert!(!posts.is_empty() && posts.len() <= 2, "{posts:?}");
    assert!(
        posts
            .iter()
            .all(|p| p.0 == id.as_str() && Some(p.1) == rec.request_id.map(|u| u.as_u128())),
        "POST différent : {posts:?}"
    );
    assert_eq!(h.colab.runtime_ids(), vec![id.as_str().to_owned()]);
    // L'état `ready` est écrit en fin du message qui l'a produit.
    h.pilot.tick().await.unwrap();
    let rec = RuntimeRepo::get(h.store.as_ref(), &id).await.unwrap();
    assert_eq!(rec.state, RuntimeState::Ready);
    h.kill().await;
}

// --- Argent : tué entre l'écriture et le POST → aucun doublon -----------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killed_between_the_write_and_the_post_no_duplicate_at_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    h.colab.hold_creates();
    let id = h.pilot.create(t4()).await.unwrap();
    eventually("POST au point d'arrêt", || h.colab.creates_reached() == 1).await;
    let colab = h.kill().await;
    colab.release_creates();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(colab.create_calls(), 0, "le POST tué est arrivé");

    clock.advance(Duration::from_secs(30));
    let h = Host::start(dir.path(), &clock, colab).await;
    h.pilot.reconcile().await.unwrap();
    h.until("rejeu puis ready", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| r.record.state == RuntimeState::Ready)
        }
    })
    .await;
    h.pilot.reconcile().await.unwrap();
    assert_eq!(h.colab.create_calls(), 1);
    assert_eq!(h.colab.runtime_ids(), vec![id.as_str().to_owned()]);
    h.kill().await;
}

// --- Argent : fermeture au-delà du budget → suppression à la reprise ----------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_beyond_the_budget_during_creation_deletes_at_restart_without_replay() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    h.colab.hold_waits();
    let id = h.pilot.create(t4()).await.unwrap();
    h.until("opération connue", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| r.record.operation_name.is_some())
        }
    })
    .await;
    let report = h
        .pilot
        .stop_all_for_exit(Duration::from_millis(300))
        .await
        .unwrap();
    assert_eq!(report.results, vec![(id.clone(), StopOutcome::TimedOut)]);
    // Validé en base AVANT la réponse : relu tout de suite.
    let rec = RuntimeRepo::get(h.store.as_ref(), &id).await.unwrap();
    assert_eq!(rec.stop_reason, Some(StopReason::AppExit));
    assert!(rec.operation_name.is_some());
    let colab = h.kill().await;
    // Colab a fini de créer pendant que l'application était fermée.
    colab.release_waits();
    colab.add_runtime(id.as_str(), t4());

    clock.advance(Duration::from_secs(60));
    let h = Host::start(dir.path(), &clock, colab).await;
    for _ in 0..3 {
        h.pilot.reconcile().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    eventually("delete à la reprise", || {
        !h.colab.delete_calls().is_empty()
    })
    .await;
    // Un `delete` redondant (allowMissing) est sans risque ; aucune machine
    // ne doit rester.
    assert!(
        h.colab.delete_calls().iter().all(|d| d == id.as_str()),
        "{:?}",
        h.colab.delete_calls()
    );
    assert!(h.colab.runtime_ids().is_empty(), "machine orpheline");
    assert_eq!(h.colab.create_calls(), 1, "rejeu de création");
    h.kill().await;
}

// --- Argent : écriture en échec → aucune action distante ---------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locked_base_means_no_post_and_no_delete_with_an_explicit_error() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    let id = h.ready().await;
    // Un autre processus tient la base au-delà de busy_timeout (5 s).
    let raw = rusqlite::Connection::open(dir.path().join(collabview_store::MAIN_FILE)).unwrap();
    raw.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let err = h.pilot.stop(&id).await.unwrap_err();
    assert_eq!(err, PilotError::Store(StoreError::Locked));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        h.colab.delete_calls().is_empty(),
        "delete sans trace en base"
    );
    assert!(h.pilot.snapshot().store_error.is_some());
    raw.execute_batch("COMMIT").unwrap();
    drop(raw);
    // L'arrêt est écrit dès que la base est libre ; le delete reprend par
    // la réconciliation (stopping depuis plus de 2 min).
    h.pilot.tick().await.unwrap();
    let rec = RuntimeRepo::get(h.store.as_ref(), &id).await.unwrap();
    assert_eq!(
        (rec.state, rec.stop_reason),
        (RuntimeState::Stopping, Some(StopReason::User))
    );
    clock.advance(Duration::from_secs(121));
    h.pilot.reconcile().await.unwrap();
    eventually("delete repris", || h.colab.delete_calls().len() == 1).await;

    // Création : base tenue → aucun POST.
    let raw = rusqlite::Connection::open(dir.path().join(collabview_store::MAIN_FILE)).unwrap();
    raw.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let creates = h.colab.create_calls();
    let err = h.pilot.create(t4()).await.unwrap_err();
    assert_eq!(err, PilotError::Store(StoreError::Locked));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.colab.create_calls(), creates, "POST sans trace en base");
    raw.execute_batch("COMMIT").unwrap();
    drop(raw);
    h.kill().await;
}

// --- Exception d'urgence (décision du 2026-12-12, 06 §2) ----------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locked_base_emergency_stop_deletes_then_restart_classifies_without_recreation() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    let id = h.ready().await;
    let raw = rusqlite::Connection::open(dir.path().join(collabview_store::MAIN_FILE)).unwrap();
    raw.execute_batch("BEGIN EXCLUSIVE").unwrap();
    // Borne : sans suppression, l'arrêt d'urgence ne répondrait jamais.
    let report = tokio::time::timeout(Duration::from_secs(30), h.pilot.emergency_stop())
        .await
        .expect("arrêt d'urgence sans réponse : aucune suppression lancée")
        .unwrap();
    assert_eq!(report.store_error, Some(StoreError::Locked), "{report:?}");
    eventually("delete d'urgence", || {
        h.colab.delete_calls() == vec![id.as_str().to_owned()]
    })
    .await;
    assert!(h.colab.runtime_ids().is_empty());
    assert!(h.pilot.snapshot().store_error.is_some());
    // Arrêt brutal avant que la base ne se libère : la ligne est restée
    // `ready`, sans `stop_reason`.
    let colab = h.kill().await;
    raw.execute_batch("COMMIT").unwrap();
    drop(raw);

    clock.advance(Duration::from_secs(60));
    let h = Host::start(dir.path(), &clock, colab).await;
    let rec = RuntimeRepo::get(h.store.as_ref(), &id).await.unwrap();
    assert_eq!((rec.state, rec.stop_reason), (RuntimeState::Ready, None));
    h.pilot.reconcile().await.unwrap();
    h.pilot.reconcile().await.unwrap();
    h.pilot.tick().await.unwrap();
    // Absent de Colab sans `delete` connu : `lost` / `external` (06 §5),
    // non actif, jamais recréé.
    let rec = RuntimeRepo::get(h.store.as_ref(), &id).await.unwrap();
    assert_eq!(
        (rec.state, rec.stop_reason),
        (RuntimeState::Lost, Some(StopReason::External))
    );
    assert!(rec.stopped_at.is_some());
    assert!(!rec.is_active());
    assert_eq!(h.colab.create_calls(), 1, "recréation après la reprise");
    assert!(h.colab.runtime_ids().is_empty());
    h.kill().await;
}

// --- EXF-RTM-011 : créations d'avant un redémarrage, `failed` compris ---------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_011_failed_creations_before_a_restart_count_by_requested_at() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    for _ in 0..3 {
        h.colab.script_create(CreateScript::Refuse {
            reason: "NO_RUNTIMES".to_owned(),
        });
        let id = h.pilot.create(t4()).await.unwrap();
        h.until("failed", {
            let id = id.clone();
            move |s| {
                s.runtime(&id)
                    .is_some_and(|r| r.record.state == RuntimeState::Failed)
            }
        })
        .await;
        clock.advance(Duration::from_secs(60));
    }
    assert!(h.confirm.asked().iter().all(|r| r.message_key != BURST_KEY));
    let colab = h.kill().await;

    let h = Host::start(dir.path(), &clock, colab).await;
    h.pilot.create(t4()).await.unwrap();
    assert!(
        h.confirm.asked().iter().any(|r| r.message_key == BURST_KEY),
        "créations d'avant le redémarrage non comptées : {:?}",
        h.confirm.asked()
    );
    h.kill().await;
}

// --- ENF-CNC-003 (stop_failed relu au redémarrage, base réelle) --------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_stop_failed_event_is_read_back_from_sqlite_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    let id = h.ready().await;
    h.colab.hang_deletes(Duration::from_secs(3600));
    let report = h
        .pilot
        .stop_all_for_exit(Duration::from_millis(300))
        .await
        .unwrap();
    assert_eq!(report.results, vec![(id.clone(), StopOutcome::TimedOut)]);
    h.pilot.record_exit().await.unwrap();
    let colab = h.kill().await;

    let h = Host::start(dir.path(), &clock, colab).await;
    h.pilot.tick().await.unwrap();
    let s = h.pilot.snapshot();
    let ev = s.events_of(GuardEventKind::StopFailed);
    assert_eq!(ev.len(), 1, "{:?}", s.events);
    assert_eq!(ev[0].runtime_id.as_ref(), Some(&id));
    // Le runtime relu est `stopping` : nouveau delete dès la première
    // réconciliation (aucun delete n'est en vol après un redémarrage).
    assert_eq!(s.runtime(&id).unwrap().record.state, RuntimeState::Stopping);
    h.kill().await;
}

// --- EXF-RTM-031 (partiel : l'affichage reste à l'écran) ---------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_031_closed_at_in_sqlite_gives_the_closure_cost_at_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    let id = h.ready().await;
    h.pilot.record_exit().await.unwrap();
    let colab = h.kill().await;

    clock.advance(Duration::from_secs(3 * 3600));
    let h = Host::start(dir.path(), &clock, colab).await;
    h.pilot.reconcile().await.unwrap();
    let cost = h
        .pilot
        .snapshot()
        .notices
        .iter()
        .find_map(|n| match n {
            Notice::ClosureCost {
                id: i,
                duration,
                cu,
            } if i == &id => Some((*duration, *cu)),
            _ => None,
        })
        .expect("coût de fermeture");
    assert_eq!(cost.0, Duration::from_secs(3 * 3600));
    assert!((cost.1.unwrap() - 3.0 * 1.24).abs() < 1e-9);
    let colab = h.kill().await;
    // Lue une seule fois : un arrêt brutal suivant ne la réutilise pas.
    let h = Host::start(dir.path(), &clock, colab).await;
    h.pilot.reconcile().await.unwrap();
    assert!(
        !h.pilot
            .snapshot()
            .notices
            .iter()
            .any(|n| matches!(n, Notice::ClosureCost { .. })),
        "heure de fermeture réutilisée"
    );
    h.kill().await;
}

// --- Réfuteur : écriture partielle d'un message ------------------------------------

/// Un message écrit la ligne (`stopping`, `idle`) puis échoue sur son
/// `GuardEvent` ; arrêt brutal avant le message suivant. 06 §2 : « un arrêt
/// est toujours enregistré avec son motif et un `GuardEvent` ». Sans
/// transaction par message, la base garde un arrêt sans son événement, et
/// la reprise supprime le runtime sans jamais l'écrire.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_partial_message_write_never_leaves_a_stop_without_its_guard_event() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    let id = h.ready().await;
    let raw = rusqlite::Connection::open(dir.path().join(collabview_store::MAIN_FILE)).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER refuse_event BEFORE INSERT ON guard_event
         BEGIN SELECT RAISE(ABORT, 'refus'); END;",
    )
    .unwrap();
    for _ in 0..70 {
        clock.advance(Duration::from_secs(30));
        let r = h.pilot.tick().await;
        assert!(matches!(r, Ok(()) | Err(PilotError::Store(_))), "{r:?}");
    }
    assert!(h.colab.delete_calls().is_empty(), "delete sans trace");
    let colab = h.kill().await;
    raw.execute_batch("DROP TRIGGER refuse_event").unwrap();
    drop(raw);

    let h = Host::start(dir.path(), &clock, colab).await;
    let rec = RuntimeRepo::get(h.store.as_ref(), &id).await.unwrap();
    let events = collabview_core::repo::GuardEventRepo::recent(h.store.as_ref(), 512)
        .await
        .unwrap();
    let has_event = events
        .iter()
        .any(|e| e.kind == GuardEventKind::IdleStop && e.runtime_id.as_ref() == Some(&id));
    assert!(
        rec.stop_reason != Some(StopReason::Idle) || has_event,
        "base incohérente : {:?}/{:?} sans GuardEvent idle_stop",
        rec.state,
        rec.stop_reason
    );
    h.kill().await;
}

// --- Cas limite : `closed_at` et démarrage en échec (décision du 2026-12-12) ---

/// `take_closed_at` est lu en dernier par `Pilot::load` : une relecture en
/// échec avant lui (ligne illisible) laisse l'heure de fermeture intacte ;
/// le démarrage suivant la retrouve.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closed_at_survives_a_load_that_fails_before_reading_it() {
    let dir = tempfile::tempdir().unwrap();
    let clock = SimClock::new(test_epoch());
    let h = Host::start(dir.path(), &clock, colab()).await;
    let id = h.ready().await;
    h.pilot.record_exit().await.unwrap();
    let colab = h.kill().await;
    let raw = rusqlite::Connection::open(dir.path().join(collabview_store::MAIN_FILE)).unwrap();
    let good: String = raw
        .query_row(
            "SELECT request_id FROM runtime_session WHERE id = ?1",
            [id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    raw.execute(
        "UPDATE runtime_session SET request_id = 'illisible' WHERE id = ?1",
        [id.as_str()],
    )
    .unwrap();

    clock.advance(Duration::from_secs(3600));
    let store = open_store(dir.path(), &clock).await;
    let confirm = ScriptedConfirm::always(true);
    let err = Pilot::load(&ports(&store, &clock, &colab, &confirm), &settings())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            PilotError::Store(StoreError::InvalidStoredValue { .. })
        ),
        "{err:?}"
    );
    close_store(store).await;
    raw.execute(
        "UPDATE runtime_session SET request_id = ?1 WHERE id = ?2",
        [good.as_str(), id.as_str()],
    )
    .unwrap();
    drop(raw);

    let h = Host::start(dir.path(), &clock, colab).await;
    h.pilot.reconcile().await.unwrap();
    assert!(
        h.pilot
            .snapshot()
            .notices
            .iter()
            .any(|n| matches!(n, Notice::ClosureCost { id: i, .. } if i == &id)),
        "heure de fermeture perdue par un démarrage en échec"
    );
    h.kill().await;
}
