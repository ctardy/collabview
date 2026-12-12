//! Point unique de journalisation des transitions d'état (EXF-DAT-005).
//!
//! Le domaine (`collabview_core::state`) décide si un arc existe et renvoie
//! `DomainError::IllegalTransition` sinon ; il ne journalise pas (décision
//! du 2026-12-11). Tout service d'engine qui change l'état d'un runtime ou
//! d'une exécution passe par [`transition`] : refus en `ERROR`, changement
//! en `INFO` (ENF-OBS-003), avec le champ de corrélation de la machine
//! (10 §2). La machine de connexion est journalisée par `collabview-auth`
//! (`collabview_auth::transition`), qui ne dépend pas d'engine.

use collabview_core::DomainError;
use collabview_core::state::{Correlation, StateMachine};

/// Applique l'arc `from → to` de l'entité `id` et le journalise.
///
/// # Errors
/// [`DomainError::IllegalTransition`] si l'arc n'existe pas dans 03 §3 ;
/// l'appelant garde alors l'état `from`.
pub fn transition<S: StateMachine>(id: &str, from: S, to: S) -> Result<S, DomainError> {
    let result = from.transition(to);
    // Les noms de champ de `tracing` sont statiques : une branche par champ
    // de corrélation, choisie par un `match` exhaustif sur `S::CORRELATION`.
    macro_rules! log {
        ($($field:ident)?) => {
            match &result {
                Ok(_) => tracing::info!(
                    op = "state_transition",
                    machine = S::MACHINE,
                    from = from.as_str(),
                    to = to.as_str(),
                    $($field = id,)?
                    "changement d'état"
                ),
                Err(e) => tracing::error!(
                    op = "state_transition",
                    machine = S::MACHINE,
                    from = from.as_str(),
                    to = to.as_str(),
                    $($field = id,)?
                    error = %e,
                    "transition interdite (IllegalTransition)"
                ),
            }
        };
    }
    match S::CORRELATION {
        Correlation::RuntimeId => log!(runtime_id),
        Correlation::RunId => log!(run_id),
        Correlation::None => log!(),
    }
    result
}
