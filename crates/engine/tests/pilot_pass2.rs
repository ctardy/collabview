//! Jalon 3, passe 2 : décisions du 2026-12-11 (réutilisation, créations
//! rapprochées, arrêt d'urgence et confirmations, inactivité d'un runtime
//! `unreachable`, heure murale qui recule, opération inconnue de Colab) et
//! points mineurs de la revue (réservation, taux invalide, point d'arrêt
//! avant le `POST`, seuil de 2 min).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use collabview_core::RuntimeId;
use collabview_core::colab::{ColabError, RuntimeSpecKey};
use collabview_core::cost::CuRate;
use collabview_core::guard::CreateRefusal;
use collabview_core::runtime::{RuntimeRecord, StopReason};
use collabview_core::state::RuntimeState;
use collabview_engine::pilot::{PilotError, PilotSnapshot, PilotStart, StopOutcome};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::logs::LogCapture;
use pilot_support::{BURST_KEY, Bench, REUSE_KEY, a100, advance_with_ticks, rid, settings, t4};
use tracing::Level;
use uuid::Uuid;

const MINE: &str = "cv-abcd1234-01jz000000000000000000000a";
const S30: Duration = Duration::from_secs(30);

fn state_is(id: &RuntimeId, st: RuntimeState) -> impl Fn(&PilotSnapshot) -> bool {
    let id = id.clone();
    move |s| s.runtime(&id).is_some_and(|r| r.record.state == st)
}

fn asked(b: &Bench, key: &str) -> Vec<BTreeMap<String, String>> {
    b.confirm
        .asked()
        .into_iter()
        .filter(|r| r.message_key == key)
        .map(|r| r.params.into_iter().collect())
        .collect()
}

/// Le `POST` part d'une tâche de fond : attend `n` appels `create`, puis
/// vérifie qu'il n'y en a pas d'autre.
async fn creates(b: &Bench, n: usize) {
    eventually("appels create", || b.colab.create_calls() >= n).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(b.colab.create_calls(), n);
}

async fn eventually(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..400 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("délai dépassé : {what}");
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

// --- EXF-RTM-006 (partiel : la proposition affichée relève de l'écran) ---------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_006_ready_app_runtime_of_same_type_is_proposed_and_reused() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.confirm.answer_for(REUSE_KEY, true);
    let got = b.pilot.create(t4()).await.unwrap();
    assert_eq!(got, id, "le runtime prêt est réutilisé");
    assert_eq!(b.colab.create_calls(), 1, "aucune création");
    let reuse = asked(&b, REUSE_KEY);
    assert_eq!(reuse.len(), 1);
    assert_eq!(reuse[0]["runtime_id"], id.as_str());
    assert_eq!(reuse[0]["accelerator"], "T4");
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_006_declined_proposal_creates_and_other_type_is_not_proposed() {
    let mut set = settings();
    set.max_app_runtimes = 3;
    let (b, _clock) = Bench::sim(set);
    let id = b.ready(t4()).await;
    // Déclinée (réponse par défaut du banc) : création.
    let id2 = b.pilot.create(t4()).await.unwrap();
    assert_ne!(id2, id);
    creates(&b, 2).await;
    assert_eq!(asked(&b, REUSE_KEY).len(), 1);
    // Autre type : aucune proposition.
    b.confirm.answer_for(REUSE_KEY, true);
    b.pilot.create(a100()).await.unwrap();
    assert_eq!(asked(&b, REUSE_KEY).len(), 1);
    creates(&b, 3).await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_006_discovered_runtime_is_never_proposed() {
    let mut set = settings();
    set.max_app_runtimes = 2;
    let (b, _clock) = Bench::sim(set);
    b.colab.add_runtime("notebook-x", t4());
    b.pilot.reconcile().await.unwrap();
    b.confirm.answer_for(REUSE_KEY, true);
    b.pilot.create(t4()).await.unwrap();
    assert!(asked(&b, REUSE_KEY).is_empty());
    creates(&b, 1).await;
    b.shutdown().await;
}

// --- EXF-RTM-011 : créations rapprochées -------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_011_fourth_creation_within_10_min_needs_confirmation_never_blocked() {
    let mut set = settings();
    set.max_app_runtimes = 10;
    let (b, clock) = Bench::sim(set);
    for _ in 0..3 {
        b.pilot.create(t4()).await.unwrap();
        clock.advance(Duration::from_secs(60));
    }
    assert!(
        asked(&b, BURST_KEY).is_empty(),
        "3 créations : pas d'avertissement"
    );
    // 4e en 10 min : confirmation ; refus → aucun POST.
    b.confirm.answer_for(BURST_KEY, false);
    assert_eq!(
        b.pilot.create(t4()).await.unwrap_err(),
        PilotError::NotConfirmed
    );
    creates(&b, 3).await;
    let burst = asked(&b, BURST_KEY);
    assert_eq!(burst.len(), 1);
    assert_eq!(burst[0]["recent_creations"], "3");
    assert_eq!(burst[0]["limit"], "3");
    assert_eq!(burst[0]["window_min"], "10");
    // Acceptation : création (pas de blocage dur).
    b.confirm.answer_for(BURST_KEY, true);
    b.pilot.create(t4()).await.unwrap();
    creates(&b, 4).await;
    // Fenêtre écoulée : plus de confirmation.
    clock.advance(Duration::from_secs(11 * 60));
    b.pilot.create(t4()).await.unwrap();
    assert_eq!(asked(&b, BURST_KEY).len(), 2);
    creates(&b, 5).await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_011_creations_before_a_restart_count_in_the_window() {
    let mut set = settings();
    set.max_app_runtimes = 10;
    let mk = |n: u128| {
        let mut r = RuntimeRecord::requested(
            rid(&format!("cv-abcd1234-01jz00000000000000000000{n:02}")),
            t4(),
            Uuid::from_u128(n),
            test_epoch() - Duration::from_secs(120),
            Some(CuRate::new(1.24).unwrap()),
            false,
        );
        r.state = RuntimeState::Failed;
        r.stop_reason = Some(StopReason::CreationFailed);
        r.stopped_at = Some(test_epoch() - Duration::from_secs(110));
        r
    };
    let clock = SimClock::new(test_epoch());
    let b = Bench::start(
        Arc::new(clock.clone()),
        set,
        PilotStart {
            records: vec![mk(1), mk(2), mk(3)],
            events: Vec::new(),
            closed_at: None,
            read_only: None,
        },
    );
    b.confirm.answer_for(BURST_KEY, false);
    assert_eq!(
        b.pilot.create(t4()).await.unwrap_err(),
        PilotError::NotConfirmed
    );
    creates(&b, 0).await;
    b.shutdown().await;
}

// --- Décision 6 : l'arrêt d'urgence annule les confirmations en attente ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_cst_014_emergency_stop_cancels_a_pending_creation_confirmation() {
    let (b, _clock) = Bench::sim(settings());
    b.confirm.hold();
    let p = b.pilot.clone();
    let task = tokio::spawn(async move { p.create(a100()).await });
    eventually("confirmation ouverte", || !b.confirm.asked().is_empty()).await;
    b.pilot.emergency_stop().await.unwrap();
    // La demande rend la main tout de suite, boîte de dialogue encore
    // ouverte (la réponse tardive n'est jamais attendue).
    let r = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("la création rend la main sans attendre la réponse")
        .unwrap();
    assert_eq!(r.unwrap_err(), PilotError::CancelledByEmergency);
    b.confirm.release();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(b.colab.create_calls(), 0, "la création ne part jamais");
    // La place réservée est libérée.
    b.pilot.create(t4()).await.unwrap();
    creates(&b, 1).await;
    b.shutdown().await;
}

/// L'arrêt d'urgence ne bloque pas sur une création en vol : issue
/// `CancellationPending`, la suppression suit l'issue de l'opération.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_cst_014_emergency_during_creation_does_not_wait_for_the_operation() {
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
    let report = tokio::time::timeout(Duration::from_secs(2), b.pilot.emergency_stop())
        .await
        .expect("l'arrêt d'urgence ne bloque pas")
        .unwrap();
    assert_eq!(
        report.results,
        vec![(id.clone(), StopOutcome::CancellationPending)]
    );
    b.colab.release_waits();
    eventually("suppression", || {
        b.colab.delete_calls() == vec![id.as_str().to_owned()]
    })
    .await;
    b.shutdown().await;
}

// --- Décision 7 : EXF-CST-010 s'applique à `unreachable` ----------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_010_unreachable_runtime_is_stopped_for_idleness() {
    let mut rec = record(
        RuntimeState::Unreachable,
        Duration::from_secs(2 * 3600),
        t4(),
    );
    rec.ready_at = Some(test_epoch() - Duration::from_secs(2 * 3600));
    rec.last_activity_at = test_epoch() - Duration::from_secs(31 * 60);
    let (b, clock) = restart(vec![rec]);
    b.colab.add_runtime(MINE, t4());
    b.pilot.reconcile().await.unwrap();
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(90), S30).await;
    let s = b
        .until("stopped", state_is(&rid(MINE), RuntimeState::Stopped))
        .await;
    assert_eq!(
        s.runtime(&rid(MINE)).unwrap().record.stop_reason,
        Some(StopReason::Idle)
    );
    b.shutdown().await;
}

// --- Décision 8 : la somme du jour ne baisse jamais ---------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_013_daily_sum_never_decreases_when_wall_clock_goes_back() {
    let mut set = settings();
    set.idle_timeout = Duration::from_secs(240 * 60);
    let (b, clock) = Bench::sim(set);
    b.ready(t4()).await;
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(2 * 3600), S30 * 10).await;
    let before = b.pilot.snapshot().daily.known_cu;
    assert!((before - 2.0 * 1.24).abs() < 0.05, "{before}");
    clock.jump_wall(time::Duration::hours(-3));
    b.pilot.tick().await.unwrap();
    let after = b.pilot.snapshot().daily.known_cu;
    assert!(
        after >= before,
        "somme du jour en baisse : {before} → {after}"
    );
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(30 * 60), S30 * 10).await;
    let later = b.pilot.snapshot().daily.known_cu;
    assert!(
        (later - 2.5 * 1.24).abs() < 0.05,
        "accumulée sur l'horloge monotone : {later}"
    );
    b.shutdown().await;
}

// --- Décision 3 : opération inconnue de Colab, runtime absent ------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_003_operation_gone_waits_in_window_then_fails_and_frees_the_slot() {
    let mut rec = record(RuntimeState::Requested, Duration::from_secs(60), t4());
    rec.operation_name = Some("operations/expired".to_owned());
    let (b, clock) = restart(vec![rec]);
    b.pilot.reconcile().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rt = b.rt(&rid(MINE)).await;
    assert_eq!(
        rt.record.state,
        RuntimeState::Requested,
        "dans la fenêtre : on attend"
    );
    creates(&b, 0).await;
    clock.advance(Duration::from_secs(15 * 60));
    b.pilot.reconcile().await.unwrap();
    b.until("failed", state_is(&rid(MINE), RuntimeState::Failed))
        .await;
    creates(&b, 0).await;
    // La place est libérée.
    b.pilot.create(t4()).await.unwrap();
    creates(&b, 1).await;
    b.shutdown().await;
}

// --- Décision 4 : liste en échec, aucune conclusion `lost` ---------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_list_failure_draws_no_lost_conclusion() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.kill_runtime(id.as_str());
    b.colab.fail_next_list(ColabError::ContractViolation {
        revision: "20261210".to_owned(),
        detail: "nextPageToken présent".to_owned(),
    });
    assert!(b.pilot.reconcile().await.is_err());
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Ready);
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Lost);
    b.shutdown().await;
}

// --- Mineurs -----------------------------------------------------------------------

/// Réservation : une demande abandonnée (tâche interrompue pendant la
/// confirmation) libère sa place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_abandoned_create_releases_its_reservation() {
    let (b, _clock) = Bench::sim(settings());
    b.confirm.hold();
    let p = b.pilot.clone();
    let task = tokio::spawn(async move { p.create(a100()).await });
    eventually("confirmation ouverte", || !b.confirm.asked().is_empty()).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    b.confirm.release();
    b.pilot.create(t4()).await.unwrap();
    eventually("POST", || b.colab.create_calls() == 1).await;
    b.shutdown().await;
}

/// Taux configuré invalide : WARN explicite, somme du jour partielle.
// Fil unique : la capture des journaux est propre au fil du test.
#[tokio::test]
async fn refuteur_invalid_configured_rate_is_warned_and_daily_sum_is_partial() {
    let (logs, _guard) = LogCapture::install();
    let mut set = settings();
    set.rates.insert("T4".to_owned(), -1.0);
    let (b, _clock) = Bench::sim(set);
    b.colab.add_runtime("notebook-x", t4());
    b.pilot.reconcile().await.unwrap();
    b.pilot.tick().await.unwrap();
    let warned = logs.entries().into_iter().any(|e| {
        e.level == Level::WARN
            && e.field("accelerator") == Some("T4")
            && e.field("op") == Some("rate")
    });
    assert!(warned, "{}", logs.text());
    assert!(b.pilot.snapshot().daily.is_partial());
    b.shutdown().await;
}

/// Point d'arrêt avant le `POST` : la première création, arrêtée juste
/// avant le `POST`, occupe déjà la place (EXF-RTM-007).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_007_second_creation_refused_while_first_is_held_before_its_post() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.hold_creates();
    b.pilot.create(t4()).await.unwrap();
    eventually("POST au point d'arrêt", || b.colab.creates_reached() == 1).await;
    let err = b.pilot.create(t4()).await.unwrap_err();
    assert_eq!(err.code(), Some("MAX_RUNTIMES"), "{err}");
    assert_eq!(b.colab.creates_reached(), 1);
    b.colab.release_creates();
    eventually("POST", || b.colab.create_calls() == 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    creates(&b, 1).await;
    b.shutdown().await;
}

/// Revérification à l'engagement : le plafond journalier atteint pendant
/// la confirmation bloque la création (06 §2 étape 1).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_013_daily_cap_reached_during_confirmation_blocks_the_creation() {
    let mut set = settings();
    set.daily_cap_cu = 2.0;
    set.idle_timeout = Duration::from_secs(240 * 60);
    let (b, clock) = Bench::sim(set);
    b.colab.add_runtime("notebook-x", a100());
    b.pilot.reconcile().await.unwrap();
    b.confirm.hold();
    let p = b.pilot.clone();
    let task = tokio::spawn(async move { p.create(a100()).await });
    eventually("confirmation ouverte", || !b.confirm.asked().is_empty()).await;
    // 20 min d'A100 discovered : 2,72 CU, plafond de 2 atteint.
    clock.advance(Duration::from_secs(20 * 60));
    b.confirm.release();
    let err = task.await.unwrap().unwrap_err();
    assert!(
        matches!(
            err,
            PilotError::Refused(CreateRefusal::DailyCapReached { .. })
        ),
        "{err:?}"
    );
    creates(&b, 0).await;
    b.shutdown().await;
}

/// EXF-RTM-020 cas 6, côté moteur : pas de nouvelle tentative avant 2 min
/// en `stopping`, une nouvelle tentative après.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_020_case_6_engine_retries_delete_only_after_2_min_in_stopping() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.fail_next_delete(ColabError::Unavailable {
        http_status: Some(503),
    });
    b.pilot.stop(&id).await.unwrap();
    b.until("stop_failed", {
        let id = id.clone();
        move |s| s.runtime(&id).is_some_and(|r| r.stop_failed.is_some())
    })
    .await;
    clock.advance(Duration::from_secs(119));
    b.pilot.reconcile().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(b.colab.delete_calls().len(), 1, "avant 2 min : rien");
    clock.advance(Duration::from_secs(2));
    b.pilot.reconcile().await.unwrap();
    b.until("stopped", state_is(&id, RuntimeState::Stopped))
        .await;
    assert_eq!(b.colab.delete_calls().len(), 2);
    b.shutdown().await;
}
