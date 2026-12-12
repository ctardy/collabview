//! Journalisation des transitions par engine (EXF-DAT-005) et durées en
//! cours sur l'horloge monotone (EXF-DAT-007), avec l'horloge simulée.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use collabview_core::DomainError;
use collabview_core::clock::{Countdown, Stopwatch};
use collabview_core::ports::Clock;
use collabview_core::state::{RunState, RuntimeState};
use collabview_engine::timing::persisted_elapsed;
use collabview_engine::transition::transition;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::logs::LogCapture;
use tracing::Level;

#[test]
fn exf_dat_005_illegal_transition_is_logged_as_error_by_engine() {
    let (logs, _guard) = LogCapture::install();
    let id = "cv-abcd1234-01jf0000000000000000000000";
    let err = transition(id, RuntimeState::Stopped, RuntimeState::Starting).unwrap_err();
    assert_eq!(
        err,
        DomainError::IllegalTransition {
            machine: "runtime",
            from: "stopped",
            to: "starting",
        }
    );
    let errors: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|e| e.level == Level::ERROR)
        .collect();
    assert_eq!(errors.len(), 1, "{}", logs.text());
    let e = &errors[0];
    assert_eq!(e.field("op"), Some("state_transition"));
    assert_eq!(e.field("machine"), Some("runtime"));
    assert_eq!(e.field("from"), Some("stopped"));
    assert_eq!(e.field("to"), Some("starting"));
    assert_eq!(e.field("runtime_id"), Some(id));
}

#[test]
fn exf_dat_005_legal_transition_is_an_info_state_change() {
    let (logs, _guard) = LogCapture::install();
    let next = transition("run-1", RunState::Pending, RunState::Uploading).unwrap();
    assert_eq!(next, RunState::Uploading);
    let entries = logs.entries();
    assert_eq!(entries.len(), 1, "{}", logs.text());
    assert_eq!(entries[0].level, Level::INFO);
    assert_eq!(entries[0].field("run_id"), Some("run-1"));
    assert_eq!(entries[0].field("to"), Some("uploading"));
}

#[test]
fn exf_dat_007_wall_clock_jump_of_minus_10_min_keeps_countdown_and_no_negative_duration() {
    let (logs, _guard) = LogCapture::install();
    let clock = SimClock::new(test_epoch());
    // Début de session : heure murale persistée, instant monotone en mémoire.
    let started_wall = clock.now();
    let idle = Countdown::new(clock.monotonic(), Duration::from_secs(30 * 60));
    let session = Stopwatch::new(clock.monotonic());

    clock.advance(Duration::from_secs(5 * 60));
    clock.jump_wall(time::Duration::minutes(-10));
    assert_eq!(clock.now(), started_wall - time::Duration::minutes(5));

    // Durées en cours : monotones, insensibles au saut.
    assert_eq!(
        idle.remaining(clock.monotonic()),
        Duration::from_secs(25 * 60)
    );
    assert_eq!(
        session.elapsed(clock.monotonic()),
        Duration::from_secs(5 * 60)
    );
    assert!(!idle.is_elapsed(clock.monotonic()));

    // Durée recalculée depuis les heures murales persistées (après
    // redémarrage) : négative, donc ramenée à zéro avec un WARN.
    let from_wall = persisted_elapsed("session", started_wall, clock.now());
    assert_eq!(from_wall, Duration::ZERO);
    let warns: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|e| e.level == Level::WARN)
        .collect();
    assert_eq!(warns.len(), 1, "{}", logs.text());
    assert_eq!(warns[0].field("op"), Some("persisted_elapsed"));
    assert_eq!(warns[0].field("what"), Some("session"));
    assert_eq!(warns[0].field("negative_ms"), Some("300000"));

    // Le compte à rebours s'écoule ensuite normalement.
    clock.advance(Duration::from_secs(25 * 60));
    assert!(idle.is_elapsed(clock.monotonic()));
    assert_eq!(idle.remaining(clock.monotonic()), Duration::ZERO);
}

#[test]
fn exf_dat_007_positive_persisted_elapsed_is_kept_without_warning() {
    let (logs, _guard) = LogCapture::install();
    let clock = SimClock::new(test_epoch());
    let start = clock.now();
    clock.advance(Duration::from_secs(90));
    assert_eq!(
        persisted_elapsed("session", start, clock.now()),
        Duration::from_secs(90)
    );
    assert_eq!(persisted_elapsed("session", start, start), Duration::ZERO);
    assert!(logs.entries().is_empty(), "{}", logs.text());
}
