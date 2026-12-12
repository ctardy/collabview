//! Garde-fous de coût (06 §4) sur horloge simulée : inactivité, plafonds,
//! arrêt préventif, arrêt d'urgence, échecs de suppression.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::time::Duration;

use collabview_core::colab::ColabError;
use collabview_core::expiry::{ExpirySource, RefreshExpiry};
use collabview_core::guard::{CreateRefusal, GuardEventKind, GuardReason};
use collabview_core::ports::Clock;
use collabview_core::runtime::StopReason;
use collabview_core::state::RuntimeState;
use collabview_engine::pilot::{AuthStatus, PilotError, StopOutcome};
use collabview_testkit::logs::LogCapture;
use pilot_support::{Bench, advance_with_ticks, settings, t4, tpu};
use tracing::Level;

const S30: Duration = Duration::from_secs(30);

fn state_is(
    id: &collabview_core::RuntimeId,
    st: RuntimeState,
) -> impl Fn(&collabview_engine::pilot::PilotSnapshot) -> bool {
    let id = id.clone();
    move |s| s.runtime(&id).is_some_and(|r| r.record.state == st)
}

// --- EXF-CST-010 -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_010_idle_stop_at_31_min_and_cancel_resets_last_activity() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    // 30 min sans activité : compte à rebours de 60 s, pas encore d'arrêt.
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(30 * 60), S30).await;
    let rt = b.rt(&id).await;
    assert_eq!(rt.record.state, RuntimeState::Ready);
    let cd = rt.countdown.expect("compte à rebours visible");
    assert_eq!(cd.reason, GuardReason::Idle);
    assert_eq!(cd.remaining, Duration::from_secs(60));
    // 31 min : arrêt.
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(60), S30).await;
    let s = b
        .until("stopped", state_is(&id, RuntimeState::Stopped))
        .await;
    assert_eq!(
        s.runtime(&id).unwrap().record.stop_reason,
        Some(StopReason::Idle)
    );
    assert_eq!(b.colab.delete_calls(), vec![id.as_str().to_owned()]);

    // Annulation pendant le compte à rebours : last_activity_at = maintenant.
    let id2 = b.ready(t4()).await;
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(30 * 60), S30).await;
    assert!(b.rt(&id2).await.countdown.is_some());
    clock.advance(S30);
    b.pilot.cancel_countdown(&id2).await.unwrap();
    let rt = b.rt(&id2).await;
    assert_eq!(rt.record.last_activity_at, clock.now());
    assert!(rt.countdown.is_none());
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(5 * 60), S30).await;
    assert_eq!(b.rt(&id2).await.record.state, RuntimeState::Ready);
    b.shutdown().await;
}

/// Réfuteur : compte à rebours annulé à la dernière seconde → aucun arrêt ;
/// annulation après l'échéance → refusée, l'arrêt suit son cours.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_countdown_cancelled_at_the_last_second() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(30 * 60), S30).await;
    assert!(b.rt(&id).await.countdown.is_some());
    clock.advance(Duration::from_millis(59_999));
    b.pilot.cancel_countdown(&id).await.unwrap();
    clock.advance(Duration::from_secs(2));
    b.pilot.tick().await.unwrap();
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Ready);

    // Nouvelle échéance : la passe des garde-fous arrive avant l'annulation.
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(30 * 60), S30).await;
    clock.advance(Duration::from_secs(60));
    b.pilot.tick().await.unwrap();
    let err = b.pilot.cancel_countdown(&id).await.unwrap_err();
    assert!(matches!(err, PilotError::NoCountdown(_)), "{err:?}");
    b.until("stopped", state_is(&id, RuntimeState::Stopped))
        .await;
    b.shutdown().await;
}

/// Réfuteur : l'heure murale saute (−10 min, +3 h) : ni le compte à rebours
/// ni l'inactivité ne bougent (horloge monotone, EXF-DAT-007).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_wall_clock_jump_changes_neither_countdown_nor_idle() {
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    clock.jump_wall(time::Duration::hours(3));
    b.pilot.tick().await.unwrap();
    assert!(
        b.rt(&id).await.countdown.is_none(),
        "+3 h murales ne sont pas de l'inactivité"
    );
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(30 * 60), S30).await;
    let before = b.rt(&id).await.countdown.unwrap().remaining;
    clock.jump_wall(time::Duration::minutes(-10));
    b.pilot.tick().await.unwrap();
    assert_eq!(b.rt(&id).await.countdown.unwrap().remaining, before);
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Ready);
    b.shutdown().await;
}

// --- EXF-CST-017 -------------------------------------------------------------------

// Fil unique : la capture des journaux est propre au fil du test.
#[tokio::test]
async fn exf_cst_017_idle_stop_is_logged_info_and_recorded_with_measured_values() {
    let (logs, _guard) = LogCapture::install();
    let (b, clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(31 * 60), S30).await;
    let s = b
        .until("stopped", state_is(&id, RuntimeState::Stopped))
        .await;
    let ev = s.events_of(GuardEventKind::IdleStop);
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].runtime_id.as_ref(), Some(&id));
    assert_eq!(ev[0].detail("idle_minutes"), Some("31"));
    assert_eq!(ev[0].detail("threshold"), Some("30"));
    let entries: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|e| e.field("kind") == Some("idle_stop"))
        .collect();
    assert_eq!(entries.len(), 1, "{}", logs.text());
    assert_eq!(entries[0].level, Level::INFO);
    assert_eq!(entries[0].field("runtime_id"), Some(id.as_str()));
    let detail = entries[0].field("detail").unwrap();
    assert!(
        detail.contains("idle_minutes=31") && detail.contains("threshold=30"),
        "{detail}"
    );
    b.shutdown().await;
}

// --- EXF-CST-012 -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_012_session_cap_alert_at_80_percent_stop_at_100_unless_raised() {
    let mut set = settings();
    set.session_cap_cu = 1.24; // une heure de T4
    set.idle_timeout = Duration::from_secs(240 * 60);
    let (b, clock) = Bench::sim(set);
    let id = b.ready(t4()).await;
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(47 * 60), S30).await;
    assert!(
        b.pilot
            .snapshot()
            .events_of(GuardEventKind::SessionCapAlert)
            .is_empty()
    );
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(90), S30).await;
    assert_eq!(
        b.pilot
            .snapshot()
            .events_of(GuardEventKind::SessionCapAlert)
            .len(),
        1,
        "alerte à 80 %"
    );
    assert!(b.rt(&id).await.cap_alert);
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(11 * 60 + 30), S30).await;
    let cd = b.rt(&id).await.countdown.expect("compte à rebours à 100 %");
    assert_eq!(cd.reason, GuardReason::SessionCap);
    // Sans relèvement, l'annulation est refusée ; l'arrêt suit.
    assert!(matches!(
        b.pilot.cancel_countdown(&id).await.unwrap_err(),
        PilotError::CountdownNeedsCapRaise(_)
    ));
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(60), S30).await;
    let s = b
        .until("stopped", state_is(&id, RuntimeState::Stopped))
        .await;
    assert_eq!(
        s.runtime(&id).unwrap().record.stop_reason,
        Some(StopReason::SessionCap)
    );
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_012_raising_the_cap_during_the_countdown_prevents_the_stop() {
    let mut set = settings();
    set.session_cap_cu = 1.24;
    set.idle_timeout = Duration::from_secs(240 * 60);
    let (b, clock) = Bench::sim(set);
    let id = b.ready(t4()).await;
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(60 * 60), S30).await;
    assert!(b.rt(&id).await.countdown.is_some());
    // Relèvement confirmé nativement (ENF-SEC-008) et enregistré.
    b.pilot.raise_session_cap(&id, 3.0).await.unwrap();
    assert_eq!(
        b.confirm.asked().last().unwrap().message_key,
        "confirm.raise_session_cap"
    );
    let s = b.pilot.snapshot();
    let raised = s.events_of(GuardEventKind::SessionCapRaised);
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].detail("new_cap_cu"), Some("3"));
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(5 * 60), S30).await;
    let rt = b.rt(&id).await;
    assert_eq!(rt.record.state, RuntimeState::Ready);
    assert_eq!(rt.session_cap_cu, Some(3.0));
    // Relèvement refusé : plafond inchangé.
    b.confirm.then(false);
    assert_eq!(
        b.pilot.raise_session_cap(&id, 5.0).await.unwrap_err(),
        PilotError::NotConfirmed
    );
    assert_eq!(b.rt(&id).await.session_cap_cu, Some(3.0));
    b.shutdown().await;
}

// --- EXF-CST-013 -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_013_daily_cap_blocks_creation_and_stops_app_runtimes_not_discovered() {
    let mut set = settings();
    set.daily_cap_cu = 2.0;
    set.idle_timeout = Duration::from_secs(240 * 60);
    set.max_app_runtimes = 2;
    let (b, clock) = Bench::sim(set);
    let app = b.ready(t4()).await;
    b.colab.add_runtime("notebook-tiers", t4());
    // Somme partielle : un discovered au taux inconnu (06 §3).
    b.colab.add_runtime("notebook-tpu", tpu());
    b.pilot.reconcile().await.unwrap();
    let disc = pilot_support::rid("notebook-tiers");
    // Deux T4 (2,48 CU/h, discovered compris) : 2 CU vers 48,4 min.
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(49 * 60), S30).await;
    let s = b.pilot.snapshot();
    assert!(s.daily_cap_reached, "{:?}", s.daily);
    assert!(s.daily.is_partial(), "somme partielle : {:?}", s.daily);
    assert_eq!(
        s.runtime(&app).unwrap().countdown.unwrap().reason,
        GuardReason::DailyCap
    );
    assert!(s.runtime(&disc).unwrap().countdown.is_none());
    let err = b.pilot.create(t4()).await.unwrap_err();
    assert!(
        matches!(
            err,
            PilotError::Refused(CreateRefusal::DailyCapReached { .. })
        ),
        "{err:?}"
    );
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(60), S30).await;
    let s = b
        .until("stopped", state_is(&app, RuntimeState::Stopped))
        .await;
    assert_eq!(
        s.runtime(&app).unwrap().record.stop_reason,
        Some(StopReason::DailyCap)
    );
    let stop = s.events_of(GuardEventKind::DailyCapStop);
    assert_eq!(stop.len(), 1);
    assert_eq!(stop[0].detail("partial"), Some("true"));
    assert_eq!(s.runtime(&disc).unwrap().record.state, RuntimeState::Ready);
    assert_eq!(b.colab.create_calls(), 1);
    b.shutdown().await;
}

// --- EXF-CST-018 -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_018_preventive_stop_30_min_before_expiry_reconnection_cancels() {
    let mut set = settings();
    set.idle_timeout = Duration::from_secs(240 * 60);
    set.max_app_runtimes = 2;
    let (b, clock) = Bench::sim(set);
    let t0 = clock.now();
    let expiry = |at| AuthStatus::Connected {
        full: true,
        expiry: RefreshExpiry::Known {
            at,
            source: ExpirySource::TokenResponse,
        },
    };
    // Expiration à T = t0 + 2 h ; la création (fin estimée t0 + 1 h) passe.
    b.pilot
        .set_auth(expiry(t0 + Duration::from_secs(2 * 3600)))
        .unwrap();
    let id = b.ready(t4()).await;
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(89 * 60), S30).await;
    assert!(b.rt(&id).await.countdown.is_none());
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(60), S30).await;
    assert_eq!(
        b.rt(&id).await.countdown.unwrap().reason,
        GuardReason::Preventive,
        "à T−30 min"
    );
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(60), S30).await;
    let s = b
        .until("stopped", state_is(&id, RuntimeState::Stopped))
        .await;
    assert_eq!(s.events_of(GuardEventKind::PreventiveStop).len(), 1);
    assert_eq!(
        s.runtime(&id).unwrap().record.stop_reason,
        Some(StopReason::Preventive)
    );

    // Reconnexion pendant le compte à rebours : aucun arrêt.
    let id2 = b.ready(t4()).await;
    b.pilot.tick().await.unwrap();
    assert_eq!(
        b.rt(&id2).await.countdown.unwrap().reason,
        GuardReason::Preventive
    );
    b.pilot
        .set_auth(expiry(clock.now() + Duration::from_secs(7 * 86_400)))
        .unwrap();
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(5 * 60), S30).await;
    let rt = b.rt(&id2).await;
    assert!(rt.countdown.is_none());
    assert_eq!(rt.record.state, RuntimeState::Ready);
    b.shutdown().await;
}

// --- EXF-RTM-008 -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_008_discovered_is_never_stopped_automatically_manual_stop_asks() {
    let (b, clock) = Bench::sim(settings());
    b.colab.add_runtime("notebook-tiers", t4());
    b.pilot.reconcile().await.unwrap();
    let disc = pilot_support::rid("notebook-tiers");
    advance_with_ticks(&b.pilot, &clock, Duration::from_secs(2 * 3600), S30).await;
    let rt = b.rt(&disc).await;
    assert_eq!(
        rt.record.state,
        RuntimeState::Ready,
        "inactif 2 h, toujours actif"
    );
    assert!(rt.countdown.is_none());
    assert!(b.colab.delete_calls().is_empty());
    // Arrêt manuel : dialogue natif ; refus → rien.
    b.confirm.then(false);
    assert_eq!(
        b.pilot.stop(&disc).await.unwrap_err(),
        PilotError::NotConfirmed
    );
    assert_eq!(
        b.confirm.asked()[0].message_key,
        "confirm.runtime_stop_discovered"
    );
    assert!(b.colab.delete_calls().is_empty());
    b.pilot.stop(&disc).await.unwrap();
    b.until("stopped", state_is(&disc, RuntimeState::Stopped))
        .await;
    assert_eq!(b.colab.delete_calls(), vec!["notebook-tiers".to_owned()]);
    b.shutdown().await;
}

// --- EXF-CST-016 (partiel : bandeau = écran) ---------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_cst_016_delete_failure_and_lost_auth_are_announced() {
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.fail_next_delete(ColabError::Unavailable {
        http_status: Some(503),
    });
    b.pilot.stop(&id).await.unwrap();
    let s = b
        .until("stop_failed", {
            let id = id.clone();
            move |s| s.runtime(&id).is_some_and(|r| r.stop_failed.is_some())
        })
        .await;
    assert_eq!(s.runtime(&id).unwrap().record.state, RuntimeState::Stopping);
    assert_eq!(s.events_of(GuardEventKind::StopFailed).len(), 1);
    // Garde-fous aveugles : reconnexion nécessaire.
    b.pilot.set_auth(AuthStatus::ReauthRequired).unwrap();
    let s = b.until("guards_blind", |s| s.guards_blind.is_some()).await;
    assert_eq!(s.events_of(GuardEventKind::GuardsBlind).len(), 1);
    b.shutdown().await;
}

// --- EXF-CST-014 (partiel : bouton et affichage = écran) ------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn partial_cst_014_emergency_stops_every_app_runtime_in_parallel_and_reports_each() {
    let mut set = settings();
    set.max_app_runtimes = 3;
    let (b, _clock) = Bench::sim(set);
    let ids = [
        b.ready(t4()).await,
        b.ready(t4()).await,
        b.ready(t4()).await,
    ];
    b.colab.add_runtime("notebook-tiers", t4());
    b.pilot.reconcile().await.unwrap();
    b.colab.hold_deletes();
    b.colab.fail_next_delete(ColabError::Unavailable {
        http_status: Some(503),
    });
    let p = b.pilot.clone();
    let started = std::time::Instant::now();
    let task = tokio::spawn(async move { p.emergency_stop().await });
    // Les 3 suppressions sont émises avant qu'aucune n'ait répondu.
    for _ in 0..400 {
        if b.colab.delete_calls().len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(b.colab.delete_calls().len(), 3, "en parallèle");
    b.colab.release_deletes();
    let report = task.await.unwrap().unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(report.results.len(), 3);
    let failed: Vec<_> = report
        .results
        .iter()
        .filter(|(_, o)| matches!(o, StopOutcome::Failed(_)))
        .collect();
    assert_eq!(failed.len(), 1, "un échec, affiché : {report:?}");
    assert_eq!(
        report.discovered,
        vec![pilot_support::rid("notebook-tiers")]
    );
    assert!(
        !b.colab
            .delete_calls()
            .contains(&"notebook-tiers".to_owned())
    );
    assert_eq!(
        b.pilot
            .snapshot()
            .events_of(GuardEventKind::Emergency)
            .len(),
        3
    );
    // Nouvelle tentative pour l'échec.
    let failed_id = failed[0].0.clone();
    b.pilot.emergency_stop().await.unwrap();
    for id in &ids {
        b.until("stopped", state_is(id, RuntimeState::Stopped))
            .await;
    }
    assert_eq!(
        b.rt(&failed_id).await.record.stop_reason,
        Some(StopReason::Emergency)
    );
    b.shutdown().await;
}

// --- ENF-CNC-003 : borne, journal ERROR et événement en mémoire. La relecture ----
// --- au redémarrage est prouvée par enf_cnc_003_… (pilot_store.rs). ------------

// Fil unique : la capture des journaux est propre au fil du test.
#[tokio::test]
async fn partial_cnc_003_exit_stop_is_bounded_and_reports_each_failure() {
    let (logs, _guard) = LogCapture::install();
    let (b, _clock) = Bench::sim(settings());
    let id = b.ready(t4()).await;
    b.colab.hang_deletes(Duration::from_secs(3600));
    let started = std::time::Instant::now();
    let report = b
        .pilot
        .stop_all_for_exit(Duration::from_millis(300))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(report.results, vec![(id.clone(), StopOutcome::TimedOut)]);
    let s = b.pilot.snapshot();
    let ev = s.events_of(GuardEventKind::StopFailed);
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].runtime_id.as_ref(), Some(&id));
    assert!(
        logs.entries()
            .iter()
            .any(|e| e.level == Level::ERROR && e.field("runtime_id") == Some(id.as_str())),
        "{}",
        logs.text()
    );
    b.shutdown().await;
}
