//! Point unique de journalisation des changements d'état de connexion
//! (EXF-DAT-005), sur le modèle de `collabview_engine::transition` :
//! `collabview-auth` ne dépend pas d'engine (02 §2).
//!
//! Le domaine (`collabview_core::state`, machine de 03 §3.1) décide si
//! l'arc existe. Refus : `ERROR`. Changement : `INFO`, sauf l'entrée en
//! `reauth_required`, journalisée en `ERROR` (action de l'utilisateur
//! nécessaire, garde-fous aveugles, ENF-OBS-003). Un changement de cause
//! d'indisponibilité du coffre (`vault_unavailable` → `vault_unavailable`)
//! n'est pas une transition : il est accepté et journalisé en `INFO`.

use collabview_core::DomainError;
use collabview_core::auth::AuthState;
use collabview_core::state::StateMachine;

/// Applique l'arc `from → to` de la machine de connexion et le journalise.
///
/// # Errors
/// [`DomainError::IllegalTransition`] si l'arc n'existe pas dans 03 §3.1 ;
/// l'appelant garde alors l'état `from`.
pub fn transition(from: AuthState, to: AuthState) -> Result<AuthState, DomainError> {
    if from.as_str() == to.as_str() {
        tracing::info!(
            op = "auth_state",
            state = to.as_str(),
            cause = ?to,
            "cause d'indisponibilité du coffre mise à jour"
        );
        return Ok(to);
    }
    let result = from.transition(to);
    match &result {
        Ok(AuthState::ReauthRequired) => tracing::error!(
            op = "auth_state",
            machine = AuthState::MACHINE,
            from = from.as_str(),
            to = to.as_str(),
            "reconnexion nécessaire : les garde-fous ne peuvent plus arrêter les runtimes"
        ),
        Ok(_) => tracing::info!(
            op = "auth_state",
            machine = AuthState::MACHINE,
            from = from.as_str(),
            to = to.as_str(),
            "état de connexion"
        ),
        Err(e) => tracing::error!(
            op = "auth_state",
            machine = AuthState::MACHINE,
            from = from.as_str(),
            to = to.as_str(),
            error = %e,
            "transition interdite (IllegalTransition)"
        ),
    }
    result
}
