//! Réfuteur du lot « persistance du pilotage » (2026-12-12) : arrêt
//! d'urgence pendant une base en échec ou verrouillée. Exception de 06 §2 :
//! le `delete` de l'arrêt d'urgence part même si l'écriture échoue, « car
//! l'utilisateur exige d'arrêter les frais tout de suite » ; EXF-CST-014 :
//! `delete` en moins de 2 s.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::sync::Arc;
use std::time::Duration;

use collabview_core::guard::Activity;
use collabview_core::repo::StoreError;
use collabview_engine::pilot::PilotError;
use pilot_support::{Bench, TokioClock, settings, t4};

/// Runtime déjà `stopping` (arrêt utilisateur dont le `delete` n'est pas
/// parti, base en échec), puis arrêt d'urgence, base toujours en échec :
/// le `delete` doit partir (exception d'urgence), et l'arrêt doit répondre.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn emergency_stop_with_failing_store_deletes_a_runtime_already_stopping_for_another_reason() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.store.fail_writes(Some(StoreError::DiskFull));
    let err = b.pilot.stop(&id).await.unwrap_err();
    assert_eq!(err, PilotError::Store(StoreError::DiskFull));
    assert!(b.colab.delete_calls().is_empty());
    let report = tokio::time::timeout(Duration::from_secs(10), b.pilot.emergency_stop()).await;
    assert_eq!(
        b.colab.delete_calls(),
        vec![id.as_str().to_owned()],
        "arrêt d'urgence sans delete : le runtime `stopping` (motif user) facture toujours"
    );
    assert!(report.is_ok(), "arrêt d'urgence sans réponse");
    b.shutdown().await;
}

/// Base verrouillée (chaque écriture attend `busy_timeout` = 5 s puis
/// `Locked`) : le `delete` d'urgence ne doit pas attendre l'écriture.
#[tokio::test(start_paused = true)]
async fn emergency_delete_is_not_delayed_by_a_locked_base() {
    let clock = TokioClock::new();
    let b = Bench::start(Arc::new(clock), settings(), Default::default());
    let id = b.ready(t4()).await;
    b.store.slow_writes(Some(Duration::from_secs(5)));
    b.store.fail_writes(Some(StoreError::Locked));
    let pilot = b.pilot.clone();
    let task = tokio::spawn(async move { pilot.emergency_stop().await });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        b.colab.delete_calls(),
        vec![id.as_str().to_owned()],
        "delete d'urgence retardé par busy_timeout (EXF-CST-014 : < 2 s)"
    );
    task.abort();
    b.store.fail_writes(None);
    b.store.slow_writes(None);
    b.shutdown().await;
}

/// Base verrouillée et messages en file : une ligne reste à écrire (ici
/// le plafond relevé), donc chaque message suivant retente l'écriture et
/// bloque l'acteur 5 s ; l'arrêt d'urgence, derrière eux, attend.
#[tokio::test(start_paused = true)]
async fn emergency_delete_is_not_delayed_by_queued_messages_on_a_locked_base() {
    let clock = TokioClock::new();
    let b = Bench::start(Arc::new(clock), settings(), Default::default());
    let id = b.ready(t4()).await;
    b.store.slow_writes(Some(Duration::from_secs(5)));
    b.store.fail_writes(Some(StoreError::Locked));
    let p = b.pilot.clone();
    let i = id.clone();
    let raise = tokio::spawn(async move { p.raise_session_cap(&i, 25.0).await });
    tokio::task::yield_now().await;
    for _ in 0..10 {
        b.pilot.activity(&id, Activity::RunActive).unwrap();
    }
    let pilot = b.pilot.clone();
    let task = tokio::spawn(async move { pilot.emergency_stop().await });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(
        b.colab.delete_calls(),
        vec![id.as_str().to_owned()],
        "delete d'urgence derrière 10 messages × busy_timeout"
    );
    task.abort();
    raise.abort();
    b.store.fail_writes(None);
    b.store.slow_writes(None);
    b.shutdown().await;
}

/// Rejeu décidé par la réconciliation, abandonné parce que l'écriture du
/// message a échoué (ici : un runtime `discovered` à enregistrer) : la
/// réconciliation suivante, base rétablie, doit le reprendre. Tue la
/// mutation « `creating` non remis à faux à l'abandon ».
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_dropped_by_a_store_failure_is_resumed_by_the_next_reconciliation() {
    use collabview_core::cost::CuRate;
    use collabview_core::runtime::RuntimeRecord;
    use collabview_testkit::clock::SimClock;
    use collabview_testkit::fake::test_epoch;
    const MINE: &str = "cv-abcd1234-01jz000000000000000000000a";
    let now = test_epoch();
    let rec = RuntimeRecord::requested(
        pilot_support::rid(MINE),
        t4(),
        uuid::Uuid::from_u128(0xabc),
        now - Duration::from_secs(60),
        Some(CuRate::new(1.24).unwrap()),
        false,
    );
    let clock = SimClock::new(now);
    let b = Bench::start(
        Arc::new(clock),
        settings(),
        collabview_engine::pilot::PilotStart {
            records: vec![rec],
            events: Vec::new(),
            closed_at: None,
            read_only: None,
        },
    );
    b.colab.add_runtime("someone-else-runtime", t4());
    b.store.fail_writes(Some(StoreError::DiskFull));
    let failed = b.pilot.reconcile().await;
    assert!(
        matches!(failed, Err(PilotError::Store(StoreError::DiskFull))),
        "{failed:?}"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(b.colab.create_calls(), 0, "rejeu sans trace");
    b.store.fail_writes(None);
    b.pilot.reconcile().await.unwrap();
    for _ in 0..100 {
        if b.colab.create_calls() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(b.colab.create_calls(), 1, "rejeu jamais repris");
    b.shutdown().await;
}

/// Fermeture (ENF-CNC-002/003) : `delete` parti et en attente de Colab ;
/// une écriture sans rapport échoue pendant l'attente (runtime
/// `discovered` à enregistrer). L'arrêt de fermeture ne doit pas répondre
/// avant l'issue des suppressions ou la fin du budget de 20 s : une réponse
/// anticipée laisse l'application se fermer avec un `delete` en vol.
#[tokio::test(start_paused = true)]
async fn exit_stop_is_not_abandoned_by_an_unrelated_store_failure_while_deletes_are_in_flight() {
    let clock = TokioClock::new();
    let b = Bench::start(Arc::new(clock), settings(), Default::default());
    let _id = b.ready(t4()).await;
    b.colab.hang_deletes(Duration::from_secs(3600));
    let pilot = b.pilot.clone();
    let exit = tokio::spawn(async move { pilot.stop_all_for_exit(Duration::from_secs(20)).await });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(b.colab.delete_calls().len(), 1);
    b.store.fail_writes(Some(StoreError::DiskFull));
    b.colab.add_runtime("someone-else-runtime", t4());
    let failed = b.pilot.reconcile().await;
    assert!(
        matches!(failed, Err(PilotError::Store(StoreError::DiskFull))),
        "{failed:?}"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !exit.is_finished(),
        "fermeture rendue avant l'issue du delete : {:?}",
        exit.await
    );
    b.store.fail_writes(None);
    let _outcome = exit.await;
    b.shutdown().await;
}
