//! Scénarios « argent » de la revue indépendante du jalon 3 : une machine
//! facturée qui devrait être arrêtée, une création en double ou sans
//! confirmation, un quota `NO_RUNTIMES` consommé par une relance.
//!
//! Les trois défauts ouverts par la revue (fermeture pendant une création,
//! `lost` qui réapparaît, opération inconnue) sont corrigés en passe 2.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::sync::Arc;
use std::time::Duration;

use collabview_core::RuntimeId;
use collabview_core::colab::{ColabError, RuntimeSpecKey};
use collabview_core::cost::CuRate;
use collabview_core::gateway::GatewayError;
use collabview_core::runtime::{RuntimeRecord, StopReason};
use collabview_core::state::RuntimeState;
use collabview_engine::pilot::{PilotSnapshot, PilotStart, StopOutcome};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::pilot::CreateScript;
use pilot_support::{Bench, advance_with_ticks, rid, settings, t4};
use uuid::Uuid;

const MINE: &str = "cv-abcd1234-01jz000000000000000000000a";
const S30: Duration = Duration::from_secs(30);

fn state_is(id: &RuntimeId, st: RuntimeState) -> impl Fn(&PilotSnapshot) -> bool {
    let id = id.clone();
    move |s| s.runtime(&id).is_some_and(|r| r.record.state == st)
}

fn record(state: RuntimeState, age: Duration, key: RuntimeSpecKey) -> RuntimeRecord {
    let mut r = RuntimeRecord::requested(
        rid(MINE),
        key,
        Uuid::from_u128(0xabc),
        test_epoch() - age,
        Some(CuRate::new(1.24).unwrap()),
        false,
    );
    r.state = state;
    r
}

fn restart(records: Vec<RuntimeRecord>) -> (Bench, SimClock) {
    let clock = SimClock::new(test_epoch());
    let b = Bench::start(
        Arc::new(clock.clone()),
        settings(),
        PilotStart {
            records,
            events: Vec::new(),
            closed_at: None,
            read_only: None,
        },
    );
    (b, clock)
}

async fn eventually(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..400 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("jamais vrai : {what}");
}

/// (a) Redémarrage : `requested` dont l'utilisateur avait demandé l'arrêt,
/// opération connue et terminée chez Colab. Le runtime doit être supprimé,
/// jamais rattaché ni rendu `ready` (décision RTM-004 / 06 §5).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_restart_stop_requested_then_operation_succeeds_is_deleted_not_attached() {
    let mut rec = record(RuntimeState::Requested, Duration::from_secs(60), t4());
    rec.operation_name = Some("operations/pre-1".to_owned());
    rec.stop_reason = Some(StopReason::User);
    let (b, _clock) = restart(vec![rec]);
    b.colab.preexisting_creation(MINE, t4(), 0xabc);
    b.pilot.reconcile().await.unwrap();
    let s = b
        .until("failed", state_is(&rid(MINE), RuntimeState::Failed))
        .await;
    assert_eq!(
        s.runtime(&rid(MINE)).unwrap().record.stop_reason,
        Some(StopReason::User),
        "motif d'arrêt conservé"
    );
    eventually("delete émis", || !b.colab.delete_calls().is_empty()).await;
    eventually("runtime supprimé", || b.colab.runtime_ids().is_empty()).await;
    assert_eq!(b.colab.create_calls(), 0);
    assert!(
        b.colab
            .calls()
            .contains(&collabview_testkit::pilot::ColabCall::Wait(
                "operations/pre-1".to_owned()
            )),
        "résolu par l'opération enregistrée"
    );
    b.shutdown().await;
}

/// (a) Fermeture « arrêter » pendant une création dont le `POST` est parti :
/// 06 §2 (« si l'opération est en cours, on attend sa fin, puis `failed` et
/// `delete` »). Le rapport rend aujourd'hui `CancellationPending` sans
/// attendre ; l'application quitte, les tâches filles sont interrompues et
/// le runtime créé ensuite par Colab n'est jamais supprimé.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_exit_stop_during_creation_waits_for_the_operation_then_deletes() {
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
    let colab = b.colab.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        colab.release_waits();
    });
    let report = b
        .pilot
        .stop_all_for_exit(Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(report.results, vec![(id.clone(), StopOutcome::Stopped)]);
    assert_eq!(b.colab.delete_calls(), vec![id.as_str().to_owned()]);
    assert!(b.colab.runtime_ids().is_empty(), "aucun runtime laissé");
    b.shutdown().await;
}

/// (a) Runtime `lost` (absent d'une liste) qui réapparaît : il est
/// toujours facturé, mais n'est plus suivi par aucun garde-fou
/// (03 §3.2 sans arc de sortie, avant la décision du 2026-12-11). Il doit
/// redevenir suivi (`lost → ready`), arrêté par l'inactivité, avec un seul
/// avis `Reappeared`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_lost_runtime_that_reappears_stays_guarded() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.kill_runtime(id.as_str());
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Lost);
    b.colab.add_runtime(id.as_str(), t4());
    for _ in 0..5 {
        b.pilot.reconcile().await.unwrap();
    }
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(2 * 3600), S30).await;
    b.pilot.reconcile().await.unwrap();
    let untracked = b
        .pilot
        .snapshot()
        .notices
        .iter()
        .filter(|n| matches!(n, collabview_engine::pilot::Notice::Reappeared(_)))
        .count();
    assert!(untracked <= 1, "avis empilés : {untracked}");
    eventually("runtime arrêté par un garde-fou", || {
        b.colab.runtime_ids().is_empty()
    })
    .await;
    b.shutdown().await;
}

/// Opération enregistrée que Colab ne connaît plus (404) et runtime
/// absent : l'enregistrement reste `requested` pour toujours et occupe la
/// place de `max_app_runtimes` (création refusée `MAX_RUNTIMES` à vie).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_known_operation_gone_does_not_block_creations_forever() {
    let mut rec = record(
        RuntimeState::Requested,
        Duration::from_secs(3 * 86_400),
        t4(),
    );
    rec.operation_name = Some("operations/expired".to_owned());
    let (b, _clock) = restart(vec![rec]);
    for _ in 0..3 {
        b.pilot.reconcile().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(b.colab.create_calls(), 0);
    b.until("failed", state_is(&rid(MINE), RuntimeState::Failed))
        .await;
    b.shutdown().await;
}

/// (a) Arrêt pendant `starting`, `delete` en échec : la réconciliation
/// suivante relance la suppression (runtime toujours présent).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_failed_delete_of_a_cancelled_starting_runtime_is_retried() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.hold_waits();
    let id = b.pilot.create(t4()).await.unwrap();
    b.sessions.status_default(
        id.as_str(),
        Err(GatewayError::Unreachable {
            http_status: Some(500),
        }),
    );
    b.colab.release_waits();
    b.until("starting", state_is(&id, RuntimeState::Starting))
        .await;
    b.colab.fail_next_delete(ColabError::Unavailable {
        http_status: Some(503),
    });
    b.pilot.stop(&id).await.unwrap();
    b.until("stop_failed", {
        let id = id.clone();
        move |s| s.runtime(&id).is_some_and(|r| r.stop_failed.is_some())
    })
    .await;
    assert_eq!(b.colab.runtime_ids(), vec![id.as_str().to_owned()]);
    b.pilot.reconcile().await.unwrap();
    eventually("runtime supprimé", || b.colab.runtime_ids().is_empty()).await;
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Failed);
    assert_eq!(b.colab.create_calls(), 1);
    b.shutdown().await;
}

/// (c) `NO_RUNTIMES` sur le **rejeu** d'un `requested` : un seul `POST`,
/// jamais relancé par les réconciliations suivantes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_no_runtimes_on_replay_is_never_retried() {
    let rec = record(RuntimeState::Requested, Duration::from_secs(30), t4());
    let (b, clock) = restart(vec![rec]);
    b.colab.script_create(CreateScript::Refuse {
        reason: "NO_RUNTIMES".to_owned(),
    });
    b.pilot.reconcile().await.unwrap();
    b.until("failed", state_is(&rid(MINE), RuntimeState::Failed))
        .await;
    for _ in 0..5 {
        clock.advance(Duration::from_secs(60));
        b.pilot.tick().await.unwrap();
        b.pilot.reconcile().await.unwrap();
    }
    assert_eq!(b.colab.create_calls(), 1);
    b.shutdown().await;
}

/// (c) Réponse du `POST` perdue (délai) sans création : la réconciliation
/// rejoue le même `requestId`, une fois par passe, et s'arrête dès que le
/// runtime existe. Jamais deux runtimes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_post_timeout_replays_same_request_once_per_pass_single_runtime() {
    let (b, _clock) = Bench::sim(settings());
    b.colab
        .script_create(CreateScript::RejectPost(ColabError::Timeout));
    let id = b.pilot.create(t4()).await.unwrap();
    b.until("issue inconnue", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| !r.creating && r.record.state == RuntimeState::Requested)
        }
    })
    .await;
    b.pilot.reconcile().await.unwrap();
    b.until("ready", state_is(&id, RuntimeState::Ready)).await;
    b.pilot.reconcile().await.unwrap();
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.colab.create_calls(), 2, "POST initial + un rejeu");
    assert_eq!(b.colab.runtime_ids(), vec![id.as_str().to_owned()]);
    b.shutdown().await;
}

/// (a) Local `stopped` (arrêt confirmé) mais toujours présent chez Colab :
/// nouveau `delete_runtime` (06 §5, précisions), jamais laissé tourner.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_stopped_runtime_still_present_is_deleted_again() {
    let mut rec = record(RuntimeState::Stopped, Duration::from_secs(3600), t4());
    rec.stop_reason = Some(StopReason::User);
    rec.stopped_at = Some(test_epoch() - Duration::from_secs(600));
    let (b, _clock) = restart(vec![rec]);
    b.colab.add_runtime(MINE, t4());
    b.pilot.reconcile().await.unwrap();
    eventually("runtime supprimé", || b.colab.runtime_ids().is_empty()).await;
    assert_eq!(b.colab.delete_calls(), vec![MINE.to_owned()]);
    assert_eq!(b.colab.create_calls(), 0);
    b.shutdown().await;
}

/// (c) `POST` refusé en 429 (« nothing was created ») : création `failed`,
/// jamais rejouée par la réconciliation (ENF-COL-006, quota bas).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_rate_limited_post_is_never_replayed() {
    let (b, clock) = Bench::sim(settings());
    b.colab
        .script_create(CreateScript::RejectPost(ColabError::RateLimited));
    let id = b.pilot.create(t4()).await.unwrap();
    b.until("failed", state_is(&id, RuntimeState::Failed)).await;
    for _ in 0..3 {
        clock.advance(Duration::from_secs(60));
        b.pilot.reconcile().await.unwrap();
    }
    assert_eq!(b.colab.create_calls(), 1);
    assert!(b.colab.runtime_ids().is_empty());
    b.shutdown().await;
}
