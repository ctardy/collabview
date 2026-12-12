//! Règles pures du jalon 3 (06 §2, §4, §5) : activité, inactivité,
//! plafonds, admission d'une création, classement et décisions de la
//! réconciliation, période de la réconciliation.
//!
//! Les critères complets (horloge simulée, faux Colab, port de
//! confirmation) sont prouvés dans `crates/engine/tests/pilot_*.rs` ; ici,
//! la règle pure seule (`partial_…`), sauf EXF-CST-011 dont le critère est
//! « tests unitaires de la règle ».

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use collabview_core::clock::MonoInstant;
use collabview_core::colab::{RuntimeSpecKey, Shape, Variant};
use collabview_core::cost::CuRate;
use collabview_core::expiry::{ExpirySource, RefreshExpiry};
use collabview_core::guard::{
    Activity, CapLevel, CreateContext, CreateRefusal, DailyMeter, admit_create, cap_level,
    daily_estimate, idle_stop_due, local_day, preventive_stop_due, resets_idle,
};
use collabview_core::reconcile::{
    Decision, LocalView, ReconcileContext, RemoteSeen, Resolve, next_reconcile_period, plan,
};
use collabview_core::runtime::{Origin, RuntimeRecord, StopReason, classify_unknown};
use collabview_core::state::RuntimeState;
use collabview_core::{InstallationId, RuntimeId};
use time::{UtcDateTime, UtcOffset};
use uuid::Uuid;

fn at(secs: i64) -> UtcDateTime {
    // 2027-01-15T08:00:00Z + secs
    UtcDateTime::from_unix_timestamp(1_800_000_000 + secs).unwrap()
}

fn key(acc: &str) -> RuntimeSpecKey {
    RuntimeSpecKey {
        variant: Variant::Gpu,
        accelerator: acc.to_owned(),
        shape: Shape::Standard,
    }
}

fn inst() -> InstallationId {
    InstallationId::parse("abcd1234").unwrap()
}

fn rid(s: &str) -> RuntimeId {
    RuntimeId::parse(s).unwrap()
}

fn app_record(id: &str, state: RuntimeState, requested_at: UtcDateTime) -> RuntimeRecord {
    let mut r = RuntimeRecord::requested(
        rid(id),
        key("T4"),
        Uuid::from_u128(7),
        requested_at,
        Some(CuRate::new(1.24).unwrap()),
        false,
    );
    r.state = state;
    r
}

fn view(r: &RuntimeRecord) -> LocalView<'_> {
    LocalView {
        record: r,
        creating: false,
        delete_issued: false,
        stopping_for: None,
    }
}

fn ctx<'a>(
    installation: &'a InstallationId,
    now: UtcDateTime,
    exp: &'a [String],
) -> ReconcileContext<'a> {
    ReconcileContext {
        installation,
        now,
        creation_timeout: Duration::from_secs(15 * 60),
        daily_cap_reached: false,
        max_app_runtimes: 1,
        expensive_accelerators: exp,
    }
}

// --- EXF-CST-011 : activité ---------------------------------------------

#[test]
fn exf_cst_011_runs_transfers_and_user_actions_reset_idle_screen_does_not() {
    assert!(resets_idle(Activity::RunActive));
    assert!(resets_idle(Activity::TransferActive));
    assert!(resets_idle(Activity::UserAction));
    assert!(!resets_idle(Activity::ScreenView));
}

// --- EXF-CST-010 / EXF-RTM-008 / EXF-RTM-010 : règle d'inactivité -------

#[test]
fn partial_cst_010_idle_rule_only_for_ready_app_runtimes_past_threshold() {
    let t = Duration::from_secs(30 * 60);
    assert!(idle_stop_due(Origin::App, RuntimeState::Ready, t, t, false));
    assert!(!idle_stop_due(
        Origin::App,
        RuntimeState::Ready,
        t - Duration::from_secs(1),
        t,
        false
    ));
    assert!(!idle_stop_due(
        Origin::App,
        RuntimeState::Busy,
        t * 4,
        t,
        false
    ));
    // EXF-RTM-008 : jamais un discovered.
    assert!(!idle_stop_due(
        Origin::Discovered,
        RuntimeState::Ready,
        t * 4,
        t,
        false
    ));
    // Décision du 2026-12-11 : `unreachable` reste facturé, aucun run n'y
    // est possible : la règle s'applique.
    assert!(idle_stop_due(
        Origin::App,
        RuntimeState::Unreachable,
        t,
        t,
        false
    ));
    // EXF-RTM-010 : suspendu par un run inconnu en cours.
    assert!(!idle_stop_due(
        Origin::App,
        RuntimeState::Ready,
        t * 4,
        t,
        true
    ));
}

// --- EXF-CST-012 / 013 : plafonds ----------------------------------------

#[test]
fn partial_cst_012_cap_levels_alert_at_80_percent_reached_at_100() {
    assert_eq!(cap_level(7.99, 10.0), CapLevel::Below);
    assert_eq!(cap_level(8.0, 10.0), CapLevel::Alert);
    assert_eq!(cap_level(9.99, 10.0), CapLevel::Alert);
    assert_eq!(cap_level(10.0, 10.0), CapLevel::Reached);
    // Plafond invalide : jamais « pas de plafond ».
    assert_eq!(cap_level(0.0, 0.0), CapLevel::Reached);
    assert_eq!(cap_level(0.0, f64::NAN), CapLevel::Reached);
}

#[test]
fn partial_cst_013_daily_sum_counts_local_day_and_includes_discovered() {
    // Jour local à UTC+2 : 2027-01-15 00:00 local = 2027-01-14 22:00 UTC.
    let offset = UtcOffset::from_hms(2, 0, 0).unwrap();
    let now = at(0); // 08:00Z = 10:00 local
    let (start, end) = local_day(now, offset);
    assert_eq!(now - start, time::Duration::hours(10));
    assert_eq!(end - start, time::Duration::hours(24));

    // Runtime app démarré la veille (local) : seule la part du jour compte.
    let app = app_record("cv-abcd1234-a", RuntimeState::Ready, at(-12 * 3600));
    // discovered vu depuis 1 h, T4.
    let disc = RuntimeRecord::observed(
        rid("other"),
        Origin::Discovered,
        key("T4"),
        at(-3600),
        Some(CuRate::new(1.24).unwrap()),
    );
    let e = daily_estimate(&[app, disc], now, offset);
    assert!((e.known_cu - 1.24 * 11.0).abs() < 1e-9, "{}", e.known_cu);
    assert!(e.minimum, "discovered = minimum");
}

#[test]
fn partial_cst_018_preventive_stop_due_30_min_before_known_expiry() {
    let exp = RefreshExpiry::Known {
        at: at(3600),
        source: ExpirySource::TokenResponse,
    };
    assert!(!preventive_stop_due(exp, at(30 * 60 - 1)));
    assert!(preventive_stop_due(exp, at(30 * 60)));
    assert!(!preventive_stop_due(RefreshExpiry::Unknown, at(10 * 3600)));
}

// --- Admission d'une création (06 §2 étape 1) ----------------------------

fn create_ctx<'a>(k: &'a RuntimeSpecKey, exp: &'a [String]) -> CreateContext<'a> {
    CreateContext {
        connected_full: true,
        key: k,
        eligible: true,
        rate: Some(CuRate::new(1.24).unwrap()),
        expensive_accelerators: exp,
        active_app_runtimes: 0,
        max_app_runtimes: 1,
        daily: Default::default(),
        daily_cap_cu: 30.0,
        refresh_expiry: RefreshExpiry::Unknown,
        now: at(0),
        recent_creations: 0,
        burst_limit: 3,
    }
}

#[test]
fn partial_rtm_011_admission_asks_confirmation_from_the_burst_limit_never_refuses() {
    let k = key("T4");
    let exp = vec![];
    let mut c = create_ctx(&k, &exp);
    c.recent_creations = 2;
    assert_eq!(admit_create(&c).unwrap().confirm_burst, None);
    c.recent_creations = 3;
    assert_eq!(admit_create(&c).unwrap().confirm_burst, Some(3));
    c.recent_creations = 50;
    assert_eq!(
        admit_create(&c).unwrap().confirm_burst,
        Some(50),
        "jamais un refus"
    );
}

#[test]
fn exf_cst_013_daily_meter_accumulates_on_monotonic_clock_and_never_decreases() {
    let offset = UtcOffset::UTC;
    let t4 = CuRate::new(1.24).unwrap();
    let rec = app_record("cv-abcd1234-a", RuntimeState::Ready, at(-3600));
    let mono = |d: Duration| MonoInstant::from_origin(Duration::from_secs(1000) + d);
    let m0 = mono(Duration::ZERO);
    let hour = Duration::from_secs(3600);
    let mut m = DailyMeter::start(std::slice::from_ref(&rec), at(0), m0, offset);
    assert!((m.estimate().known_cu - 1.24).abs() < 1e-9);
    m.advance(
        &[(Some(t4), false)],
        std::slice::from_ref(&rec),
        at(3600),
        mono(hour),
        offset,
    );
    assert!((m.estimate().known_cu - 2.48).abs() < 1e-9);
    // Heure murale reculée de 3 h : la somme ne baisse pas.
    m.advance(
        &[(Some(t4), false)],
        std::slice::from_ref(&rec),
        at(-2 * 3600),
        mono(hour),
        offset,
    );
    assert!((m.estimate().known_cu - 2.48).abs() < 1e-9);
    // 30 min de plus sur l'horloge monotone.
    m.advance(
        &[(Some(t4), false)],
        std::slice::from_ref(&rec),
        at(-2 * 3600 + 1800),
        mono(hour + Duration::from_secs(1800)),
        offset,
    );
    assert!((m.estimate().known_cu - 3.1).abs() < 1e-9);
    // Taux inconnu : somme partielle, qui le reste.
    m.advance(
        &[(None, false)],
        std::slice::from_ref(&rec),
        at(0),
        mono(hour * 2),
        offset,
    );
    assert!(m.estimate().is_partial());
    m.advance(
        &[],
        std::slice::from_ref(&rec),
        at(60),
        mono(hour * 3),
        offset,
    );
    assert!(m.estimate().is_partial());
    // Borne du jour : nouveau jour local → rattachement à l'heure murale.
    let next_day = at(16 * 3600 + 60);
    m.advance(
        &[(Some(t4), false)],
        std::slice::from_ref(&rec),
        next_day,
        mono(hour * 4),
        offset,
    );
    let (start, _) = local_day(next_day, offset);
    let expected = daily_estimate(&[rec], next_day, offset).known_cu;
    assert!(start > at(0));
    assert!((m.estimate().known_cu - expected).abs() < 1e-9);
}

#[test]
fn partial_rtm_007_admission_refuses_beyond_max_runtimes() {
    let k = key("T4");
    let exp = vec!["A100".to_owned()];
    let mut c = create_ctx(&k, &exp);
    c.active_app_runtimes = 1;
    assert_eq!(
        admit_create(&c),
        Err(CreateRefusal::MaxRuntimes {
            active: 1,
            limit: 1
        })
    );
}

#[test]
fn partial_rtm_005_admission_asks_confirmation_for_expensive_and_unknown_rate() {
    let k = key("A100");
    let exp = vec!["A100".to_owned()];
    let mut c = create_ctx(&k, &exp);
    let plan = admit_create(&c).unwrap();
    assert!(plan.confirm_expensive);
    assert!(!plan.confirm_unknown_rate);
    c.rate = None;
    assert!(admit_create(&c).unwrap().confirm_unknown_rate);
}

#[test]
fn partial_cst_013_admission_refuses_when_daily_cap_reached() {
    let k = key("T4");
    let exp = vec![];
    let mut c = create_ctx(&k, &exp);
    c.daily.known_cu = 30.0;
    assert!(matches!(
        admit_create(&c),
        Err(CreateRefusal::DailyCapReached { .. })
    ));
}

/// EXF-CST-019, partie du jalon 3 (critère découpé le 2026-12-12) : la
/// création avertit si l'expiration connue précède maintenant + 1 h, et
/// seulement alors (borne exacte).
#[test]
fn exf_cst_019_admission_warns_only_when_expiry_before_now_plus_1h() {
    let k = key("T4");
    let exp = vec![];
    let mut c = create_ctx(&k, &exp);
    c.refresh_expiry = RefreshExpiry::Known {
        at: at(3599),
        source: ExpirySource::TokenResponse,
    };
    assert_eq!(admit_create(&c).unwrap().confirm_expiry, Some(at(3599)));
    c.refresh_expiry = RefreshExpiry::Known {
        at: at(3600),
        source: ExpirySource::TokenResponse,
    };
    assert_eq!(admit_create(&c).unwrap().confirm_expiry, None);
}

#[test]
fn admission_refuses_ineligible_and_readonly() {
    let k = key("H100");
    let exp = vec![];
    let mut c = create_ctx(&k, &exp);
    c.eligible = false;
    assert_eq!(admit_create(&c), Err(CreateRefusal::NotEligible));
    c.connected_full = false;
    assert_eq!(admit_create(&c), Err(CreateRefusal::NotConnectedFull));
}

// --- EXF-RTM-009 : classement --------------------------------------------

#[test]
fn partial_rtm_009_prefix_of_this_installation_is_app_other_cv_is_discovered() {
    let i = inst();
    assert_eq!(
        classify_unknown(&rid("cv-abcd1234-01jz0000000000000000000000"), &i),
        Origin::App
    );
    assert_eq!(
        classify_unknown(&rid("cv-zzzz9999-01jz0000000000000000000000"), &i),
        Origin::Discovered
    );
    assert_eq!(classify_unknown(&rid("notebook-x"), &i), Origin::Discovered);
}

// --- EXF-RTM-020 : les six cas, décisions pures --------------------------

#[test]
fn partial_rtm_020_six_cases_give_the_documented_decisions() {
    let i = inst();
    let exp: Vec<String> = vec![];
    let now = at(10_000);
    let known_active = app_record("cv-abcd1234-k1", RuntimeState::Ready, at(0));
    let requested = app_record("cv-abcd1234-k2", RuntimeState::Requested, at(9_990));
    let gone = app_record("cv-abcd1234-k3", RuntimeState::Busy, at(0));
    let mut stopping = app_record("cv-abcd1234-k4", RuntimeState::Stopping, at(0));
    stopping.stop_reason = Some(StopReason::User);
    let locals = [
        view(&known_active),
        view(&requested),
        view(&gone),
        LocalView {
            stopping_for: Some(Duration::from_secs(121)),
            delete_issued: true,
            ..view(&stopping)
        },
    ];
    let remote = vec![
        RemoteSeen {
            id: rid("cv-abcd1234-k1"),
            key: key("T4"),
        },
        RemoteSeen {
            id: rid("cv-abcd1234-k2"),
            key: key("T4"),
        },
        RemoteSeen {
            id: rid("cv-abcd1234-k4"),
            key: key("T4"),
        },
        RemoteSeen {
            id: rid("cv-abcd1234-new"),
            key: key("L4"),
        },
        RemoteSeen {
            id: rid("cv-zzzz9999-x"),
            key: key("T4"),
        },
        RemoteSeen {
            id: rid("notebook-y"),
            key: key("T4"),
        },
    ];
    let d = plan(&locals, &remote, &ctx(&i, now, &exp));
    assert!(
        d.contains(&Decision::Refresh(rid("cv-abcd1234-k1"))),
        "cas 1"
    );
    assert!(
        d.contains(&Decision::Reclassify {
            id: rid("cv-abcd1234-new"),
            key: key("L4")
        }),
        "cas 2"
    );
    assert!(
        d.contains(&Decision::Attach(rid("cv-abcd1234-k2"))),
        "cas 3"
    );
    assert!(
        d.contains(&Decision::Discover {
            id: rid("cv-zzzz9999-x"),
            key: key("T4"),
            other_installation: true
        }),
        "cas 4"
    );
    assert!(
        d.contains(&Decision::Discover {
            id: rid("notebook-y"),
            key: key("T4"),
            other_installation: false
        }),
        "cas 4"
    );
    assert!(d.contains(&Decision::Lost(rid("cv-abcd1234-k3"))), "cas 5");
    assert!(
        d.contains(&Decision::RetryDelete(rid("cv-abcd1234-k4"))),
        "cas 6"
    );
    assert_eq!(d.len(), 7);
}

#[test]
fn partial_rtm_020_lost_runtime_present_again_reappears_as_tracked_app() {
    let i = inst();
    let exp = vec![];
    let mut lost = app_record("cv-abcd1234-a", RuntimeState::Lost, at(-3600));
    lost.stop_reason = Some(StopReason::External);
    let remote = [RemoteSeen {
        id: rid("cv-abcd1234-a"),
        key: key("T4"),
    }];
    let d = plan(&[view(&lost)], &remote, &ctx(&i, at(0), &exp));
    assert_eq!(d, vec![Decision::Reappeared(rid("cv-abcd1234-a"))]);
}

#[test]
fn reconcile_ignores_runtimes_being_created_and_recent_stopping() {
    let i = inst();
    let exp: Vec<String> = vec![];
    let requested = app_record("cv-abcd1234-k2", RuntimeState::Requested, at(0));
    let stopping = app_record("cv-abcd1234-k4", RuntimeState::Stopping, at(0));
    let locals = [
        LocalView {
            creating: true,
            ..view(&requested)
        },
        LocalView {
            stopping_for: Some(Duration::from_secs(30)),
            ..view(&stopping)
        },
    ];
    let remote = vec![RemoteSeen {
        id: rid("cv-abcd1234-k4"),
        key: key("T4"),
    }];
    assert!(plan(&locals, &remote, &ctx(&i, at(5), &exp)).is_empty());
}

#[test]
fn reconcile_redeletes_instead_of_attaching_a_runtime_the_user_cancelled() {
    let i = inst();
    let exp: Vec<String> = vec![];
    let mut failed = app_record("cv-abcd1234-k5", RuntimeState::Failed, at(0));
    failed.stop_reason = Some(StopReason::User);
    let locals = [view(&failed)];
    let remote = vec![RemoteSeen {
        id: rid("cv-abcd1234-k5"),
        key: key("T4"),
    }];
    assert_eq!(
        plan(&locals, &remote, &ctx(&i, at(5), &exp)),
        vec![Decision::Redelete(rid("cv-abcd1234-k5"))]
    );
}

// --- EXF-RTM-003 : voie de résolution d'un requested absent ---------------

#[test]
fn partial_rtm_003_resolution_path_operation_replay_window_expired() {
    let i = inst();
    let exp = vec!["A100".to_owned()];
    let now = at(10_000);
    let resolve = |r: &RuntimeRecord, c: ReconcileContext<'_>| {
        let d = plan(&[view(r)], &[], &c);
        match d.as_slice() {
            [Decision::ResolveRequested { how, .. }] => how.clone(),
            other => panic!("{other:?}"),
        }
    };
    // (a) opération connue.
    let mut with_op = app_record("cv-abcd1234-a", RuntimeState::Requested, at(9_000));
    with_op.operation_name = Some("operations/1".to_owned());
    assert_eq!(
        resolve(&with_op, ctx(&i, now, &exp)),
        Resolve::Operation("operations/1".to_owned())
    );
    // (b) dans la fenêtre, plafonds bons → rejeu.
    let recent = app_record("cv-abcd1234-b", RuntimeState::Requested, at(9_970));
    assert_eq!(resolve(&recent, ctx(&i, now, &exp)), Resolve::Replay);
    // (d) vieux de 3 jours → aucun POST, failed.
    let old = app_record(
        "cv-abcd1234-d",
        RuntimeState::Requested,
        at(10_000 - 3 * 86_400),
    );
    assert_eq!(resolve(&old, ctx(&i, now, &exp)), Resolve::Expired);
    // (e) dans la fenêtre mais plafond journalier atteint → aucun POST.
    let mut c = ctx(&i, now, &exp);
    c.daily_cap_reached = true;
    assert_eq!(resolve(&recent, c), Resolve::WaitInWindow);
    // Type cher sans confirmation → aucun POST.
    let mut a100 = app_record("cv-abcd1234-e", RuntimeState::Requested, at(9_970));
    a100.key = key("A100");
    assert_eq!(resolve(&a100, ctx(&i, now, &exp)), Resolve::WaitInWindow);
    a100.confirmed_expensive = true;
    assert_eq!(resolve(&a100, ctx(&i, now, &exp)), Resolve::Replay);
    // Heure murale reculée (requested_at dans le futur) : jamais Expired.
    let future = app_record("cv-abcd1234-f", RuntimeState::Requested, at(20_000));
    assert_eq!(resolve(&future, ctx(&i, now, &exp)), Resolve::WaitInWindow);
}

// --- ENF-RES-011 : période de la réconciliation ---------------------------

#[test]
fn partial_res_011_period_doubles_up_to_10_min_then_resets() {
    let mut p = Duration::from_secs(60);
    let mut seen = vec![p.as_secs()];
    for _ in 0..5 {
        p = next_reconcile_period(p, true);
        seen.push(p.as_secs());
    }
    assert_eq!(seen, vec![60, 120, 240, 480, 600, 600]);
    assert_eq!(next_reconcile_period(p, false), Duration::from_secs(60));
}

// --- ENF-RES-012 : santé de Jupyter (03 §3.2), règle pure -------------------

#[test]
fn partial_res_012_only_a_persistent_failure_of_an_app_request_makes_ready_or_busy_unreachable() {
    use collabview_core::gateway::GatewayError;
    use collabview_core::runtime::{JupyterRequest, after_jupyter_answer, after_jupyter_failure};
    let e500 = GatewayError::Unreachable {
        http_status: Some(500),
    };
    let network = GatewayError::Unreachable { http_status: None };
    // Second 404 à corps vide après rafraîchissement : rendu `Unreachable`
    // (404) par le `RuntimeSupervisor`.
    let second_404 = GatewayError::Unreachable {
        http_status: Some(404),
    };
    // Délai dépassé après les relances : erreur réseau (décision du
    // 2026-12-12, 03 §3.2).
    let timeout = GatewayError::Timeout;
    for state in [RuntimeState::Ready, RuntimeState::Busy] {
        for e in [&e500, &network, &second_404, &timeout] {
            assert_eq!(
                after_jupyter_failure(state, JupyterRequest::AppRequest, e),
                Some(RuntimeState::Unreachable),
                "{state:?} {e:?}"
            );
            // Jamais par `/api/status` seul, ni par `/api/kernels/{id}`
            // juste après la fermeture d'une WebSocket.
            for req in [
                JupyterRequest::Status,
                JupyterRequest::KernelAfterSocketClose,
            ] {
                assert_eq!(after_jupyter_failure(state, req, e), None, "{req:?}");
            }
        }
        // Un 404 à corps vide seul (avant rejeu), un fichier absent ou un
        // refus ne sont pas des échecs persistants.
        for e in [
            GatewayError::ProxyTokenRejected,
            GatewayError::FileNotFound,
            GatewayError::Rejected { http_status: 403 },
        ] {
            assert_eq!(
                after_jupyter_failure(state, JupyterRequest::AppRequest, &e),
                None,
                "{e:?}"
            );
        }
    }
    // Hors de `ready`/`busy` : aucun changement d'état.
    for state in [
        RuntimeState::Requested,
        RuntimeState::Starting,
        RuntimeState::Unreachable,
        RuntimeState::Stopping,
        RuntimeState::Stopped,
        RuntimeState::Lost,
        RuntimeState::Failed,
    ] {
        assert_eq!(
            after_jupyter_failure(state, JupyterRequest::AppRequest, &e500),
            None,
            "{state:?}"
        );
    }
    // Jupyter de nouveau joignable : `unreachable → ready` seulement.
    assert_eq!(
        after_jupyter_answer(RuntimeState::Unreachable),
        Some(RuntimeState::Ready)
    );
    for state in [
        RuntimeState::Ready,
        RuntimeState::Busy,
        RuntimeState::Stopping,
    ] {
        assert_eq!(after_jupyter_answer(state), None, "{state:?}");
    }
}
