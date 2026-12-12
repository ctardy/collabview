//! EXF-DAT-005 : les transitions ne suivent que les arcs de 03 §3.
//!
//! Les arcs attendus sont recopiés ici depuis les diagrammes de 03 §3.1,
//! §3.2 et §3.3, indépendamment de l'implémentation : une divergence entre les deux
//! listes fait échouer les tests.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use collabview_core::DomainError;
use collabview_core::auth::{AuthState, VaultUnavailableCause};
use collabview_core::state::{Correlation, RunState, RuntimeState, StateMachine};
use proptest::prelude::*;

/// 03 §3.1 (amendé le 2026-12-11), recopié du diagramme (`a --> b`).
const AUTH_ARCS: &[(&str, &str)] = &[
    ("not_configured", "vault_unavailable"),
    ("disconnected", "connected"),
    ("disconnected", "vault_unavailable"),
    ("connected", "disconnected"),
    ("connected", "reauth_required"),
    ("connected", "vault_unavailable"),
    ("reauth_required", "connected"),
    ("reauth_required", "disconnected"),
    ("reauth_required", "vault_unavailable"),
    ("vault_unavailable", "not_configured"),
    ("vault_unavailable", "disconnected"),
    ("vault_unavailable", "connected"),
    ("vault_unavailable", "reauth_required"),
];

/// 03 §3.2, recopié du diagramme (`a --> b`).
const RUNTIME_ARCS: &[(&str, &str)] = &[
    ("requested", "starting"),
    ("requested", "failed"),
    ("starting", "ready"),
    ("starting", "failed"),
    ("ready", "busy"),
    ("busy", "ready"),
    ("ready", "unreachable"),
    ("busy", "unreachable"),
    ("unreachable", "ready"),
    ("ready", "stopping"),
    ("busy", "stopping"),
    ("unreachable", "stopping"),
    ("stopping", "stopped"),
    ("ready", "lost"),
    ("busy", "lost"),
    ("unreachable", "lost"),
    ("failed", "starting"),
    // Décision du 2026-12-11 (06 §5) ; arc à reporter dans 03 §3.2.
    ("lost", "ready"),
];

/// 03 §3.3, recopié du diagramme.
const RUN_ARCS: &[(&str, &str)] = &[
    ("pending", "uploading"),
    ("uploading", "running"),
    ("running", "collecting"),
    ("collecting", "succeeded"),
    ("collecting", "failed"),
    ("pending", "cancelled"),
    ("uploading", "cancelling"),
    ("running", "cancelling"),
    ("cancelling", "cancelled"),
    ("uploading", "failed"),
    ("running", "interrupted"),
    ("pending", "interrupted"),
    ("uploading", "interrupted"),
    ("collecting", "interrupted"),
    // Décisions du 2026-12-12 (jalon 5, lot A0), reportées dans 03 §3.3.
    ("pending", "failed"),
    ("cancelling", "collecting"),
    ("cancelling", "interrupted"),
];

fn in_graph<S: StateMachine>(arcs: &[(&str, &str)], from: S, to: S) -> bool {
    arcs.contains(&(from.as_str(), to.as_str()))
}

/// Suit une séquence d'états visés depuis un état initial : chaque
/// transition acceptée est un arc du diagramme, chaque refus est une
/// `IllegalTransition` qui nomme l'arc et laisse l'état inchangé.
fn walk<S: StateMachine>(
    arcs: &[(&str, &str)],
    initial: usize,
    targets: &[S],
) -> Result<(), TestCaseError> {
    let mut state = S::INITIALS[initial % S::INITIALS.len()];
    for &to in targets {
        match state.transition(to) {
            Ok(next) => {
                prop_assert!(
                    in_graph(arcs, state, to),
                    "arc hors graphe accepté : {} → {}",
                    state.as_str(),
                    to.as_str()
                );
                prop_assert_eq!(next, to);
                state = next;
            }
            Err(e) => {
                prop_assert!(
                    !in_graph(arcs, state, to),
                    "arc du graphe refusé : {} → {}",
                    state.as_str(),
                    to.as_str()
                );
                prop_assert_eq!(
                    e,
                    DomainError::IllegalTransition {
                        machine: S::MACHINE,
                        from: state.as_str(),
                        to: to.as_str(),
                    }
                );
            }
        }
        prop_assert!(S::ALL.contains(&state));
    }
    Ok(())
}

proptest! {
    #[test]
    fn exf_dat_005_random_runtime_sequences_never_leave_the_graph(
        targets in prop::collection::vec(prop::sample::select(RuntimeState::ALL), 0..64)
    ) {
        walk(RUNTIME_ARCS, 0, &targets)?;
    }

    #[test]
    fn exf_dat_005_random_run_sequences_never_leave_the_graph(
        targets in prop::collection::vec(prop::sample::select(RunState::ALL), 0..64)
    ) {
        walk(RUN_ARCS, 0, &targets)?;
    }

    #[test]
    fn exf_dat_005_random_auth_sequences_never_leave_the_graph(
        initial in 0..AuthState::INITIALS.len(),
        targets in prop::collection::vec(prop::sample::select(AuthState::ALL), 0..64)
    ) {
        walk(AUTH_ARCS, initial, &targets)?;
    }
}

/// Toutes les paires (de, vers) : l'implémentation et la liste recopiée
/// coïncident exactement (aucun arc en plus, aucun en moins).
#[test]
fn exf_dat_005_every_pair_matches_the_diagram() {
    fn all_pairs<S: StateMachine>(arcs: &[(&str, &str)]) {
        let mut accepted = std::collections::BTreeSet::new();
        for &from in S::ALL {
            for &to in S::ALL {
                assert_eq!(
                    from.allows(to),
                    in_graph(arcs, from, to),
                    "{} : {} → {}",
                    S::MACHINE,
                    from.as_str(),
                    to.as_str()
                );
                if from.allows(to) {
                    accepted.insert((from.as_str(), to.as_str()));
                }
            }
        }
        // Aucun arc recopié n'est absent de l'implémentation.
        let expected: std::collections::BTreeSet<_> = arcs.iter().copied().collect();
        assert_eq!(accepted, expected, "{}", S::MACHINE);
    }
    all_pairs::<RuntimeState>(RUNTIME_ARCS);
    all_pairs::<RunState>(RUN_ARCS);
    all_pairs::<AuthState>(AUTH_ARCS);
}

#[test]
fn exf_dat_005_attach_arcs_are_accepted_and_stopped_to_starting_is_refused() {
    assert_eq!(
        RuntimeState::Requested.transition(RuntimeState::Starting),
        Ok(RuntimeState::Starting)
    );
    assert_eq!(
        RuntimeState::Failed.transition(RuntimeState::Starting),
        Ok(RuntimeState::Starting)
    );
    let err = RuntimeState::Stopped
        .transition(RuntimeState::Starting)
        .unwrap_err();
    assert_eq!(
        err,
        DomainError::IllegalTransition {
            machine: "runtime",
            from: "stopped",
            to: "starting",
        }
    );
    assert_eq!(err.kind(), collabview_core::ErrorKind::Fatal);
    assert_eq!(
        err.to_string(),
        "transition interdite (runtime) : stopped → starting"
    );
}

/// Arcs du run décidés le 2026-12-12 (jalon 5, lot A0, 03 §3.3) : échec
/// du lancement depuis `pending` (`launch_error`), fin du processus
/// constatée pendant l'annulation (`cancelling → collecting`), runtime
/// perdu pendant l'annulation ; une annulation pendant `collecting` est
/// refusée.
#[test]
fn exf_dat_005_run_arcs_decided_for_milestone_5() {
    assert_eq!(
        RunState::Pending.transition(RunState::Failed),
        Ok(RunState::Failed)
    );
    assert_eq!(
        RunState::Cancelling.transition(RunState::Collecting),
        Ok(RunState::Collecting)
    );
    assert_eq!(
        RunState::Cancelling.transition(RunState::Interrupted),
        Ok(RunState::Interrupted)
    );
    assert_eq!(
        RunState::Collecting.transition(RunState::Cancelling),
        Err(DomainError::IllegalTransition {
            machine: "run",
            from: "collecting",
            to: "cancelling",
        })
    );
    assert!(
        RunState::Collecting
            .transition(RunState::Cancelled)
            .is_err()
    );
}

#[test]
fn exf_dat_005_initial_and_final_states_follow_the_diagram() {
    assert_eq!(RuntimeState::INITIALS, [RuntimeState::Requested]);
    assert_eq!(RunState::INITIALS, [RunState::Pending]);
    // Connexion : tout résultat de la sonde du coffre ; aucun état final.
    assert_eq!(AuthState::INITIALS, AuthState::ALL);
    assert!(AuthState::ALL.iter().all(|s| !s.is_final()));
    assert_eq!(RuntimeState::CORRELATION, Correlation::RuntimeId);
    assert_eq!(RunState::CORRELATION, Correlation::RunId);
    assert_eq!(AuthState::CORRELATION, Correlation::None);
    // `stopped --> [*]` ; `failed` garde l'arc de rattachement, et `lost`
    // l'arc `lost → ready` (décision du 2026-12-11, à reporter dans 03 §3.2).
    let finals: Vec<&str> = RuntimeState::ALL
        .iter()
        .filter(|s| s.is_final())
        .map(|s| s.as_str())
        .collect();
    assert_eq!(finals, ["stopped"]);
    let finals: Vec<&str> = RunState::ALL
        .iter()
        .filter(|s| s.is_final())
        .map(|s| s.as_str())
        .collect();
    assert_eq!(finals, ["succeeded", "failed", "cancelled", "interrupted"]);
    // Pas d'arc réflexif : rester dans le même état n'est pas une transition.
    for &s in RuntimeState::ALL {
        assert!(s.transition(s).is_err(), "{}", s.as_str());
    }
}

#[test]
fn exf_dat_005_auth_arcs_of_the_lot_1c_service_and_refused_arcs() {
    use AuthState::{Connected, Disconnected, NotConfigured, ReauthRequired, VaultUnavailable};
    let vu = VaultUnavailable(VaultUnavailableCause::Locked);
    for (from, to) in [
        (Connected, vu),
        (ReauthRequired, Connected),
        (vu, Connected),
        (vu, NotConfigured),
        (Disconnected, Connected),
    ] {
        assert_eq!(from.transition(to), Ok(to), "{from:?} → {to:?}");
    }
    // `authorizing` n'existe pas : une connexion en cours est une opération
    // (`PendingLogin`), pas un état. Arcs refusés :
    for (from, to) in [
        (Disconnected, ReauthRequired),
        (NotConfigured, Disconnected),
        (NotConfigured, Connected),
        (Connected, NotConfigured),
        (vu, VaultUnavailable(VaultUnavailableCause::Missing)),
    ] {
        assert!(
            matches!(
                from.transition(to),
                Err(DomainError::IllegalTransition {
                    machine: "auth",
                    ..
                })
            ),
            "{from:?} → {to:?}"
        );
    }
}
