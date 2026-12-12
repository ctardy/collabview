//! Entité `RuntimeSession` (03 §1, table `runtime_session` de 03 §4) :
//! un runtime Colab connu de l'application.
//!
//! Nom Rust : [`RuntimeRecord`], car `ports::RuntimeSession` désigne déjà la
//! session Jupyter d'un runtime (port du lot 2b-1). Les champs suivent les
//! colonnes de la table, sans en ajouter.
//!
//! **Un seul type** (décision du jalon 4) : cette entité du domaine est aussi
//! la ligne lue et écrite par le dépôt (`repo::RuntimeRepo`, réexportée par
//! `repo::RuntimeRecord`). L'adaptateur `collabview-store` convertit chaque
//! colonne vers le type du domaine et refuse toute valeur hors des listes
//! fermées (`StoreError::InvalidStoredValue`).

use std::time::Duration;

use time::UtcDateTime;
use uuid::Uuid;

use crate::colab::RuntimeSpecKey;
use crate::cost::{CuRate, RuntimeUsage};
use crate::gateway::GatewayError;
use crate::ids::{InstallationId, RuntimeId};
use crate::state::RuntimeState;

/// `origin` (03 §3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// Créé par cette installation (ou reclassé, EXF-RTM-009).
    App,
    /// Trouvé dans `runtimes.list` sans avoir été créé par cette installation.
    Discovered,
}

impl Origin {
    /// Toutes les valeurs (liste fermée de 03 §4).
    pub const ALL: [Self; 2] = [Self::App, Self::Discovered];

    /// Valeur persistée (`origin`, 03 §4).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Discovered => "discovered",
        }
    }

    /// Valeur lue ; `None` hors de la liste fermée.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.as_str() == value)
    }
}

/// `stop_reason` (03 §3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopReason {
    /// Arrêt demandé par l'utilisateur.
    User,
    /// Inactivité (EXF-CST-010).
    Idle,
    /// Plafond de session (EXF-CST-012).
    SessionCap,
    /// Plafond journalier (EXF-CST-013).
    DailyCap,
    /// Arrêt d'urgence (EXF-CST-014).
    Emergency,
    /// Fermeture de l'application (ENF-CNC-002, ENF-CNC-003).
    AppExit,
    /// Disparu sans `delete` de notre part (réconciliation, `lost`).
    External,
    /// Création en échec (refus, délai de démarrage dépassé).
    CreationFailed,
    /// Arrêt préventif avant l'expiration de l'autorisation (EXF-CST-018).
    Preventive,
}

impl StopReason {
    /// Toutes les valeurs (liste fermée de 03 §3.2 et 06 §2).
    pub const ALL: [Self; 9] = [
        Self::User,
        Self::Idle,
        Self::SessionCap,
        Self::DailyCap,
        Self::Emergency,
        Self::AppExit,
        Self::External,
        Self::CreationFailed,
        Self::Preventive,
    ];

    /// Valeur lue ; `None` hors de la liste fermée.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == value)
    }

    /// Valeur persistée (`stop_reason`, 03 §3.2).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Idle => "idle",
            Self::SessionCap => "session_cap",
            Self::DailyCap => "daily_cap",
            Self::Emergency => "emergency",
            Self::AppExit => "app_exit",
            Self::External => "external",
            Self::CreationFailed => "creation_failed",
            Self::Preventive => "preventive",
        }
    }
}

/// Un runtime connu de l'application (ligne de `runtime_session`, 03 §4).
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeRecord {
    /// `id` = `runtime_id` Colab.
    pub id: RuntimeId,
    /// Origine.
    pub origin: Origin,
    /// Type (`variant`, `accelerator`, `shape`).
    pub key: RuntimeSpecKey,
    /// `requestId` envoyé à `create` (idempotence, 04 §2).
    pub request_id: Option<Uuid>,
    /// Nom de l'opération de création, dès la réponse du `POST`.
    pub operation_name: Option<String>,
    /// État dérivé localement (03 §3.2).
    pub state: RuntimeState,
    /// Motif d'arrêt, posé dès que l'application demande la fin du runtime.
    pub stop_reason: Option<StopReason>,
    /// Demande de création ; `None` pour un runtime `discovered`.
    pub requested_at: Option<UtcDateTime>,
    /// Première observation (= `requested_at` pour l'origine `app`).
    pub first_seen_at: UtcDateTime,
    /// Passage à `ready`.
    pub ready_at: Option<UtcDateTime>,
    /// `delete` confirmé (ou fin constatée) ; posé aussi à l'entrée en
    /// `failed` (fin de la période comptée, 06 §3).
    pub stopped_at: Option<UtcDateTime>,
    /// Dernière activité (EXF-CST-011), heure murale persistée.
    pub last_activity_at: UtcDateTime,
    /// Taux figé à la création ; `None` = coût inconnu (06 §3).
    pub rate: Option<CuRate>,
    /// Création d'un type cher confirmée (EXF-RTM-005).
    pub confirmed_expensive: bool,
    /// Plafond de session relevé pour ce runtime, en CU (EXF-CST-012) ;
    /// `None` : plafond de la configuration (`guards.session_cap_cu`).
    pub session_cap_cu: Option<f64>,
    /// Passage en `stopping` (heure murale) ; `None` si le runtime n'y est
    /// jamais passé.
    pub stopping_since: Option<UtcDateTime>,
}

impl RuntimeRecord {
    /// Enregistrement `requested` d'une création, écrit **avant** l'appel
    /// `create` (06 §2, EXF-RTM-002).
    #[must_use]
    pub fn requested(
        id: RuntimeId,
        key: RuntimeSpecKey,
        request_id: Uuid,
        now: UtcDateTime,
        rate: Option<CuRate>,
        confirmed_expensive: bool,
    ) -> Self {
        Self {
            id,
            origin: Origin::App,
            key,
            request_id: Some(request_id),
            operation_name: None,
            state: RuntimeState::Requested,
            stop_reason: None,
            requested_at: Some(now),
            first_seen_at: now,
            ready_at: None,
            stopped_at: None,
            last_activity_at: now,
            rate,
            confirmed_expensive,
            session_cap_cu: None,
            stopping_since: None,
        }
    }

    /// Runtime trouvé dans `runtimes.list` et inconnu de la base.
    ///
    /// État initial `ready` : **choix signalé** (zone d'ombre de 03 §3.2,
    /// qui n'a pas d'arc d'entrée pour un runtime vu pour la première fois
    /// dans la liste). Il est vivant chez Colab, et la réconciliation ne
    /// sonde pas Jupyter (EXF-RTM-022). Pour l'origine `app` (reclassement,
    /// EXF-RTM-009), la date de demande est inconnue : `requested_at` =
    /// première observation, comme pour le coût minimum d'un `discovered`.
    #[must_use]
    pub fn observed(
        id: RuntimeId,
        origin: Origin,
        key: RuntimeSpecKey,
        now: UtcDateTime,
        rate: Option<CuRate>,
    ) -> Self {
        Self {
            id,
            origin,
            key,
            request_id: None,
            operation_name: None,
            state: RuntimeState::Ready,
            stop_reason: None,
            requested_at: match origin {
                Origin::App => Some(now),
                Origin::Discovered => None,
            },
            first_seen_at: now,
            ready_at: Some(now),
            stopped_at: None,
            last_activity_at: now,
            rate,
            confirmed_expensive: false,
            session_cap_cu: None,
            stopping_since: None,
        }
    }

    /// Vrai si le runtime est actif : hors de `stopped`, `lost` et `failed`,
    /// comme l'index `runtime_active` de 03 §4. Seul `stopped` est final
    /// (03 §3.2) : un `lost` peut réapparaître (`lost → ready`) et un
    /// `failed` être rattaché (`failed → starting`), mais aucun des deux ne
    /// compte comme actif tant que la réconciliation ne l'a pas fait.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !matches!(
            self.state,
            RuntimeState::Stopped | RuntimeState::Lost | RuntimeState::Failed
        )
    }

    /// Vrai si ce runtime compte dans le plafond de runtimes simultanés
    /// créés par l'application (EXF-RTM-007).
    #[must_use]
    pub fn counts_toward_max(&self) -> bool {
        self.origin == Origin::App && self.is_active()
    }

    /// Période d'activité pour l'estimation de coût (06 §3) : depuis
    /// `requested_at` (ou `first_seen_at` pour un `discovered`, minimum),
    /// jusqu'à `stopped_at` ou `now`.
    #[must_use]
    pub fn usage(&self, now: UtcDateTime) -> RuntimeUsage {
        let (start, minimum) = match (self.origin, self.requested_at) {
            (Origin::App, Some(at)) => (at, false),
            _ => (self.first_seen_at, true),
        };
        RuntimeUsage {
            rate: self.rate,
            start,
            end: self.stopped_at.unwrap_or(now),
            minimum,
        }
    }
}

/// Préfixe réservé des identifiants de cette installation :
/// `cv-<installation>-` (EXF-DAT-001, EXF-RTM-009).
#[must_use]
pub fn installation_prefix(installation: &InstallationId) -> String {
    format!("cv-{}-", installation.as_str())
}

/// Classement d'un runtime distant inconnu de la base (EXF-RTM-009) : le
/// préfixe de **cette** installation donne `app` ; tout autre identifiant,
/// y compris un `cv-` d'une autre installation, donne `discovered`.
#[must_use]
pub fn classify_unknown(id: &RuntimeId, installation: &InstallationId) -> Origin {
    if id.as_str().starts_with(&installation_prefix(installation)) {
        Origin::App
    } else {
        Origin::Discovered
    }
}

/// Vrai si `id` a la forme `cv-<8 caractères>-…` d'une installation
/// collabview (la nôtre ou une autre) : libellé « créé par une autre
/// installation » (EXF-RTM-009, passe 2, R-4).
#[must_use]
pub fn is_other_installation(id: &RuntimeId, installation: &InstallationId) -> bool {
    let s = id.as_str();
    let other = s
        .strip_prefix("cv-")
        .and_then(|rest| rest.get(..9))
        .is_some_and(|seg| {
            seg.ends_with('-')
                && seg[..8]
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    other && classify_unknown(id, installation) == Origin::Discovered
}

/// Durée d'une période de coût en heures pleines, pour l'affichage d'un
/// coût horaire (EXF-RTM-030) : CU estimés pour une heure au taux figé.
#[must_use]
pub fn hourly_cost(rate: Option<CuRate>) -> Option<f64> {
    rate.map(|r| crate::cost::estimated_cu(r, Duration::from_secs(3600)))
}

/// Requête au serveur Jupyter d'un runtime, pour la règle de santé
/// (03 §3.2, ENF-RES-012).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JupyterRequest {
    /// Sonde `GET {url}/api/status` : un 500 n'est pas une panne à lui seul.
    Status,
    /// `GET {url}/api/kernels/{id}` juste après la fermeture d'une
    /// WebSocket : un 500 n'est pas une panne (CONNAISSANCES).
    KernelAfterSocketClose,
    /// Toute autre requête que l'application fait au runtime (`contents`,
    /// `files`…), après les relances d'ENF-COL-001 et, pour un 404 à corps
    /// vide, après le rafraîchissement du jeton court et le rejeu.
    AppRequest,
}

/// État suivant après l'échec `error` de `request` sur un runtime dans
/// l'état `state` (03 §3.2, ENF-RES-012) ; `None` : aucun changement.
///
/// `ready`/`busy → unreachable` seulement sur un échec persistant d'une
/// requête de l'application : 5xx ou erreur réseau après les relances,
/// ou second 404 à corps vide après rafraîchissement (tous rendus
/// [`GatewayError::Unreachable`]), ou délai dépassé après les relances
/// ([`GatewayError::Timeout`], tenu pour une erreur réseau, décision du
/// 2026-12-12, 03 §3.2). Jamais sur `/api/status` ni sur
/// `/api/kernels/{id}` juste après une fermeture de WebSocket.
#[must_use]
pub fn after_jupyter_failure(
    state: RuntimeState,
    request: JupyterRequest,
    error: &GatewayError,
) -> Option<RuntimeState> {
    let persistent = matches!(
        error,
        GatewayError::Unreachable { .. } | GatewayError::Timeout
    );
    let ready_or_busy = matches!(state, RuntimeState::Ready | RuntimeState::Busy);
    (request == JupyterRequest::AppRequest && persistent && ready_or_busy)
        .then_some(RuntimeState::Unreachable)
}

/// État suivant quand Jupyter a répondu (03 §3.2 : `unreachable → ready`,
/// « Jupyter de nouveau joignable ») ; `None` : aucun changement.
#[must_use]
pub fn after_jupyter_answer(state: RuntimeState) -> Option<RuntimeState> {
    (state == RuntimeState::Unreachable).then_some(RuntimeState::Ready)
}
