//! Réconciliation (06 §5) et reprise après redémarrage (EXF-RTM-003) sur
//! le faux Colab en mémoire.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::sync::Arc;
use std::time::Duration;

use collabview_core::RuntimeId;
use collabview_core::colab::{ColabError, RuntimeSpecKey};
use collabview_core::cost::CuRate;
use collabview_core::guard::GuardEventKind;
use collabview_core::ports::Clock as _;
use collabview_core::runtime::{Origin, RuntimeRecord, StopReason};
use collabview_core::state::RuntimeState;
use collabview_engine::pilot::{
    BlindCause, Notice, PilotError, PilotSnapshot, PilotStart, UnknownRun,
};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::pilot::{ColabCall, CreateScript};
use pilot_support::{Bench, TokioClock, advance_with_ticks, rid, settings, t4};
use uuid::Uuid;

const S30: Duration = Duration::from_secs(30);
const MINE: &str = "cv-abcd1234-01jz000000000000000000000a";
const MINE2: &str = "cv-abcd1234-01jz000000000000000000000b";
const OTHER_INSTALL: &str = "cv-zzzz9999-01jz000000000000000000000c";

fn state_is(id: &RuntimeId, st: RuntimeState) -> impl Fn(&PilotSnapshot) -> bool {
    let id = id.clone();
    move |s| s.runtime(&id).is_some_and(|r| r.record.state == st)
}

fn record(
    id: &str,
    state: RuntimeState,
    requested_at: time::UtcDateTime,
    key: RuntimeSpecKey,
) -> RuntimeRecord {
    let mut r = RuntimeRecord::requested(
        rid(id),
        key,
        Uuid::from_u128(0xabc),
        requested_at,
        Some(CuRate::new(1.24).unwrap()),
        false,
    );
    r.state = state;
    r
}

/// Démarrage « après redémarrage » : enregistrements lus en base.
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

// --- EXF-RTM-020 : un test par cas ---------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_020_case_1_known_remote_and_active_local_is_kept() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    let before = b.sessions.requests();
    b.pilot.reconcile().await.unwrap();
    let rt = b.rt(&id).await;
    assert_eq!(rt.record.state, RuntimeState::Ready);
    assert_eq!(b.sessions.requests(), before, "aucune sonde Jupyter");
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_020_case_2_unknown_with_this_installation_prefix_is_reclassified_app() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.add_runtime(MINE, t4());
    b.pilot.reconcile().await.unwrap();
    let rt = b.rt(&rid(MINE)).await;
    assert_eq!(rt.record.origin, Origin::App);
    assert_eq!(
        b.pilot
            .snapshot()
            .events_of(GuardEventKind::Reclassified)
            .len(),
        1
    );
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_020_case_3_remote_present_local_requested_or_failed_is_attached() {
    let now = test_epoch();
    let requested = record(MINE, RuntimeState::Requested, now, t4());
    let mut failed = record(
        MINE2,
        RuntimeState::Failed,
        now - Duration::from_secs(3 * 86_400),
        t4(),
    );
    failed.stop_reason = Some(StopReason::CreationFailed);
    let (b, _clock) = restart(vec![requested, failed]);
    b.colab.add_runtime(MINE, t4());
    b.colab.add_runtime(MINE2, t4());
    b.pilot.reconcile().await.unwrap();
    b.until(
        "requested → ready",
        state_is(&rid(MINE), RuntimeState::Ready),
    )
    .await;
    b.until("failed → ready", state_is(&rid(MINE2), RuntimeState::Ready))
        .await;
    assert_eq!(b.colab.create_calls(), 0);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_020_case_4_other_prefix_is_discovered_with_notice() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.add_runtime("notebook-x", t4());
    b.colab.add_runtime(OTHER_INSTALL, t4());
    b.pilot.reconcile().await.unwrap();
    let s = b.pilot.snapshot();
    for id in ["notebook-x", OTHER_INSTALL] {
        let rt = s.runtime(&rid(id)).unwrap();
        assert_eq!(rt.record.origin, Origin::Discovered, "{id}");
        assert_eq!(rt.record.requested_at, None, "date inconnue : coût minimum");
        assert!(s.notices.contains(&Notice::Discovered(rid(id))));
    }
    assert!(s.runtime(&rid(OTHER_INSTALL)).unwrap().other_installation);
    assert!(!s.runtime(&rid("notebook-x")).unwrap().other_installation);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_020_case_5_active_local_absent_remote_is_lost() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.kill_runtime(id.as_str());
    b.pilot.reconcile().await.unwrap();
    let rt = b.rt(&id).await;
    assert_eq!(rt.record.state, RuntimeState::Lost);
    assert_eq!(rt.record.stop_reason, Some(StopReason::External));
    assert!(
        b.pilot
            .snapshot()
            .notices
            .contains(&Notice::Lost(id.clone()))
    );
    assert!(b.colab.delete_calls().is_empty());
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_020_case_6_stopping_for_more_than_2_min_retries_delete_then_stop_failed() {
    let now = test_epoch();
    let mut stopping = record(
        MINE,
        RuntimeState::Stopping,
        now - Duration::from_secs(3600),
        t4(),
    );
    stopping.stop_reason = Some(StopReason::User);
    stopping.last_activity_at = now - Duration::from_secs(3 * 60);
    let (b, _clock) = restart(vec![stopping]);
    b.colab.add_runtime(MINE, t4());
    b.colab.fail_next_delete(ColabError::Unavailable {
        http_status: Some(503),
    });
    b.pilot.reconcile().await.unwrap();
    let s = b
        .until("stop_failed", |s| {
            s.runtime(&rid(MINE))
                .is_some_and(|r| r.stop_failed.is_some())
        })
        .await;
    assert_eq!(s.events_of(GuardEventKind::StopFailed).len(), 1);
    assert_eq!(b.colab.delete_calls(), vec![MINE.to_owned()]);
    b.shutdown().await;
}

// --- EXF-RTM-009 -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_009_restored_base_reclassifies_this_installation_other_stays_discovered() {
    // (a) base restaurée sans la ligne d'un runtime cv-<ici>- actif.
    let (b, clock) = restart(vec![]);
    b.colab.add_runtime(MINE, t4());
    b.colab.add_runtime(OTHER_INSTALL, t4());
    b.pilot.reconcile().await.unwrap();
    let s = b.pilot.snapshot();
    assert_eq!(s.runtime(&rid(MINE)).unwrap().record.origin, Origin::App);
    let ev = s.events_of(GuardEventKind::Reclassified);
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].runtime_id.as_ref(), Some(&rid(MINE)));
    // (b) cv-<autre>- : discovered, jamais arrêté automatiquement.
    let other = s.runtime(&rid(OTHER_INSTALL)).unwrap();
    assert_eq!(other.record.origin, Origin::Discovered);
    assert!(
        other.other_installation,
        "libellé « créé par une autre installation »"
    );
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(2 * 3600), S30).await;
    assert_eq!(
        b.rt(&rid(OTHER_INSTALL)).await.record.state,
        RuntimeState::Ready
    );
    assert!(!b.colab.delete_calls().contains(&OTHER_INSTALL.to_owned()));
    b.shutdown().await;
}

// --- EXF-RTM-003 : reprise d'un requested -------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_003_a_known_finished_operation_gives_starting() {
    let now = test_epoch();
    let mut rec = record(
        MINE,
        RuntimeState::Requested,
        now - Duration::from_secs(60),
        t4(),
    );
    rec.operation_name = Some("operations/pre-1".to_owned());
    let (b, _clock) = restart(vec![rec]);
    let op = b.colab.preexisting_creation(MINE, t4(), 0xabc);
    assert_eq!(op, "operations/pre-1");
    b.pilot.reconcile().await.unwrap();
    b.until("ready", state_is(&rid(MINE), RuntimeState::Ready))
        .await;
    assert_eq!(
        b.colab.create_calls(),
        0,
        "résolu par l'opération, aucun POST"
    );
    assert!(b.colab.calls().contains(&ColabCall::Wait(op)));
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_003_b_crash_before_operation_name_replays_same_post_no_second_runtime() {
    let now = test_epoch();
    let rec = record(
        MINE,
        RuntimeState::Requested,
        now - Duration::from_secs(30),
        t4(),
    );
    let (b, _clock) = restart(vec![rec]);
    // Le POST du processus précédent a abouti ; le runtime n'est pas encore
    // visible dans la liste.
    b.colab.preexisting_creation(MINE, t4(), 0xabc);
    b.pilot.reconcile().await.unwrap();
    b.until("ready", state_is(&rid(MINE), RuntimeState::Ready))
        .await;
    let creates: Vec<_> = b
        .colab
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            ColabCall::Create { id, request_id } => Some((id, request_id)),
            _ => None,
        })
        .collect();
    assert_eq!(
        creates,
        vec![(MINE.to_owned(), 0xabc)],
        "même requestId, même runtimeId"
    );
    assert_eq!(
        b.colab.runtime_ids(),
        vec![MINE.to_owned()],
        "aucun second runtime"
    );
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_003_c_replay_error_gives_failed_and_delete() {
    let now = test_epoch();
    let rec = record(
        MINE,
        RuntimeState::Requested,
        now - Duration::from_secs(30),
        t4(),
    );
    let (b, _clock) = restart(vec![rec]);
    b.colab.script_create(CreateScript::Refuse {
        reason: "NO_RUNTIMES".to_owned(),
    });
    b.pilot.reconcile().await.unwrap();
    b.until("failed", state_is(&rid(MINE), RuntimeState::Failed))
        .await;
    for _ in 0..200 {
        if b.colab.delete_calls().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    assert_eq!(b.colab.delete_calls(), vec![MINE.to_owned()]);
    assert_eq!(b.colab.create_calls(), 1);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_003_d_three_day_old_requested_absent_gives_failed_with_zero_create() {
    let now = test_epoch();
    let rec = record(
        MINE,
        RuntimeState::Requested,
        now - Duration::from_secs(3 * 86_400),
        t4(),
    );
    let (b, _clock) = restart(vec![rec]);
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.rt(&rid(MINE)).await.record.state, RuntimeState::Failed);
    assert_eq!(b.colab.create_calls(), 0);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_003_e_in_window_but_daily_cap_reached_zero_create_resolution_by_list() {
    let now = test_epoch();
    let rec = record(
        MINE,
        RuntimeState::Requested,
        now - Duration::from_secs(30),
        t4(),
    );
    // Consommation du jour : un T4 arrêté qui a tourné 30 h... borné au
    // jour local : plafond de 30 CU atteint avec un A100 de 4 h.
    let mut spent = record(
        MINE2,
        RuntimeState::Stopped,
        now - Duration::from_secs(4 * 3600),
        t4(),
    );
    spent.rate = Some(CuRate::new(8.16).unwrap());
    spent.stopped_at = Some(now);
    let clock = SimClock::new(test_epoch());
    let b = Bench::start(
        Arc::new(clock.clone()),
        settings(),
        PilotStart {
            records: vec![rec, spent],
            events: Vec::new(),
            closed_at: None,
            read_only: None,
        },
    );
    b.pilot.tick().await.unwrap();
    assert!(b.pilot.snapshot().daily_cap_reached);
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.colab.create_calls(), 0, "aucun rejeu");
    assert_eq!(
        b.rt(&rid(MINE)).await.record.state,
        RuntimeState::Requested,
        "404 ≠ failed dans la fenêtre"
    );
    // Le runtime apparaît : résolution par la liste.
    b.colab.add_runtime(MINE, t4());
    b.pilot.reconcile().await.unwrap();
    b.until("ready", state_is(&rid(MINE), RuntimeState::Ready))
        .await;
    assert_eq!(b.colab.create_calls(), 0);
    b.shutdown().await;
}

// --- EXF-RTM-022 ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_022_one_hour_without_run_makes_zero_jupyter_request() {
    let mut set = settings();
    set.idle_timeout = Duration::from_secs(240 * 60);
    let clock = SimClock::new(test_epoch());
    let b = Bench::start(Arc::new(clock.clone()), set, PilotStart::default());
    b.ready(t4()).await;
    b.colab.add_runtime("notebook-x", t4());
    let before = b.sessions.requests();
    for _ in 0..60 {
        clock.advance(Duration::from_secs(60));
        b.pilot.reconcile().await.unwrap();
        b.pilot.tick().await.unwrap();
    }
    assert_eq!(
        b.sessions.requests(),
        before,
        "aucune requête Jupyter en 1 h sans run"
    );
    assert_eq!(b.colab.list_calls(), 60);
    b.shutdown().await;
}

// --- EXF-RTM-010 (partiel : bandeau = écran) ------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_010_reclassified_with_unknown_run_suspends_idle_after_single_read() {
    let (b, clock) = restart(vec![]);
    b.colab.add_runtime(MINE, t4());
    b.sessions.put_file(
        MINE,
        "content/collabview/runs/r1/status.json",
        br#"{"pid": 12, "pgid": 12, "started_at": "x"}"#,
    );
    b.sessions.put_file(
        MINE,
        "content/collabview/runs/r0/status.json",
        br#"{"exit_code": 0, "ended_at": "x"}"#,
    );
    b.pilot.reconcile().await.unwrap();
    b.until("scan", |s| {
        s.runtime(&rid(MINE))
            .is_some_and(|r| r.unknown_run == UnknownRun::Running)
    })
    .await;
    let reads = b.sessions.requests();
    assert_eq!(reads, 3, "une liste + deux status.json");
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(31 * 60), S30).await;
    for _ in 0..3 {
        b.pilot.reconcile().await.unwrap();
    }
    let rt = b.rt(&rid(MINE)).await;
    assert_eq!(rt.record.state, RuntimeState::Ready, "aucun arrêt à 31 min");
    assert_eq!(b.sessions.requests(), reads, "lecture unique");
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_010_reclassified_without_run_gets_normal_idle_stop() {
    let (b, clock) = restart(vec![]);
    b.colab.add_runtime(MINE, t4());
    b.sessions.put_file(
        MINE,
        "content/collabview/runs/r0/status.json",
        br#"{"exit_code": 0}"#,
    );
    b.pilot.reconcile().await.unwrap();
    b.until("scan", |s| {
        s.runtime(&rid(MINE))
            .is_some_and(|r| r.unknown_run == UnknownRun::None)
    })
    .await;
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(31 * 60), S30).await;
    b.until("stopped", state_is(&rid(MINE), RuntimeState::Stopped))
        .await;
    b.shutdown().await;
}

/// EXF-RTM-010 et 06 §5 (décision du 2026-12-12) : la clé de la
/// confirmation d'un arrêt demandé vient de la raison rendue par l'acteur,
/// jamais d'une relecture de l'instantané. Lecture en échec → confirmation
/// d'un run inconnu ; `discovered` → confirmation d'un `discovered`. Refus
/// → aucun `delete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_010_stop_confirmation_key_follows_the_reason_of_the_actor() {
    let (b, _clock) = restart(vec![]);
    b.colab.add_runtime(MINE, t4());
    b.colab.add_runtime("notebook-x", t4());
    b.sessions.put_file(
        MINE,
        "content/collabview/runs/r1/status.json",
        b"pas du json",
    );
    b.pilot.reconcile().await.unwrap();
    b.until("lecture en échec", |s| {
        s.runtime(&rid(MINE))
            .is_some_and(|r| matches!(r.unknown_run, UnknownRun::ScanFailed(_)))
    })
    .await;
    b.confirm.then(false);
    assert_eq!(
        b.pilot.stop(&rid(MINE)).await.unwrap_err(),
        PilotError::NotConfirmed
    );
    b.confirm.then(false);
    assert_eq!(
        b.pilot.stop(&rid("notebook-x")).await.unwrap_err(),
        PilotError::NotConfirmed
    );
    let keys: Vec<String> = b
        .confirm
        .asked()
        .into_iter()
        .map(|r| r.message_key)
        .collect();
    assert_eq!(
        keys,
        vec![
            "confirm.runtime_stop_unknown_run".to_owned(),
            "confirm.runtime_stop_discovered".to_owned()
        ]
    );
    assert!(b.colab.delete_calls().is_empty());
    b.shutdown().await;
}

/// 06 §5 (décision du 2026-12-12) : le bandeau `UNKNOWN_RUN_SCAN_FAILED`
/// ne vaut que pour une lecture en échec qui suspend encore l'arrêt à
/// l'inactivité : jamais pour un runtime `unreachable`, ni après une
/// lecture réussie (`None`, `Running`) ou pendant une relecture
/// (`Checking`). La confirmation d'arrêt suit la même règle pour une
/// lecture en échec.
#[test]
fn partial_rtm_010_scan_failure_is_signalled_only_while_idle_stop_stays_suspended() {
    let failed = UnknownRun::ScanFailed("x".to_owned());
    assert!(failed.signals_scan_failure(RuntimeState::Ready));
    assert!(failed.signals_scan_failure(RuntimeState::Busy));
    assert!(!failed.signals_scan_failure(RuntimeState::Unreachable));
    for other in [
        UnknownRun::NotChecked,
        UnknownRun::Checking,
        UnknownRun::None,
        UnknownRun::Running,
    ] {
        assert!(
            !other.signals_scan_failure(RuntimeState::Ready),
            "{other:?}"
        );
    }
    assert!(failed.asks_stop_confirmation(RuntimeState::Ready));
    assert!(!failed.asks_stop_confirmation(RuntimeState::Unreachable));
    assert!(UnknownRun::Running.asks_stop_confirmation(RuntimeState::Ready));
    assert!(!UnknownRun::None.asks_stop_confirmation(RuntimeState::Ready));
}

// --- EXF-RTM-021, ENF-RES-011, ENF-RES-003, EXF-RTM-031 (partiels) --------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_021_snapshot_says_not_yet_reconciled_until_first_list() {
    let (b, _clock) = Bench::sim(settings());
    b.colab
        .fail_next_list(ColabError::Unavailable { http_status: None });
    assert!(!b.pilot.snapshot().first_reconcile_done);
    assert!(b.pilot.reconcile().await.is_err());
    assert!(!b.pilot.snapshot().first_reconcile_done);
    b.pilot.reconcile().await.unwrap();
    assert!(b.pilot.snapshot().first_reconcile_done);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_res_011_rate_limited_reconciliation_backs_off_to_10_min_then_resets() {
    let (b, clock) = Bench::sim(settings());
    let mut periods = vec![];
    for _ in 0..5 {
        b.colab.fail_next_list(ColabError::RateLimited);
        let err = b.pilot.reconcile().await.unwrap_err();
        let s = b.pilot.snapshot();
        assert_eq!(
            err,
            PilotError::RateLimited {
                next_attempt: clock.now() + s.reconcile_period
            }
        );
        assert_eq!(s.rate_limited_until, Some(clock.now() + s.reconcile_period));
        periods.push(s.reconcile_period.as_secs());
    }
    assert_eq!(periods, vec![120, 240, 480, 600, 600]);
    b.pilot.reconcile().await.unwrap();
    let s = b.pilot.snapshot();
    assert_eq!(s.reconcile_period, Duration::from_secs(60));
    assert_eq!(s.rate_limited_until, None);
    b.shutdown().await;
}

/// ENF-RES-011, horloge simulée (temps de tokio suspendu) : la tâche
/// `Reconciler` elle-même, 60 s entre deux appels tant que Colab répond,
/// puis 429 permanent (`RateLimited`, rendu par l'adaptateur après toutes
/// les relances d'ENF-COL-001) : les appels s'espacent de 120, 240, 480,
/// puis 600 s ; chaque échec publie l'heure de la prochaine tentative, et
/// la réconciliation demandée rend l'erreur avec cette heure.
#[tokio::test(start_paused = true)]
async fn enf_res_011_permanent_429_spaces_reconciliation_up_to_10_min_with_next_attempt() {
    let clock = TokioClock::new();
    let mut b = Bench::start(Arc::new(clock.clone()), settings(), PilotStart::default());
    let mut calls_at: Vec<u64> = vec![];
    // `rate_limited_until` publié juste après chaque appel.
    let mut published = vec![];
    b.pilot.spawn_reconciler(&mut b.sup);
    let started = clock.monotonic();
    let wall0 = clock.now();
    // Observation à mi-seconde : jamais au même instant qu'un réveil de la
    // tâche (secondes entières), donc sans dépendre de l'ordre des tâches.
    tokio::time::sleep(Duration::from_millis(500)).await;
    while calls_at.len() < 7 {
        if b.colab.list_calls() > calls_at.len() {
            let at = clock.monotonic().saturating_duration_since(started);
            calls_at.push(at.as_secs());
            published.push(b.pilot.snapshot().rate_limited_until);
            if calls_at.len() == 1 {
                // 429 permanent à partir du deuxième appel.
                for _ in 0..50 {
                    b.colab.fail_next_list(ColabError::RateLimited);
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let gaps: Vec<u64> = calls_at.windows(2).map(|w| w[1] - w[0]).collect();
    // 60 s (Colab répond), puis 120 → 240 → 480 → 600 → 600.
    assert_eq!(gaps, vec![60, 120, 240, 480, 600, 600], "{calls_at:?}");
    assert_eq!(published[0], None, "premier appel réussi");
    // Chaque échec publie l'heure de la prochaine tentative, qui est
    // l'heure réelle de l'appel suivant.
    for k in 1..calls_at.len() - 1 {
        assert_eq!(
            published[k],
            Some(wall0 + Duration::from_secs(calls_at[k + 1])),
            "appel {k}"
        );
    }
    // Réconciliation demandée pendant le quota dépassé : erreur avec l'heure
    // de la prochaine tentative possible (période plafonnée à 10 min).
    let err = b.pilot.reconcile().await.unwrap_err();
    assert_eq!(
        err,
        PilotError::RateLimited {
            next_attempt: clock.now() + Duration::from_secs(600)
        }
    );
    assert_eq!(
        b.pilot.snapshot().reconcile_period,
        Duration::from_secs(600)
    );
    b.shutdown().await;
}

/// EXF-CST-016 et ENF-RES-011 (décision du 2026-12-12) : pendant un 429
/// persistant, les garde-fous d'un runtime `app` actif sont aveugles (un
/// seul `GuardEvent` `guards_blind`, même si le quota reste dépassé) ;
/// la première liste réussie les rétablit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_016_persistent_429_makes_guards_blind_until_colab_answers() {
    let (b, _clock) = Bench::sim(settings());
    b.ready(t4()).await;
    assert_eq!(b.pilot.snapshot().guards_blind, None);
    for _ in 0..2 {
        b.colab.fail_next_list(ColabError::RateLimited);
        assert!(matches!(
            b.pilot.reconcile().await,
            Err(PilotError::RateLimited { .. })
        ));
        let s = b.pilot.snapshot();
        assert_eq!(
            s.guards_blind,
            Some(BlindCause::ColabUnreachable(
                ColabError::RateLimited.to_string()
            ))
        );
        assert_eq!(s.events_of(GuardEventKind::GuardsBlind).len(), 1);
    }
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.pilot.snapshot().guards_blind, None);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_res_003_runtime_killed_by_colab_is_lost_with_notification() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.kill_runtime(id.as_str());
    b.pilot.reconcile().await.unwrap();
    let s = b.pilot.snapshot();
    assert_eq!(s.runtime(&id).unwrap().record.state, RuntimeState::Lost);
    assert!(s.notices.contains(&Notice::Lost(id.clone())));
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rtm_031_cost_while_application_was_closed_is_reported() {
    let now = test_epoch();
    let mut rec = record(
        MINE,
        RuntimeState::Ready,
        now - Duration::from_secs(5 * 3600),
        t4(),
    );
    rec.ready_at = Some(now - Duration::from_secs(5 * 3600));
    let clock = SimClock::new(now);
    let b = Bench::start(
        Arc::new(clock.clone()),
        settings(),
        PilotStart {
            records: vec![rec],
            events: Vec::new(),
            closed_at: Some(now - Duration::from_secs(3 * 3600)),
            read_only: None,
        },
    );
    b.colab.add_runtime(MINE, t4());
    b.pilot.reconcile().await.unwrap();
    let s = b.pilot.snapshot();
    let closure = s
        .notices
        .iter()
        .find_map(|n| match n {
            Notice::ClosureCost { id, duration, cu } if id.as_str() == MINE => {
                Some((*duration, *cu))
            }
            _ => None,
        })
        .expect("consommation pendant la fermeture");
    assert_eq!(closure.0, Duration::from_secs(3 * 3600));
    assert!((closure.1.unwrap() - 3.0 * 1.24).abs() < 1e-9);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn emergency_stop_is_followed_by_a_reconciliation() {
    let (b, _clock) = Bench::sim(settings());
    b.ready(t4()).await;
    let lists = b.colab.list_calls();
    b.pilot.emergency_stop().await.unwrap();
    assert_eq!(b.colab.list_calls(), lists + 1);
    b.shutdown().await;
}

// --- ENF-PERF-010 ------------------------------------------------------------

/// ENF-PERF-010, faux Colab, 1 h simulée (temps de tokio en pause, horloge
/// qui le suit) : au repos (aucun run, aucun écran ouvert), avec un runtime
/// `app` prêt et un runtime `discovered` présents, les tâches périodiques
/// du pilotage (réconciliation et garde-fous) font au plus 1 appel
/// `runtimes.list` par minute et **0** appel au runtime (Jupyter). L'arrêt
/// à l'inactivité du runtime `app` (un `delete`, API de contrôle, pas le
/// runtime) intervient pendant l'heure.
#[tokio::test(start_paused = true)]
async fn enf_perf_010_idle_hour_at_most_one_list_per_minute_and_no_runtime_call() {
    let clock = TokioClock::new();
    let mut b = Bench::start(Arc::new(clock.clone()), settings(), PilotStart::default());
    let app = b.ready(t4()).await;
    b.colab.add_runtime("notebook-x", t4());
    let jupyter_before = b.sessions.requests();
    let lists_before = b.colab.list_calls();
    b.pilot.spawn_reconciler(&mut b.sup);
    b.pilot.spawn_cost_guard(&mut b.sup);
    let started = clock.monotonic();
    let mut calls_at: Vec<u64> = vec![];
    // Observation à mi-seconde (jamais à l'instant d'un réveil).
    tokio::time::sleep(Duration::from_millis(500)).await;
    for _ in 0..3600 {
        let seen = b.colab.list_calls() - lists_before;
        assert!(
            seen <= calls_at.len() + 1,
            "plus d'un runtimes.list en une seconde"
        );
        while calls_at.len() < seen {
            calls_at.push(
                clock
                    .monotonic()
                    .saturating_duration_since(started)
                    .as_secs(),
            );
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(
        calls_at.len() >= 50 && calls_at.len() <= 61,
        "{} runtimes.list en 1 h : {calls_at:?}",
        calls_at.len()
    );
    let gaps: Vec<u64> = calls_at.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        gaps.iter().all(|g| *g >= 60),
        "deux runtimes.list à moins d'une minute : {calls_at:?}"
    );
    assert_eq!(
        b.sessions.requests(),
        jupyter_before,
        "appel au runtime pendant le repos"
    );
    // Le runtime `discovered` est vu, jamais arrêté ; le runtime `app` est
    // arrêté pour inactivité.
    let s = b.pilot.snapshot();
    assert_eq!(
        s.runtime(&rid("notebook-x")).map(|r| r.record.origin),
        Some(Origin::Discovered)
    );
    assert_eq!(
        s.runtime(&app).map(|r| r.record.stop_reason),
        Some(Some(StopReason::Idle))
    );
    assert_eq!(b.colab.delete_calls(), vec![app.as_str().to_owned()]);
    b.shutdown().await;
}
