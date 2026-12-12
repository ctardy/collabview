//! Réfuteur indépendant, jalon 3 passe 2 (non commité).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::sync::Arc;
use std::time::Duration;

use collabview_core::runtime::{Origin, StopReason};
use collabview_core::state::RuntimeState;
use collabview_engine::pilot::{PilotStart, StopOutcome};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use pilot_support::{Bench, settings, t4};

/// Fermeture dont le budget expire pendant la création : l'enregistrement
/// (ce que le jalon 4 persistera) doit porter la volonté d'arrêt, et à la
/// reprise le runtime créé entre-temps par Colab doit être supprimé.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_budget_exceeded_during_creation_leaves_a_trace_and_deletes_on_restart() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.hold_waits();
    let id = b.pilot.create(t4()).await.unwrap();
    b.until("opération connue", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| r.record.operation_name.is_some())
        }
    })
    .await;
    let report = b
        .pilot
        .stop_all_for_exit(Duration::from_millis(300))
        .await
        .unwrap();
    assert_eq!(report.results, vec![(id.clone(), StopOutcome::TimedOut)]);
    let rec = b.pilot.snapshot().runtime(&id).unwrap().record.clone();
    assert_eq!(
        rec.stop_reason,
        Some(StopReason::AppExit),
        "trace de la volonté d'arrêt"
    );
    assert!(rec.operation_name.is_some() && rec.request_id.is_some());
    b.colab.release_waits();
    drop(b);

    // Reprise : Colab a fini de créer le runtime pendant que l'app était fermée.
    let clock = SimClock::new(test_epoch() + Duration::from_secs(60));
    let b2 = Bench::start(
        Arc::new(clock.clone()),
        settings(),
        PilotStart {
            records: vec![rec],
            events: Vec::new(),
            closed_at: None,
            read_only: None,
        },
    );
    b2.colab.add_runtime(id.as_str(), t4());
    for _ in 0..3 {
        b2.pilot.reconcile().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for _ in 0..200 {
        if !b2.colab.delete_calls().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        b2.colab.delete_calls(),
        vec![id.as_str().to_owned()],
        "machine orpheline"
    );
    assert!(b2.colab.create_calls() == 0, "aucun rejeu");
    b2.shutdown().await;
}

/// Un runtime `discovered` (autre installation) perdu puis réapparu reste
/// `discovered` : jamais rattaché comme `app`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reappeared_discovered_runtime_is_not_attached_as_app() {
    let (b, _clock) = Bench::sim(settings());
    let other = "cv-zzzz9999-01jz000000000000000000000b";
    b.colab.add_runtime(other, t4());
    b.pilot.reconcile().await.unwrap();
    let oid = pilot_support::rid(other);
    assert_eq!(b.rt(&oid).await.record.origin, Origin::Discovered);
    b.colab.kill_runtime(other);
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.rt(&oid).await.record.state, RuntimeState::Lost);
    b.colab.add_runtime(other, t4());
    b.pilot.reconcile().await.unwrap();
    let r = b.rt(&oid).await;
    assert_eq!(r.record.origin, Origin::Discovered, "rattaché comme app");
    let ev = b
        .pilot
        .snapshot()
        .events
        .iter()
        .filter(|e| e.runtime_id.as_ref() == Some(&oid))
        .map(|e| format!("{e:?}"))
        .collect::<Vec<_>>();
    assert!(
        !ev.iter().any(|e| e.contains("\"app\"")),
        "GuardEvent qui prétend origin=app : {ev:#?}"
    );
    b.shutdown().await;
}

/// Argent : la période passée en `lost` (runtime toujours facturé par
/// Colab) est ajoutée à la somme du jour quand il réapparaît (06 §3).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reappeared_runtime_lost_period_is_added_to_the_daily_sum() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.kill_runtime(id.as_str());
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Lost);
    let before = b.pilot.snapshot().daily.known_cu;
    clock.advance(Duration::from_secs(3600));
    b.pilot.tick().await.unwrap();
    b.colab.add_runtime(id.as_str(), t4());
    b.pilot.reconcile().await.unwrap();
    b.pilot.tick().await.unwrap();
    let after = b.pilot.snapshot().daily.known_cu;
    assert!(
        after - before >= 1.24 * 0.99,
        "heure lost non comptée : {before} -> {after}"
    );
    b.shutdown().await;
}
