//! Création des runtimes (06 §2) : confirmations natives, plafond de
//! runtimes simultanés, refus non relancés, issue inconnue sans doublon,
//! arrêt pendant une création, délai de démarrage.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod pilot_support;

use std::sync::Arc;
use std::time::Duration;

use collabview_core::colab::ColabError;
use collabview_core::expiry::{ExpirySource, RefreshExpiry};
use collabview_core::gateway::GatewayError;
use collabview_core::guard::{CreateRefusal, GuardEventKind};
use collabview_core::state::RuntimeState;
use collabview_engine::pilot::{AuthStatus, PilotError, PilotStart};
use collabview_testkit::logs::LogCapture;
use collabview_testkit::pilot::{ColabCall, CreateScript, StoreWrite};
use pilot_support::{Bench, TokioClock, a100, h100, settings, t4, tpu};

fn state_is(
    id: &collabview_core::RuntimeId,
    st: RuntimeState,
) -> impl Fn(&collabview_engine::pilot::PilotSnapshot) -> bool {
    let id = id.clone();
    move |s| s.runtime(&id).is_some_and(|r| r.record.state == st)
}

// --- EXF-RTM-005 ------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_005_expensive_type_refusal_means_no_create_acceptance_means_one() {
    let (b, _clock) = Bench::sim(settings());
    // Refus : aucun appel create.
    b.confirm.then(false);
    let err = b.pilot.create(a100()).await.unwrap_err();
    assert_eq!(err, PilotError::NotConfirmed);
    assert_eq!(b.colab.create_calls(), 0);
    // La boîte affiche le type, le taux estimé et le plafond de session.
    let asked = b.confirm.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].message_key, "confirm.runtime_create_expensive");
    let p: std::collections::BTreeMap<_, _> = asked[0].params.iter().cloned().collect();
    assert_eq!(p["accelerator"], "A100");
    assert_eq!(p["rate_cu_per_hour"], "8.16");
    assert_eq!(p["session_cap_cu"], "10");
    // La place réservée a été libérée : une acceptation crée un runtime.
    b.confirm.then(true);
    let id = b.pilot.create(a100()).await.unwrap();
    b.until("ready", state_is(&id, RuntimeState::Ready)).await;
    assert_eq!(b.colab.create_calls(), 1);
    assert!(
        b.rt(&id).await.record.confirmed_expensive,
        "confirmation enregistrée"
    );
    b.shutdown().await;
}

// --- EXF-RTM-007 ------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_rtm_007_limit_1_with_active_app_runtime_refuses_with_max_runtimes() {
    let (b, _clock) = Bench::sim(settings());
    b.ready(t4()).await;
    let err = b.pilot.create(t4()).await.unwrap_err();
    assert_eq!(err.code(), Some("MAX_RUNTIMES"));
    assert_eq!(
        err,
        PilotError::Refused(CreateRefusal::MaxRuntimes {
            active: 1,
            limit: 1
        })
    );
    assert!(err.to_string().contains("1/1"), "explication : {err}");
    assert_eq!(b.colab.create_calls(), 1, "aucun appel create de plus");
    b.shutdown().await;
}

/// Réfuteur : deux créations concurrentes ne font qu'un runtime (la place
/// est réservée dès l'admission, avant la confirmation).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refuteur_two_concurrent_creations_create_a_single_runtime() {
    let (b, _clock) = Bench::sim(settings());
    b.confirm.hold();
    let p1 = b.pilot.clone();
    let first = tokio::spawn(async move { p1.create(a100()).await });
    // Attend que la première demande soit à la confirmation.
    for _ in 0..200 {
        if !b.confirm.asked().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(b.confirm.asked().len(), 1);
    let second = b.pilot.create(t4()).await.unwrap_err();
    assert_eq!(second.code(), Some("MAX_RUNTIMES"), "{second}");
    b.confirm.release();
    let id = first.await.unwrap().unwrap();
    b.until("ready", state_is(&id, RuntimeState::Ready)).await;
    assert_eq!(b.colab.create_calls(), 1);
    assert_eq!(b.colab.runtime_ids().len(), 1);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creation_requires_full_scope_and_eligible_type() {
    let (b, _clock) = Bench::sim(settings());
    let err = b.pilot.create(h100()).await.unwrap_err();
    assert_eq!(err, PilotError::Refused(CreateRefusal::NotEligible));
    b.pilot
        .set_auth(AuthStatus::Connected {
            full: false,
            expiry: RefreshExpiry::Unknown,
        })
        .unwrap();
    let err = b.pilot.create(t4()).await.unwrap_err();
    assert_eq!(err, PilotError::Refused(CreateRefusal::NotConnectedFull));
    assert_eq!(b.colab.create_calls(), 0);
    b.shutdown().await;
}

// --- EXF-RTM-002 : preuve complète dans pilot_store.rs et ---------------------
// --- crates/app/tests/pilot_sqlite.rs ; ici, le POST porte le requestId. ---

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requested_record_request_id_is_the_one_posted() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.hold_waits();
    let id = b.pilot.create(t4()).await.unwrap();
    let rec = b.rt(&id).await.record;
    assert_eq!(rec.state, RuntimeState::Requested);
    // Le `POST` part d'une tâche de fond : l'attendre (instabilité 1/20).
    for _ in 0..400 {
        if b.colab.create_calls() >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let posted = b
        .colab
        .calls()
        .into_iter()
        .find_map(|c| match c {
            ColabCall::Create { id, request_id } => Some((id, request_id)),
            _ => None,
        })
        .expect("POST émis");
    assert_eq!(posted.0, id.as_str());
    assert_eq!(Some(posted.1), rec.request_id.map(|u| u.as_u128()));
    assert!(rec.requested_at.is_some());
    b.colab.release_waits();
    b.shutdown().await;
}

// --- ENF-COL-006 / NO_RUNTIMES -------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enf_col_006_failed_precondition_means_a_single_create_call() {
    let (b, clock) = Bench::sim(settings());
    b.colab.script_create(CreateScript::Refuse {
        reason: "NO_RUNTIMES".to_owned(),
    });
    let id = b.pilot.create(t4()).await.unwrap();
    let s = b.until("failed", state_is(&id, RuntimeState::Failed)).await;
    let rt = s.runtime(&id).unwrap();
    let err = rt.creation_error.clone().unwrap();
    assert!(err.contains("NO_RUNTIMES"), "{err}");
    assert!(
        !err.contains("123456789"),
        "identifiant de compte masqué : {err}"
    );
    // Ni les passes des garde-fous ni les réconciliations ne relancent.
    for _ in 0..5 {
        clock.advance(Duration::from_secs(60));
        b.pilot.tick().await.unwrap();
        b.pilot.reconcile().await.unwrap();
    }
    assert_eq!(b.colab.create_calls(), 1);
    assert!(b.colab.delete_calls().is_empty(), "rien n'a été créé");
    b.shutdown().await;
}

// --- Réfuteur : réponse perdue après une création réussie -----------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_lost_response_after_successful_creation_never_duplicates() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.script_create(CreateScript::LoseResponse);
    let id = b.pilot.create(t4()).await.unwrap();
    // Issue inconnue : reste requested, plus de création en cours.
    let s = b
        .until("issue inconnue", {
            let id = id.clone();
            move |s| {
                s.runtime(&id)
                    .is_some_and(|r| !r.creating && r.record.state == RuntimeState::Requested)
            }
        })
        .await;
    assert!(s.runtime(&id).unwrap().creation_error.is_some());
    // Une seconde création est refusée : la place reste prise.
    assert_eq!(
        b.pilot.create(t4()).await.unwrap_err().code(),
        Some("MAX_RUNTIMES")
    );
    // La réconciliation tranche : runtime présent → rattaché, puis prêt.
    b.pilot.reconcile().await.unwrap();
    b.until("ready", state_is(&id, RuntimeState::Ready)).await;
    assert_eq!(b.colab.create_calls(), 1, "jamais de création en double");
    assert_eq!(b.colab.runtime_ids(), vec![id.as_str().to_owned()]);
    b.shutdown().await;
}

// --- Réfuteur : suppression pendant une création ---------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuteur_stop_during_creation_deletes_when_the_operation_completes() {
    let (b, _clock) = Bench::sim(settings());
    b.colab.hold_waits();
    let id = b.pilot.create(t4()).await.unwrap();
    b.until("operation connue", {
        let id = id.clone();
        move |s| {
            s.runtime(&id)
                .is_some_and(|r| r.record.operation_name.is_some())
        }
    })
    .await;
    b.pilot.stop(&id).await.unwrap();
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Requested);
    assert!(b.colab.delete_calls().is_empty(), "issue encore inconnue");
    b.colab.release_waits();
    let s = b.until("failed", state_is(&id, RuntimeState::Failed)).await;
    assert_eq!(
        s.runtime(&id).unwrap().record.stop_reason,
        Some(collabview_core::runtime::StopReason::User)
    );
    b.until("delete", |_| true).await;
    for _ in 0..100 {
        if !b.colab.runtime_ids().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    assert_eq!(b.colab.delete_calls(), vec![id.as_str().to_owned()]);
    assert!(
        b.colab.runtime_ids().is_empty(),
        "aucun runtime laissé derrière"
    );
    // La réconciliation ne le ressuscite pas.
    b.pilot.reconcile().await.unwrap();
    assert_eq!(b.rt(&id).await.record.state, RuntimeState::Failed);
    assert_eq!(b.colab.create_calls(), 1);
    b.shutdown().await;
}

// --- EXF-RTM-004 / ENF-RES-012 (sonde de démarrage, temps suspendu) ------------

#[tokio::test(start_paused = true)]
async fn exf_rtm_004_jupyter_never_ready_means_delete_and_failed() {
    let b = Bench::start(
        Arc::new(TokioClock::new()),
        settings(),
        PilotStart::default(),
    );
    b.colab.hold_waits();
    let id = b.pilot.create(t4()).await.unwrap();
    b.sessions.status_default(
        id.as_str(),
        Err(GatewayError::Unreachable {
            http_status: Some(500),
        }),
    );
    b.colab.release_waits();
    let s = match b
        .pilot
        .wait_for(
            Duration::from_secs(3600),
            state_is(&id, RuntimeState::Failed),
        )
        .await
    {
        Ok(s) => s,
        Err(s) => panic!("{s:#?}"),
    };
    assert_eq!(
        s.runtime(&id).unwrap().record.stop_reason,
        Some(collabview_core::runtime::StopReason::CreationFailed)
    );
    for _ in 0..50 {
        if b.colab.delete_calls().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    assert_eq!(
        b.colab.delete_calls(),
        vec![id.as_str().to_owned()],
        "pas d'orphelin"
    );
    assert!(b.colab.runtime_ids().is_empty());
    // Sonde toutes les 5 s pendant 10 min : environ 120 requêtes.
    assert!(b.sessions.requests() >= 100, "{}", b.sessions.requests());
    b.shutdown().await;
}

/// ENF-RES-012 (a), faux runtime : `starting`, `/api/status` répond 500 deux
/// fois puis 200 → `ready`, aucun `delete`. Chaque 500 est un `WARN` sans
/// changement d'état ni bandeau (aucun `unreachable`, aucun avis) : la
/// sonde continue (06 §2).
#[tokio::test(start_paused = true)]
async fn enf_res_012_a_status_500_twice_then_200_gives_ready_without_delete() {
    let (logs, _guard) = LogCapture::install();
    let b = Bench::start(
        Arc::new(TokioClock::new()),
        settings(),
        PilotStart::default(),
    );
    b.colab.hold_waits();
    let id = b.pilot.create(t4()).await.unwrap();
    let e500 = || {
        Err(GatewayError::Unreachable {
            http_status: Some(500),
        })
    };
    b.sessions.script_status(id.as_str(), vec![e500(), e500()]);
    b.colab.release_waits();
    let s = match b
        .pilot
        .wait_for(
            Duration::from_secs(3600),
            state_is(&id, RuntimeState::Ready),
        )
        .await
    {
        Ok(s) => s,
        Err(s) => panic!("{s:#?}"),
    };
    assert_eq!(b.sessions.requests(), 3);
    assert!(b.colab.delete_calls().is_empty());
    // Aucun changement d'état sur les 500 : la ligne passe de `starting` à
    // `ready`, jamais par `unreachable` ni `failed`.
    let states: Vec<RuntimeState> = b
        .store
        .writes()
        .into_iter()
        .filter_map(|(w, _)| match w {
            StoreWrite::Runtime(r) if r.id == id => Some(r.state),
            _ => None,
        })
        .collect();
    assert_eq!(states.last(), Some(&RuntimeState::Ready), "{states:?}");
    assert!(
        states.iter().all(|st| matches!(
            st,
            RuntimeState::Requested | RuntimeState::Starting | RuntimeState::Ready
        )),
        "{states:?}"
    );
    // Aucun avis (le bandeau de l'application vient d'un état `unreachable`).
    assert!(s.notices.is_empty(), "{:?}", s.notices);
    // Un `WARN` par 500, sans plus.
    let warns: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|e| e.field("op") == Some("runtime_probe"))
        .collect();
    assert_eq!(warns.len(), 2, "{warns:#?}");
    assert!(warns.iter().all(|e| e.level == tracing::Level::WARN));
    b.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn creation_operation_never_done_is_deleted_after_creation_timeout() {
    let b = Bench::start(
        Arc::new(TokioClock::new()),
        settings(),
        PilotStart::default(),
    );
    b.colab.script_create(CreateScript::NeverDone);
    let id = b.pilot.create(t4()).await.unwrap();
    match b
        .pilot
        .wait_for(
            Duration::from_secs(3600),
            state_is(&id, RuntimeState::Failed),
        )
        .await
    {
        Ok(_) => {}
        Err(s) => panic!("{s:#?}"),
    }
    for _ in 0..50 {
        if b.colab.delete_calls().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    assert_eq!(b.colab.delete_calls(), vec![id.as_str().to_owned()]);
    assert_eq!(b.colab.create_calls(), 1);
    b.shutdown().await;
}

// --- EXF-CST-002 (partiel : bandeau = écran) -----------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_cst_002_unknown_rate_confirmed_then_created_cap_not_applicable_idle_applies() {
    let (b, clock) = Bench::sim(settings());
    b.confirm.then(false);
    assert_eq!(
        b.pilot.create(tpu()).await.unwrap_err(),
        PilotError::NotConfirmed
    );
    assert_eq!(b.colab.create_calls(), 0);
    assert_eq!(
        b.confirm.asked()[0].message_key,
        "confirm.runtime_create_unknown_rate"
    );

    let id = b.ready(tpu()).await;
    let rt = b.rt(&id).await;
    assert!(rt.unknown_rate, "bandeau « coût inconnu »");
    assert_eq!(rt.session_cap_cu, None, "plafond de session inapplicable");
    let s = b.pilot.snapshot();
    assert_eq!(s.events_of(GuardEventKind::CapNotApplicable).len(), 1);
    // L'arrêt à l'inactivité s'applique.
    pilot_support::advance_with_ticks(
        &b.pilot,
        &clock,
        Duration::from_secs(31 * 60),
        Duration::from_secs(30),
    )
    .await;
    b.until("stopped", state_is(&id, RuntimeState::Stopped))
        .await;
    assert_eq!(
        b.rt(&id).await.record.stop_reason,
        Some(collabview_core::runtime::StopReason::Idle)
    );
    b.shutdown().await;
}

// --- EXF-CST-019 (partie du jalon 3, critère découpé le 2026-12-12 ; partie « run » au jalon 5)

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_cst_019_create_asks_confirmation_when_auth_expires_within_1_hour() {
    let (b, clock) = Bench::sim(settings());
    let now = collabview_core::ports::Clock::now(&clock);
    b.pilot
        .set_auth(AuthStatus::Connected {
            full: true,
            expiry: RefreshExpiry::Known {
                at: now + Duration::from_secs(50 * 60),
                source: ExpirySource::TokenResponse,
            },
        })
        .unwrap();
    b.confirm.then(false);
    assert_eq!(
        b.pilot.create(t4()).await.unwrap_err(),
        PilotError::NotConfirmed
    );
    assert_eq!(
        b.confirm.asked()[0].message_key,
        "confirm.runtime_create_auth_expiry"
    );
    assert_eq!(b.colab.create_calls(), 0);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_post_rejected_is_failed_without_retry_or_delete() {
    let (b, _clock) = Bench::sim(settings());
    b.colab
        .script_create(CreateScript::RejectPost(ColabError::PermissionDenied {
            reason: None,
        }));
    let id = b.pilot.create(t4()).await.unwrap();
    b.until("failed", state_is(&id, RuntimeState::Failed)).await;
    assert_eq!(b.colab.create_calls(), 1);
    assert!(b.colab.delete_calls().is_empty());
    b.shutdown().await;
}
