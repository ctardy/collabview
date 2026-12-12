//! Dépôts du pilotage (03 §4, branchement du 2026-12-12) : ligne
//! `runtime_session` = entité du domaine, listes fermées en `CHECK`,
//! rechargement au démarrage, journal `guard_event`, `app_state.closed_at`.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use collabview_core::RuntimeId;
use collabview_core::colab::{RuntimeSpecKey, Shape, Variant};
use collabview_core::cost::CuRate;
use collabview_core::guard::{GuardEvent, GuardEventKind};
use collabview_core::repo::{AppStateRepo, GuardEventRepo, RuntimeRecord, RuntimeRepo, StoreError};
use collabview_core::runtime::StopReason;
use collabview_core::state::{RuntimeState, StateMachine};
use common::*;

fn rid(s: &str) -> RuntimeId {
    RuntimeId::parse(s).unwrap()
}

fn record(
    id: &str,
    state: RuntimeState,
    requested_at: collabview_core::clock::UtcDateTime,
) -> RuntimeRecord {
    let mut r = RuntimeRecord::requested(
        rid(id),
        t4(),
        uuid::Uuid::from_u128(0x1234_5678_9abc_4def_8123_4567_89ab_cdef),
        requested_at,
        Some(CuRate::new(1.24).unwrap()),
        false,
    );
    r.state = state;
    r
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_record_round_trips_every_column_and_save_replaces_the_row() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let now = start();
    let mut r = record(
        "cv-abcd1234-01kc0000000000000000000001",
        RuntimeState::Requested,
        now,
    );
    RuntimeRepo::save(&store, r.clone()).await.unwrap();
    assert_eq!(RuntimeRepo::get(&store, &r.id).await.unwrap(), r);

    // Toutes les colonnes ajoutées, et une valeur d'API inconnue conservée.
    r.key = RuntimeSpecKey {
        variant: Variant::Unknown("VARIANT_NEW".to_owned()),
        accelerator: "X1".to_owned(),
        shape: Shape::Highmem,
    };
    r.operation_name = Some("operations/42".to_owned());
    r.state = RuntimeState::Stopping;
    r.stop_reason = Some(StopReason::Preventive);
    r.ready_at = Some(now + Duration::from_secs(10));
    r.stopping_since = Some(now + Duration::from_secs(60));
    r.session_cap_cu = Some(25.5);
    r.confirmed_expensive = true;
    r.rate = None;
    RuntimeRepo::save(&store, r.clone()).await.unwrap();
    assert_eq!(RuntimeRepo::get(&store, &r.id).await.unwrap(), r);

    // Survit à la fermeture.
    store.close().unwrap();
    let (store, _) = open(dir.path(), &clock);
    assert_eq!(RuntimeRepo::get(&store, &r.id).await.unwrap(), r);
    let c = raw(dir.path());
    assert_eq!(count(&c, "SELECT COUNT(*) FROM runtime_session"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_lists_are_enforced_by_check_constraints() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (_store, _) = open(dir.path(), &clock);
    let c = raw(dir.path());
    let insert = |state: &str, reason: Option<&str>| {
        c.execute(
            "INSERT INTO runtime_session (id, origin, variant, accelerator, shape, state, stop_reason,
               requested_at, first_seen_at, last_activity_at, stopped_at)
             VALUES (?1, 'app', 'VARIANT_GPU', 'T4', 'SHAPE_STANDARD', ?2, ?3,
               '2026-12-11T10:00:00.000Z', '2026-12-11T10:00:00.000Z', '2026-12-11T10:00:00.000Z',
               '2026-12-11T11:00:00.000Z')",
            rusqlite::params![format!("x-{state}-{reason:?}"), state, reason],
        )
    };
    for state in <RuntimeState as StateMachine>::ALL {
        insert(state.as_str(), None).unwrap();
    }
    for reason in StopReason::ALL {
        insert("stopped", Some(reason.as_str())).unwrap();
    }
    assert!(insert("paused", None).is_err(), "état hors liste accepté");
    assert!(
        insert("stopped", Some("crash")).is_err(),
        "motif hors liste accepté"
    );

    let event = |kind: &str| {
        c.execute(
            &format!(
                "INSERT INTO guard_event (id, at, kind, detail_json)
                 VALUES ('e-{kind}', '2026-12-11T10:00:00.000Z', '{kind}', '{{}}')"
            ),
            [],
        )
    };
    for kind in GuardEventKind::ALL {
        event(kind.as_str()).unwrap();
    }
    assert!(event("invented").is_err(), "nature hors liste acceptée");
    assert!(
        c.execute("INSERT INTO app_state (id) VALUES (2)", [])
            .is_err(),
        "seconde ligne d'état acceptée"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unreadable_runtime_row_is_an_explicit_error_never_a_default() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let r = record("rt-bad-uuid", RuntimeState::Ready, start());
    RuntimeRepo::save(&store, r.clone()).await.unwrap();
    raw(dir.path())
        .execute(
            "UPDATE runtime_session SET request_id = 'pas-un-uuid' WHERE id = 'rt-bad-uuid'",
            [],
        )
        .unwrap();
    let err = RuntimeRepo::get(&store, &r.id).await.unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::InvalidStoredValue {
                field: "runtime_session.request_id",
                ..
            }
        ),
        "{err:?}"
    );
    let err = RuntimeRepo::list_for_pilot(&store, start())
        .await
        .unwrap_err();
    assert!(
        matches!(err, StoreError::InvalidStoredValue { .. }),
        "{err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn list_for_pilot_keeps_every_active_row_and_recent_terminal_ones() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let now = start();
    let day = Duration::from_secs(24 * 3600);
    let since = now - Duration::from_secs(3600);
    let mut rows = Vec::new();
    // Actifs, même très anciens.
    for (id, state) in [
        ("rt-requested", RuntimeState::Requested),
        ("rt-ready", RuntimeState::Ready),
        ("rt-stopping", RuntimeState::Stopping),
    ] {
        rows.push(record(id, state, now - 3 * day));
    }
    // `lost` et `failed` (décision du 2026-12-12) : bornés comme `stopped`,
    // par leur `stopped_at` (ou `requested_at`).
    for (id, state, stopped) in [
        ("rt-lost", RuntimeState::Lost, now - Duration::from_secs(60)),
        ("rt-lost-old", RuntimeState::Lost, now - 2 * day),
        (
            "rt-failed",
            RuntimeState::Failed,
            now - Duration::from_secs(60),
        ),
        ("rt-failed-old", RuntimeState::Failed, now - 2 * day),
    ] {
        let mut r = record(id, state, now - 3 * day);
        r.stopped_at = Some(stopped);
        rows.push(r);
    }
    // `stopped` récent (arrêté depuis `since`) ou demandé depuis `since`.
    let mut stopped_recent = record("rt-stopped-recent", RuntimeState::Stopped, now - 3 * day);
    stopped_recent.stopped_at = Some(now - Duration::from_secs(60));
    rows.push(stopped_recent);
    let mut requested_recent = record(
        "rt-stopped-req",
        RuntimeState::Stopped,
        now - Duration::from_secs(120),
    );
    requested_recent.stopped_at = Some(now - Duration::from_secs(110));
    rows.push(requested_recent);
    // `stopped` ancien : écarté.
    let mut stopped_old = record("rt-stopped-old", RuntimeState::Stopped, now - 3 * day);
    stopped_old.stopped_at = Some(now - 2 * day);
    rows.push(stopped_old);
    for r in &rows {
        RuntimeRepo::save(&store, r.clone()).await.unwrap();
    }
    let mut got: Vec<String> = RuntimeRepo::list_for_pilot(&store, since)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id.as_str().to_owned())
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            "rt-failed",
            "rt-lost",
            "rt-ready",
            "rt-requested",
            "rt-stopped-recent",
            "rt-stopped-req",
            "rt-stopping",
        ]
    );
}

fn event(
    at: collabview_core::clock::UtcDateTime,
    kind: GuardEventKind,
    detail: Vec<(&'static str, String)>,
) -> GuardEvent {
    GuardEvent {
        at,
        runtime_id: Some(rid("cv-abcd1234-01kc0000000000000000000001")),
        kind,
        detail,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn guard_events_are_read_back_in_write_order_with_their_values() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let at = start();
    // Même milliseconde : l'ordre d'écriture est conservé.
    let written = vec![
        event(
            at,
            GuardEventKind::CountdownStarted,
            vec![("guard", "idle".to_owned())],
        ),
        event(
            at,
            GuardEventKind::IdleStop,
            vec![
                ("idle_minutes", "31".to_owned()),
                ("threshold", "30".to_owned()),
            ],
        ),
        event(
            at,
            GuardEventKind::StopFailed,
            vec![("error", "délai \"écoulé\"\n".to_owned())],
        ),
        GuardEvent {
            at,
            runtime_id: None,
            kind: GuardEventKind::GuardsBlind,
            detail: vec![("cause", "not_connected".to_owned())],
        },
        event(
            at,
            GuardEventKind::Reclassified,
            vec![("from", "lost".to_owned()), ("origin", "app".to_owned())],
        ),
    ];
    for e in &written {
        GuardEventRepo::record(&store, e.clone()).await.unwrap();
    }
    store.close().unwrap();
    let (store, _) = open(dir.path(), &clock);
    let read = GuardEventRepo::recent(&store, 10).await.unwrap();
    assert_eq!(read.len(), written.len());
    for (w, r) in written.iter().zip(&read) {
        assert_eq!((w.at, &w.runtime_id, w.kind), (r.at, &r.runtime_id, r.kind));
        for (k, v) in &w.detail {
            assert_eq!(r.detail(k), Some(v.as_str()), "{k}");
        }
        assert_eq!(w.detail.len(), r.detail.len());
    }
    // Les plus récents seulement, toujours du plus ancien au plus récent.
    let last2 = GuardEventRepo::recent(&store, 2).await.unwrap();
    assert_eq!(
        last2.iter().map(|e| e.kind).collect::<Vec<_>>(),
        vec![GuardEventKind::GuardsBlind, GuardEventKind::Reclassified]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn guard_event_detail_outside_the_closed_list_is_refused_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let err = GuardEventRepo::record(
        &store,
        event(
            start(),
            GuardEventKind::IdleStop,
            vec![("invented", "1".to_owned())],
        ),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::InvalidInput { .. }), "{err:?}");
    raw(dir.path())
        .execute(
            "INSERT INTO guard_event (id, at, kind, detail_json)
             VALUES ('e1', '2026-12-11T10:00:00.000Z', 'idle_stop', '{\"idle_minutes\": 31}')",
            [],
        )
        .unwrap();
    let err = GuardEventRepo::recent(&store, 10).await.unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::InvalidStoredValue {
                field: "guard_event.detail_json",
                ..
            }
        ),
        "{err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_at_is_read_once_then_cleared_and_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    assert_eq!(AppStateRepo::take_closed_at(&store).await.unwrap(), None);
    let at = start() + Duration::from_millis(1234);
    AppStateRepo::set_closed_at(&store, at).await.unwrap();
    store.close().unwrap();
    let (store, _) = open(dir.path(), &clock);
    assert_eq!(
        AppStateRepo::take_closed_at(&store).await.unwrap(),
        Some(at)
    );
    assert_eq!(
        AppStateRepo::take_closed_at(&store).await.unwrap(),
        None,
        "lue deux fois"
    );
}

/// Bornes de `list_for_pilot` (relecture : `since` est compris, au
/// millième près). Un `stopped` arrêté ou demandé exactement à `since`
/// (minuit local, début de la fenêtre des créations rapprochées) compte.
#[tokio::test(flavor = "multi_thread")]
async fn list_for_pilot_includes_rows_exactly_at_since_and_excludes_one_ms_before() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let now = start();
    let since = now - Duration::from_secs(3600);
    let ms = Duration::from_millis(1);
    let mut at_stop = record("rt-stop-at", RuntimeState::Stopped, since - 2 * ms);
    at_stop.stopped_at = Some(since);
    let mut at_req = record("rt-req-at", RuntimeState::Stopped, since);
    at_req.stopped_at = Some(since + ms);
    let mut before = record("rt-before", RuntimeState::Stopped, since - 2 * ms);
    before.stopped_at = Some(since - ms);
    for r in [at_stop, at_req, before] {
        RuntimeRepo::save(&store, r).await.unwrap();
    }
    let mut got: Vec<String> = RuntimeRepo::list_for_pilot(&store, since)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id.as_str().to_owned())
        .collect();
    got.sort();
    assert_eq!(got, vec!["rt-req-at", "rt-stop-at"]);
}

/// Cas limite (décision du 2026-12-12) : un `stopped` sans `stopped_at`
/// compterait son coût jusqu'à maintenant à chaque redémarrage. La base le
/// refuse (CHECK), à l'écriture comme par une mise à jour directe.
#[tokio::test(flavor = "multi_thread")]
async fn stopped_without_stopped_at_is_refused_by_the_schema() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let now = start();
    let bad = record("rt-stopped-undated", RuntimeState::Stopped, now);
    let err = RuntimeRepo::save(&store, bad).await.unwrap_err();
    assert!(matches!(err, StoreError::Constraint { .. }), "{err:?}");
    let mut ok = record("rt-stopped-dated", RuntimeState::Stopped, now);
    ok.stopped_at = Some(now);
    RuntimeRepo::save(&store, ok).await.unwrap();
    let c = raw(dir.path());
    assert!(
        c.execute(
            "UPDATE runtime_session SET stopped_at = NULL WHERE id = 'rt-stopped-dated'",
            [],
        )
        .is_err(),
        "stopped sans date accepté"
    );
}

/// Écriture groupée (décision du 2026-12-12) : un événement refusé annule
/// aussi les lignes du même lot ; un lot valide est entièrement écrit.
#[tokio::test(flavor = "multi_thread")]
async fn pilot_batch_is_all_or_nothing() {
    use collabview_core::repo::{PilotWrite, PilotWriteRepo};
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let now = start();
    let mut stop = record(
        "cv-abcd1234-01kc0000000000000000000001",
        RuntimeState::Stopping,
        now,
    );
    stop.stop_reason = Some(StopReason::Idle);
    let bad = event(
        now,
        GuardEventKind::IdleStop,
        vec![("invented", "1".to_owned())],
    );
    let err = store
        .commit_batch(PilotWrite {
            runtimes: vec![stop.clone()],
            events: vec![bad],
        })
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::InvalidInput { .. }), "{err:?}");
    assert!(matches!(
        RuntimeRepo::get(&store, &stop.id).await,
        Err(StoreError::NotFound { .. })
    ));
    let good = event(
        now,
        GuardEventKind::IdleStop,
        vec![("idle_minutes", "31".to_owned())],
    );
    store
        .commit_batch(PilotWrite {
            runtimes: vec![stop.clone()],
            events: vec![good],
        })
        .await
        .unwrap();
    assert_eq!(RuntimeRepo::get(&store, &stop.id).await.unwrap(), stop);
    assert_eq!(GuardEventRepo::recent(&store, 10).await.unwrap().len(), 1);
}
