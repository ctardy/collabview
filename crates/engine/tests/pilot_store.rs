//! Persistance du pilotage (branchement du 2026-12-12) sur la base en
//! mémoire `MemPilotStore` (ports `RuntimeRepo`, `GuardEventRepo`,
//! `AppStateRepo`) : écrit **avant** l'action distante ou la réponse,
//! écriture en échec → aucune action distante, relecture au redémarrage.
//! Les mêmes scénarios d'argent sur une vraie base SQLite temporaire sont
//! dans `crates/app/tests/pilot_sqlite.rs` (l'engine ne peut dépendre de
//! `collabview-store`, ENF-ARC-003).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::sync::Arc;
use std::time::Duration;

use collabview_core::colab::ColabError;
use collabview_core::guard::GuardEventKind;
use collabview_core::repo::StoreError;
use collabview_core::runtime::StopReason;
use collabview_core::state::RuntimeState;
use collabview_engine::pilot::{Notice, PilotError, StopOutcome};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::pilot::{ColabCall, StoreWrite};
use pilot_support::{Bench, TokioClock, advance_with_ticks, settings, t4};

fn disk_full() -> StoreError {
    StoreError::DiskFull
}

async fn eventually(what: &str, f: impl Fn() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("délai dépassé en attendant : {what}");
}

/// Nombre d'appels Colab reçus avant la première écriture validée qui
/// vérifie `pred`.
fn calls_before(b: &Bench, pred: impl Fn(&StoreWrite) -> bool) -> usize {
    b.store
        .writes()
        .into_iter()
        .find(|(w, _)| pred(w))
        .map(|(_, n)| n)
        .expect("écriture attendue")
}

// --- EXF-RTM-002 : `requested` validé avant le POST ----------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_002_requested_with_request_id_is_written_before_the_post() {
    let (b, _clock) = Bench::sim(settings());
    b.store.slow_writes(Some(Duration::from_millis(100)));
    let id = b.pilot.create(t4()).await.unwrap();
    eventually("POST", || b.colab.create_calls() == 1).await;
    let n = calls_before(
        &b,
        |w| matches!(w, StoreWrite::Runtime(r) if r.id == id && r.state == RuntimeState::Requested),
    );
    let before = &b.colab.calls()[..n];
    assert!(
        !before.iter().any(|c| matches!(c, ColabCall::Create { .. })),
        "POST avant l'écriture : {before:?}"
    );
    let first = b
        .store
        .writes()
        .into_iter()
        .find_map(|(w, _)| match w {
            StoreWrite::Runtime(r) if r.id == id => Some(r),
            _ => None,
        })
        .unwrap();
    assert!(first.request_id.is_some() && first.requested_at.is_some());
    // Le POST porte le requestId écrit.
    let posted = b
        .colab
        .calls()
        .into_iter()
        .find_map(|c| match c {
            ColabCall::Create { request_id, .. } => Some(request_id),
            _ => None,
        })
        .unwrap();
    assert_eq!(Some(posted), first.request_id.map(|u| u.as_u128()));
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_failure_on_requested_means_no_post_and_an_explicit_error() {
    let (b, _clock) = Bench::sim(settings());
    b.store.fail_writes(Some(disk_full()));
    let err = b.pilot.create(t4()).await.unwrap_err();
    assert_eq!(err, PilotError::Store(StoreError::DiskFull));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(b.colab.create_calls(), 0, "POST sans trace en base");
    let s = b.pilot.snapshot();
    assert!(s.runtimes.is_empty(), "runtime fantôme : {:?}", s.runtimes);
    assert!(s.store_error.is_some(), "erreur non publiée");
    // La place réservée est libérée : une nouvelle création passe.
    b.store.fail_writes(None);
    b.pilot.create(t4()).await.unwrap();
    eventually("POST", || b.colab.create_calls() == 1).await;
    b.pilot.tick().await.unwrap();
    assert!(b.pilot.snapshot().store_error.is_none(), "bandeau resté");
    b.shutdown().await;
}

// --- Arrêt : stop_reason et stopping avant le delete --------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_reason_and_stopping_are_written_before_the_delete() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    // Base lente : un delete lancé sans attendre l'écriture la devancerait.
    b.store.slow_writes(Some(Duration::from_millis(100)));
    b.pilot.stop(&id).await.unwrap();
    eventually("delete", || b.colab.delete_calls().len() == 1).await;
    let n = calls_before(&b, |w| {
        matches!(w, StoreWrite::Runtime(r) if r.id == id
            && r.state == RuntimeState::Stopping
            && r.stop_reason == Some(StopReason::User)
            && r.stopping_since.is_some())
    });
    assert!(
        !b.colab.calls()[..n]
            .iter()
            .any(|c| matches!(c, ColabCall::Delete(_))),
        "delete avant l'écriture"
    );
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_failure_on_stop_means_no_delete_then_reconciliation_resumes() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.store.fail_writes(Some(disk_full()));
    let err = b.pilot.stop(&id).await.unwrap_err();
    assert_eq!(err, PilotError::Store(StoreError::DiskFull));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        b.colab.delete_calls().is_empty(),
        "delete sans trace en base"
    );
    assert!(b.pilot.snapshot().store_error.is_some());
    // Base de nouveau inscriptible : l'arrêt est écrit, puis la
    // réconciliation relance le delete (06 §5, stopping depuis 2 min).
    b.store.fail_writes(None);
    b.pilot.tick().await.unwrap();
    let saved = b.store.runtime(id.as_str()).unwrap();
    assert_eq!(saved.state, RuntimeState::Stopping);
    assert!(b.colab.delete_calls().is_empty());
    clock.advance(Duration::from_secs(121));
    b.pilot.reconcile().await.unwrap();
    eventually("delete repris", || b.colab.delete_calls().len() == 1).await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_failure_on_emergency_stop_still_deletes_and_reports_the_error() {
    // Décision du 2026-12-12 (06 §2) : seule exception à « aucune action
    // distante sans trace ».
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.store.fail_writes(Some(disk_full()));
    // Borne : sans suppression, l'arrêt d'urgence ne répondrait jamais.
    let report = tokio::time::timeout(Duration::from_secs(30), b.pilot.emergency_stop())
        .await
        .expect("arrêt d'urgence sans réponse : aucune suppression lancée")
        .unwrap();
    assert_eq!(report.store_error, Some(StoreError::DiskFull));
    assert_eq!(report.results.len(), 1, "{report:?}");
    eventually("delete d'urgence", || {
        b.colab.delete_calls() == vec![id.as_str().to_owned()]
    })
    .await;
    assert!(b.pilot.snapshot().store_error.is_some());
    assert!(b.store.failed_writes() > 0);
    // Aucune trace validée : la base n'a ni `stop_reason` ni événement.
    let saved = b.store.runtime(id.as_str()).unwrap();
    assert_eq!(saved.stop_reason, None);
    assert!(
        b.store
            .events()
            .iter()
            .all(|e| e.kind != GuardEventKind::Emergency)
    );
    // Base de nouveau inscriptible : l'état réel est écrit.
    b.store.fail_writes(None);
    b.until("stopped", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| r.record.state == RuntimeState::Stopped)
        }
    })
    .await;
    b.pilot.tick().await.unwrap();
    let saved = b.store.runtime(id.as_str()).unwrap();
    assert_eq!(
        (saved.state, saved.stop_reason),
        (RuntimeState::Stopped, Some(StopReason::Emergency))
    );
    assert!(b.pilot.snapshot().store_error.is_none());
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killed_between_the_write_and_the_post_replays_once_at_restart() {
    // Processus « tué » : `requested` écrit, POST retenu avant Colab.
    let (b, _clock) = Bench::sim(settings());
    b.colab.hold_creates();
    let id = b.pilot.create(t4()).await.unwrap();
    eventually("POST au point d'arrêt", || b.colab.creates_reached() == 1).await;
    let (colab, store) = b.kill().await;
    colab.release_creates();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(colab.create_calls(), 0, "le POST tué est arrivé");
    // Reprise dans la fenêtre : le rejeu a sa trace (la ligne écrite) ;
    // même requestId, même runtimeId, un seul runtime.
    let clock = SimClock::new(test_epoch() + Duration::from_secs(30));
    let b = Bench::restart(Arc::new(clock), settings(), colab, store).await;
    b.pilot.reconcile().await.unwrap();
    b.until("ready", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| r.record.state == RuntimeState::Ready)
        }
    })
    .await;
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.colab.create_calls(), 1);
    assert_eq!(b.colab.runtime_ids(), vec![id.as_str().to_owned()]);
    b.shutdown().await;
}

// --- Base en lecture seule (06 §2, décision du 2026-12-12) ---------------------

/// Lecture seule : un rejeu de `POST` (qui n'écrit rien) n'est pas lancé ;
/// l'heure de fermeture est lue sans être effacée ; une création est
/// refusée avec l'erreur de la base, sans `POST`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_only_start_launches_no_replay_keeps_closed_at_and_refuses_creation() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.hold_creates();
    b.pilot.create(t4()).await.unwrap();
    eventually("POST au point d'arrêt", || b.colab.creates_reached() == 1).await;
    let (colab, store) = b.kill().await;
    colab.release_creates();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let closed = test_epoch() + Duration::from_secs(10);
    store.put_closed_at(Some(closed));
    let clock = SimClock::new(test_epoch() + Duration::from_secs(30));
    let b = Bench::restart_read_only(Arc::new(clock), settings(), colab, store).await;
    assert_eq!(
        b.store.closed_at(),
        Some(closed),
        "closed_at effacé en lecture seule"
    );
    // La réconciliation décide le rejeu ; la garde de lecture seule ne le
    // lance pas (aucune autre action distante que l'arrêt d'urgence).
    b.pilot.reconcile().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(b.colab.create_calls(), 0, "rejeu lancé en lecture seule");
    let e = b.pilot.create(t4()).await.unwrap_err();
    assert!(
        matches!(e, PilotError::Store(StoreError::ReadOnly { .. })),
        "{e:?}"
    );
    assert_eq!(b.colab.create_calls(), 0);
    b.shutdown().await;
}

/// Fermeture (06 §2, décision du 2026-12-12) : une fois l'arrêt de
/// fermeture reçu, l'admission est fermée : `Stopped`, aucun `POST`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_creation_is_admitted_after_the_exit_stop() {
    let (b, _clock) = Bench::sim(settings());
    let report = b
        .pilot
        .stop_all_for_exit(Duration::from_secs(5))
        .await
        .unwrap();
    assert!(report.results.is_empty());
    let e = b.pilot.create(t4()).await.unwrap_err();
    assert!(matches!(e, PilotError::Stopped), "{e:?}");
    assert_eq!(b.colab.create_calls(), 0);
    b.shutdown().await;
}

/// Lecture seule : le refus précède la proposition de réutilisation
/// (EXF-RTM-006), aucune confirmation n'est demandée.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_only_refuses_before_the_reuse_confirmation() {
    let (b, _clock) = Bench::sim(settings());
    b.ready(t4()).await;
    let (colab, store) = b.kill().await;
    let clock = SimClock::new(test_epoch() + Duration::from_secs(30));
    let b = Bench::restart_read_only(Arc::new(clock), settings(), colab, store).await;
    let e = b.pilot.create(t4()).await.unwrap_err();
    assert!(
        matches!(e, PilotError::Store(StoreError::ReadOnly { .. })),
        "{e:?}"
    );
    assert_eq!(
        b.confirm.asked().len(),
        0,
        "confirmation demandée en lecture seule"
    );
    b.shutdown().await;
}

// --- GuardEvent avant l'action ---------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_stop_event_is_written_before_the_delete() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.store.slow_writes(Some(Duration::from_millis(20)));
    advance_with_ticks(
        &b.pilot,
        &clock,
        Duration::from_secs(32 * 60),
        Duration::from_secs(30),
    )
    .await;
    eventually("delete", || b.colab.delete_calls().len() == 1).await;
    let n = calls_before(&b, |w| {
        matches!(w, StoreWrite::Event(e) if e.kind == GuardEventKind::IdleStop
            && e.runtime_id.as_ref() == Some(&id))
    });
    assert!(
        !b.colab.calls()[..n]
            .iter()
            .any(|c| matches!(c, ColabCall::Delete(_))),
        "delete avant le GuardEvent"
    );
    let saved = b.store.runtime(id.as_str()).unwrap();
    assert_eq!(saved.stop_reason, Some(StopReason::Idle));
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_failure_on_guard_event_means_no_delete() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.store.fail_writes(Some(disk_full()));
    // Les passes échouent (écriture impossible) : on avance sans elles.
    for _ in 0..70 {
        clock.advance(Duration::from_secs(30));
        // Rien à écrire (Ok), ou écriture refusée : jamais une autre erreur.
        let r = b.pilot.tick().await;
        assert!(
            matches!(r, Ok(()) | Err(PilotError::Store(StoreError::DiskFull))),
            "{r:?}"
        );
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        b.colab.delete_calls().is_empty(),
        "delete sans trace en base"
    );
    assert_eq!(b.rt_unchecked(&id).record.state, RuntimeState::Stopping);
    b.shutdown().await;
}

// --- ENF-CNC-003 : borne de 20 s, stop_failed relu au redémarrage ------------------

#[tokio::test(start_paused = true)]
async fn enf_cnc_003_exit_stop_bounded_at_20_s_and_stop_failed_read_back_after_restart() {
    let clock = TokioClock::new();
    let b = Bench::start(Arc::new(clock.clone()), settings(), Default::default());
    let id = b.ready(t4()).await;
    b.colab.hang_deletes(Duration::from_secs(3600));
    let started = tokio::time::Instant::now();
    let report = b
        .pilot
        .stop_all_for_exit(Duration::from_secs(20))
        .await
        .unwrap();
    assert!(
        started.elapsed() <= Duration::from_secs(22),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(report.results, vec![(id.clone(), StopOutcome::TimedOut)]);
    // Validé en base avant la réponse.
    assert!(
        b.store
            .events()
            .iter()
            .any(|e| e.kind == GuardEventKind::StopFailed && e.runtime_id.as_ref() == Some(&id)),
        "stop_failed absent de la base à la réponse"
    );
    let (colab, store) = b.kill().await;
    let b = Bench::restart(Arc::new(clock), settings(), colab, store).await;
    b.pilot.tick().await.unwrap();
    let ev = b.pilot.snapshot();
    let ev = ev.events_of(GuardEventKind::StopFailed);
    assert_eq!(ev.len(), 1, "stop_failed non relu au redémarrage");
    assert_eq!(ev[0].runtime_id.as_ref(), Some(&id));
    b.shutdown().await;
}

// --- Plafond de session relevé, persisté -----------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raised_session_cap_survives_a_restart() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.pilot.raise_session_cap(&id, 25.0).await.unwrap();
    assert_eq!(
        b.store.runtime(id.as_str()).unwrap().session_cap_cu,
        Some(25.0)
    );
    let (colab, store) = b.kill().await;
    let b = Bench::restart(Arc::new(clock), settings(), colab, store).await;
    assert_eq!(b.rt(&id).await.session_cap_cu, Some(25.0));
    b.shutdown().await;
}

// --- lost → ready persisté --------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_then_reappeared_is_written_with_its_event() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.kill_runtime(id.as_str());
    b.pilot.reconcile().await.unwrap();
    let lost = b.store.runtime(id.as_str()).unwrap();
    assert_eq!(
        (lost.state, lost.stop_reason, lost.stopped_at.is_some()),
        (RuntimeState::Lost, Some(StopReason::External), true)
    );
    b.colab.add_runtime(id.as_str(), t4());
    b.pilot.reconcile().await.unwrap();
    let back = b.store.runtime(id.as_str()).unwrap();
    assert_eq!(
        (back.state, back.stop_reason, back.stopped_at),
        (RuntimeState::Ready, None, None)
    );
    assert!(
        b.store
            .events()
            .iter()
            .any(|e| e.kind == GuardEventKind::Reclassified && e.detail("from") == Some("lost"))
    );
    b.shutdown().await;
}

// --- failed : stopped_at posé et écrit --------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_creation_is_written_failed_with_stopped_at() {
    let (b, _clock) = Bench::sim(settings());
    b.colab
        .script_create(collabview_testkit::pilot::CreateScript::RejectPost(
            ColabError::RateLimited,
        ));
    let id = b.pilot.create(t4()).await.unwrap();
    eventually("failed écrit", || {
        b.store
            .runtime(id.as_str())
            .is_some_and(|r| r.state == RuntimeState::Failed)
    })
    .await;
    let r = b.store.runtime(id.as_str()).unwrap();
    assert_eq!(r.stop_reason, Some(StopReason::CreationFailed));
    assert!(r.stopped_at.is_some());
    b.shutdown().await;
}

// --- EXF-RTM-031 (partiel : écran) ------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_031_exit_time_is_recorded_then_closure_cost_reported_at_restart() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.pilot.record_exit().await.unwrap();
    assert!(b.store.closed_at().is_some());
    let (colab, store) = b.kill().await;
    clock.advance(Duration::from_secs(3 * 3600));
    let b = Bench::restart(Arc::new(clock), settings(), colab, store).await;
    assert_eq!(b.store.closed_at(), None, "heure de fermeture non effacée");
    b.pilot.reconcile().await.unwrap();
    let cost = b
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
    b.shutdown().await;
}

// --- Cas limites (décisions du 2026-12-12) ------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_over_two_successive_restarts_never_makes_two_machines() {
    // 1re exécution : `requested` écrit, POST tué avant Colab.
    let (b, _clock) = Bench::sim(settings());
    b.colab.hold_creates();
    let id = b.pilot.create(t4()).await.unwrap();
    eventually("POST au point d'arrêt", || b.colab.creates_reached() == 1).await;
    let (colab, store) = b.kill().await;
    colab.release_creates();
    // 2e exécution : le rejeu arrive chez Colab (machine créée), puis
    // l'application est tuée pendant l'attente de l'opération.
    colab.hold_waits();
    let clock = SimClock::new(test_epoch() + Duration::from_secs(30));
    let b = Bench::restart(Arc::new(clock), settings(), colab, store).await;
    b.pilot.reconcile().await.unwrap();
    eventually("rejeu arrivé", || b.colab.create_calls() == 1).await;
    let (colab, store) = b.kill().await;
    colab.release_waits();
    // 3e exécution : la machine existe ; jamais de seconde machine.
    let clock = SimClock::new(test_epoch() + Duration::from_secs(60));
    let b = Bench::restart(Arc::new(clock), settings(), colab, store).await;
    for _ in 0..3 {
        b.pilot.reconcile().await.unwrap();
    }
    b.until("ready", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| r.record.state == RuntimeState::Ready)
        }
    })
    .await;
    let rec = b.store.runtime(id.as_str()).unwrap();
    let posts: Vec<(String, u128)> = b
        .colab
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            ColabCall::Create { id, request_id } => Some((id, request_id)),
            _ => None,
        })
        .collect();
    assert!(
        posts
            .iter()
            .all(|p| p.0 == id.as_str() && Some(p.1) == rec.request_id.map(|u| u.as_u128())),
        "POST différent : {posts:?}"
    );
    assert_eq!(b.colab.runtime_ids(), vec![id.as_str().to_owned()]);
    b.shutdown().await;
}

/// Minuit local (UTC+1) : une borne de jour bien placée. Un runtime à
/// cheval sur minuit est relu et seule sa part d'après minuit compte dans
/// la somme du jour ; la veille est relue (marge) sans compter ; l'avant-
/// veille n'est pas relue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_just_after_local_midnight_rereads_the_day_and_counts_only_today() {
    use collabview_core::clock::UtcDateTime;
    use collabview_core::cost::CuRate;
    use collabview_core::runtime::RuntimeRecord;
    let utc_midnight = UtcDateTime::from_unix_timestamp(1_796_947_200).unwrap();
    let local_midnight = utc_midnight - Duration::from_secs(3600);
    let now = local_midnight + Duration::from_secs(5 * 60);
    let mut s = settings();
    s.local_offset = time::UtcOffset::from_hms(1, 0, 0).unwrap();
    let min = |m: u64| Duration::from_secs(m * 60);
    let row = |name: &str, req: UtcDateTime, stop: UtcDateTime| {
        let mut r = RuntimeRecord::requested(
            pilot_support::rid(name),
            t4(),
            uuid::Uuid::from_u128(0xabc),
            req,
            Some(CuRate::new(1.24).unwrap()),
            false,
        );
        r.state = RuntimeState::Stopped;
        r.stop_reason = Some(StopReason::User);
        r.stopped_at = Some(stop);
        r
    };
    let store = collabview_testkit::pilot::MemPilotStore::new();
    store.put_runtime(row(
        "cv-abcd1234-across",
        local_midnight - min(30),
        local_midnight + min(2),
    ));
    store.put_runtime(row(
        "cv-abcd1234-yesterday",
        local_midnight - min(300),
        local_midnight - min(240),
    ));
    store.put_runtime(row(
        "cv-abcd1234-twodays",
        local_midnight - min(31 * 60),
        local_midnight - min(30 * 60),
    ));
    let clock: Arc<dyn collabview_core::ports::Clock> = Arc::new(SimClock::new(now));
    let start = Bench::load(clock.clone(), &s, &store).await;
    let mut ids: Vec<&str> = start.records.iter().map(|r| r.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["cv-abcd1234-across", "cv-abcd1234-yesterday"]);
    let b = Bench::start(clock, s, start);
    b.pilot.tick().await.unwrap();
    let daily = b.pilot.snapshot().daily;
    let expected = 1.24 * 2.0 / 60.0;
    assert!(
        (daily.known_cu - expected).abs() < 1e-9,
        "somme du jour {daily:?}, attendu {expected}"
    );
    b.shutdown().await;
}

/// Changement d'heure (passage de UTC+2 à UTC+1 dans la nuit) : le
/// pilotage ne connaît que le décalage du démarrage (+1). Un runtime arrêté
/// à 00 h 30 heure d'été (avant le minuit calculé à +1) est quand même
/// relu, grâce au jour de marge (03 §4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_after_a_dst_change_still_rereads_rows_since_the_real_midnight() {
    use collabview_core::clock::UtcDateTime;
    use collabview_core::cost::CuRate;
    use collabview_core::runtime::RuntimeRecord;
    let utc_midnight = UtcDateTime::from_unix_timestamp(1_796_947_200).unwrap();
    let summer_midnight = utc_midnight - Duration::from_secs(2 * 3600);
    let now = utc_midnight + Duration::from_secs(9 * 3600);
    let mut s = settings();
    s.local_offset = time::UtcOffset::from_hms(1, 0, 0).unwrap();
    let mut r = RuntimeRecord::requested(
        pilot_support::rid("cv-abcd1234-dst"),
        t4(),
        uuid::Uuid::from_u128(0xabc),
        summer_midnight + Duration::from_secs(10 * 60),
        Some(CuRate::new(1.24).unwrap()),
        false,
    );
    r.state = RuntimeState::Stopped;
    r.stop_reason = Some(StopReason::User);
    r.stopped_at = Some(summer_midnight + Duration::from_secs(30 * 60));
    let store = collabview_testkit::pilot::MemPilotStore::new();
    store.put_runtime(r);
    let clock: Arc<dyn collabview_core::ports::Clock> = Arc::new(SimClock::new(now));
    let start = Bench::load(clock, &s, &store).await;
    assert_eq!(
        start.records.len(),
        1,
        "ligne d'après le vrai minuit non relue"
    );
}

// --- Recul des écritures et file prioritaire (décision du 2026-12-12) ---------

/// Recul seul : base verrouillée, aucune urgence. Après un échec, dix
/// messages sans réponse vérifiée ne retentent pas l'écriture (sinon
/// 10 × `busy_timeout`) ; la demande suivante qui en dépend la retente.
#[tokio::test(start_paused = true)]
async fn after_a_write_failure_background_messages_do_not_retry_each_busy_timeout() {
    let clock = TokioClock::new();
    let b = Bench::start(Arc::new(clock), settings(), Default::default());
    let id = b.ready(t4()).await;
    b.store.slow_writes(Some(Duration::from_secs(5)));
    b.store.fail_writes(Some(StoreError::Locked));
    let err = b.pilot.raise_session_cap(&id, 25.0).await.unwrap_err();
    assert_eq!(err, PilotError::Store(StoreError::Locked));
    let failed = b.store.failed_writes();
    let started = tokio::time::Instant::now();
    for _ in 0..10 {
        b.pilot
            .activity(&id, collabview_core::guard::Activity::RunActive)
            .unwrap();
    }
    // Réponse vérifiée : écriture retentée une fois.
    let r = b.pilot.tick().await;
    assert_eq!(r, Err(PilotError::Store(StoreError::Locked)));
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "écriture retentée à chaque message : {:?}",
        started.elapsed()
    );
    assert_eq!(b.store.failed_writes(), failed + 1);
    b.store.fail_writes(None);
    b.store.slow_writes(None);
    b.pilot.tick().await.unwrap();
    assert_eq!(
        b.store.runtime(id.as_str()).unwrap().session_cap_cu,
        Some(25.0)
    );
    b.shutdown().await;
}

/// File prioritaire seule : base lente mais saine (chaque écriture réussit
/// en 5 s, donc aucun recul). L'arrêt d'urgence passe devant dix ordres
/// en file ; et une file ordinaire pleine ne le refuse pas.
#[tokio::test(start_paused = true)]
async fn emergency_stop_jumps_a_queue_of_slow_messages_and_a_full_queue() {
    let clock = TokioClock::new();
    let b = Bench::start(Arc::new(clock), settings(), Default::default());
    let id = b.ready(t4()).await;
    b.store.slow_writes(Some(Duration::from_secs(5)));
    // Dix relèvements de plafond en file : chacun écrit sa ligne (5 s).
    let mut raises = Vec::new();
    for i in 0..10_u32 {
        let p = b.pilot.clone();
        let rid = id.clone();
        raises.push(tokio::spawn(async move {
            p.raise_session_cap(&rid, 11.0 + f64::from(i)).await
        }));
        tokio::task::yield_now().await;
    }
    let mut queued = 0;
    // Puis remplit la file ordinaire jusqu'au refus explicite (ENF-CNC-004).
    loop {
        match b
            .pilot
            .activity(&id, collabview_core::guard::Activity::RunActive)
        {
            Ok(()) => queued += 1,
            Err(PilotError::Channel(_)) => break,
            Err(e) => panic!("{e:?}"),
        }
        assert!(queued < 10_000, "file ordinaire non bornée");
    }
    assert!(queued >= 10);
    let pilot = b.pilot.clone();
    let task = tokio::spawn(async move { pilot.emergency_stop().await });
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert_eq!(
        b.colab.delete_calls(),
        vec![id.as_str().to_owned()],
        "arrêt d'urgence derrière {queued} ordres"
    );
    task.abort();
    for r in raises {
        r.abort();
    }
    b.store.slow_writes(None);
    b.shutdown().await;
}
