//! Machines à états du domaine (03 §3, EXF-DAT-005).
//!
//! Chaque machine est la liste exacte des arcs des diagrammes de 03 §3 ;
//! toute autre transition est refusée par
//! [`DomainError::IllegalTransition`]. Le domaine ne journalise rien
//! (décision du 2026-12-11) : `collabview-engine` journalise le refus en
//! `ERROR`, en un point unique (`collabview_engine::transition`).
//!
//! Choix de conception : une transition est décrite par l'état visé (la
//! cause de l'arc, « Jupyter répond », « delete confirmé »…, relève du
//! service qui la constate). Les états initiaux sont ceux du diagramme
//! (`[*] -->`).
//!
//! Couverture au jalon 1 : connexion (03 §3.1), runtime (03 §3.2) et
//! exécution (03 §3.3). La machine de connexion suit les transitions réelles
//! du service d'authentification du lot 1c (diagramme amendé le 2026-12-11) ;
//! elle est journalisée par `collabview-auth`, qui ne dépend pas d'engine
//! (`collabview_auth::transition`).

use crate::auth::{AuthState, VaultUnavailableCause};
use crate::ids::DomainError;

/// Champ de corrélation des journaux d'une machine (10 §2). Un `match`
/// exhaustif sur cette énumération choisit le champ : vérifié à la
/// compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Correlation {
    /// `runtime_id`.
    RuntimeId,
    /// `run_id`.
    RunId,
    /// Aucun identifiant d'entité (état unique de l'application).
    None,
}

/// Une machine à états de 03 §3.
pub trait StateMachine: Copy + Eq + std::fmt::Debug + Send + Sync + 'static {
    /// Nom de la machine dans les erreurs et les journaux.
    const MACHINE: &'static str;
    /// Champ de corrélation des journaux.
    const CORRELATION: Correlation;
    /// Tous les états.
    const ALL: &'static [Self];
    /// États initiaux (`[*] -->` du diagramme).
    const INITIALS: &'static [Self];

    /// Nom stable de l'état (03 §3, persistance et IPC).
    fn as_str(self) -> &'static str;

    /// Vrai si l'arc `self → to` figure dans le diagramme.
    fn allows(self, to: Self) -> bool;

    /// État final : aucun arc sortant (`--> [*]`).
    #[must_use]
    fn is_final(self) -> bool {
        Self::ALL.iter().all(|&to| !self.allows(to))
    }

    /// Applique l'arc `self → to`.
    ///
    /// # Errors
    /// [`DomainError::IllegalTransition`] si l'arc n'existe pas ; l'état
    /// courant reste alors inchangé (c'est à l'appelant de le conserver).
    fn transition(self, to: Self) -> Result<Self, DomainError> {
        if self.allows(to) {
            Ok(to)
        } else {
            Err(DomainError::IllegalTransition {
                machine: Self::MACHINE,
                from: self.as_str(),
                to: to.as_str(),
            })
        }
    }
}

/// État d'un runtime (`RuntimeSession.state`, 03 §3.2), dérivé localement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeState {
    /// Enregistré avant l'appel `create`.
    Requested,
    /// Opération terminée ou rattachement ; Jupyter pas encore prêt.
    Starting,
    /// Jupyter répond.
    Ready,
    /// Au moins un run actif.
    Busy,
    /// Jupyter injoignable après rafraîchissement du jeton.
    Unreachable,
    /// Arrêt demandé.
    Stopping,
    /// `delete` confirmé.
    Stopped,
    /// Absent de `runtimes.list` sans `delete` de notre part.
    Lost,
    /// Création refusée ou délai de démarrage dépassé.
    Failed,
}

impl StateMachine for RuntimeState {
    const MACHINE: &'static str = "runtime";
    const CORRELATION: Correlation = Correlation::RuntimeId;
    const ALL: &'static [Self] = &[
        Self::Requested,
        Self::Starting,
        Self::Ready,
        Self::Busy,
        Self::Unreachable,
        Self::Stopping,
        Self::Stopped,
        Self::Lost,
        Self::Failed,
    ];
    const INITIALS: &'static [Self] = &[Self::Requested];

    fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Busy => "busy",
            Self::Unreachable => "unreachable",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Lost => "lost",
            Self::Failed => "failed",
        }
    }

    fn allows(self, to: Self) -> bool {
        use RuntimeState::{
            Busy, Failed, Lost, Ready, Requested, Starting, Stopped, Stopping, Unreachable,
        };
        // Arcs du diagramme de 03 §3.2, un par ligne, dans l'ordre du diagramme.
        matches!(
            (self, to),
            (Requested, Starting)
                | (Requested, Failed)
                | (Starting, Ready)
                | (Starting, Failed)
                | (Ready, Busy)
                | (Busy, Ready)
                | (Ready, Unreachable)
                | (Busy, Unreachable)
                | (Unreachable, Ready)
                | (Ready, Stopping)
                | (Busy, Stopping)
                | (Unreachable, Stopping)
                | (Stopping, Stopped)
                | (Ready, Lost)
                | (Busy, Lost)
                | (Unreachable, Lost)
                | (Failed, Starting)
                // Décision du 2026-12-11 : un `lost` de nouveau présent
                // redevient suivi (06 §5 ; arc reporté dans 03 §3.2 le
                // 2026-12-12).
                | (Lost, Ready)
        )
    }
}

/// État d'une exécution (`Run.state`, 03 §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunState {
    /// En attente d'un runtime et d'une place libre.
    Pending,
    /// Envoi des entrées.
    Uploading,
    /// Processus lancé (pid reçu).
    Running,
    /// `status.json` contient `exit_code` : collecte des artefacts.
    Collecting,
    /// `exit_code = 0` et artefacts vérifiés.
    Succeeded,
    /// Échec (`failure_reason`).
    Failed,
    /// Annulation en cours (`cancel.request` déposé, 07 §4.1).
    Cancelling,
    /// Annulé.
    Cancelled,
    /// Runtime perdu ou arrêté pendant le run.
    Interrupted,
}

impl StateMachine for RunState {
    const MACHINE: &'static str = "run";
    const CORRELATION: Correlation = Correlation::RunId;
    const ALL: &'static [Self] = &[
        Self::Pending,
        Self::Uploading,
        Self::Running,
        Self::Collecting,
        Self::Succeeded,
        Self::Failed,
        Self::Cancelling,
        Self::Cancelled,
        Self::Interrupted,
    ];
    const INITIALS: &'static [Self] = &[Self::Pending];

    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Uploading => "uploading",
            Self::Running => "running",
            Self::Collecting => "collecting",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelling => "cancelling",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }

    fn allows(self, to: Self) -> bool {
        use RunState::{
            Cancelled, Cancelling, Collecting, Failed, Interrupted, Pending, Running, Succeeded,
            Uploading,
        };
        // Arcs du diagramme de 03 §3.3, un par ligne, dans l'ordre du diagramme.
        matches!(
            (self, to),
            (Pending, Uploading)
                | (Uploading, Running)
                | (Running, Collecting)
                | (Collecting, Succeeded)
                | (Collecting, Failed)
                | (Pending, Cancelled)
                | (Uploading, Cancelling)
                | (Running, Cancelling)
                | (Cancelling, Cancelled)
                | (Uploading, Failed)
                | (Running, Interrupted)
                | (Pending, Interrupted)
                | (Uploading, Interrupted)
                | (Collecting, Interrupted)
                // Décisions du 2026-12-12 (jalon 5, lot A0, 03 §3.3) :
                // lancement impossible avant tout envoi (`launch_error`,
                // setup en échec par exemple) ; processus terminé de
                // lui-même pendant l'annulation (`status.json` porte une
                // issue autre que `cancelled`) : collecte normale ; runtime
                // perdu pendant l'annulation. Une annulation pendant
                // `collecting` reste refusée (aucun arc).
                | (Pending, Failed)
                | (Cancelling, Collecting)
                | (Cancelling, Interrupted)
        )
    }
}

/// Machine de connexion (`AuthState`, 03 §3.1). La cause d'indisponibilité
/// du coffre n'est pas un état : `vault_unavailable` est un seul état, et un
/// changement de cause n'est pas une transition (`collabview-auth` le
/// traite à part). `ALL` liste les trois causes pour que chaque valeur
/// possible soit couverte par les tests.
impl StateMachine for AuthState {
    const MACHINE: &'static str = "auth";
    const CORRELATION: Correlation = Correlation::None;
    const ALL: &'static [Self] = &[
        Self::NotConfigured,
        Self::Disconnected,
        Self::Connected,
        Self::ReauthRequired,
        Self::VaultUnavailable(VaultUnavailableCause::Missing),
        Self::VaultUnavailable(VaultUnavailableCause::Locked),
        Self::VaultUnavailable(VaultUnavailableCause::Failed),
    ];
    // `[*] -->` : tout résultat de la sonde du coffre au démarrage.
    const INITIALS: &'static [Self] = Self::ALL;

    fn as_str(self) -> &'static str {
        AuthState::as_str(self)
    }

    fn allows(self, to: Self) -> bool {
        use AuthState::{Connected, Disconnected, NotConfigured, ReauthRequired, VaultUnavailable};
        // Arcs du diagramme de 03 §3.1, un par ligne, dans l'ordre du diagramme.
        matches!(
            (self, to),
            (NotConfigured, VaultUnavailable(_))
                | (Disconnected, Connected)
                | (Disconnected, VaultUnavailable(_))
                | (Connected, Disconnected)
                | (Connected, ReauthRequired)
                | (Connected, VaultUnavailable(_))
                | (ReauthRequired, Connected)
                | (ReauthRequired, Disconnected)
                | (ReauthRequired, VaultUnavailable(_))
                | (VaultUnavailable(_), NotConfigured)
                | (VaultUnavailable(_), Disconnected)
                | (VaultUnavailable(_), Connected)
                | (VaultUnavailable(_), ReauthRequired)
        )
    }
}
