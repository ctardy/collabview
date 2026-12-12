//! Types des ports `TokenProvider` et `SecretVault` (05, ADR-007).
//!
//! Créés au lot 1a pour compiler les ports, précisés au lot 1c : états de
//! connexion ([`AuthState`]), refus OAuth et violation de protocole.

use crate::error::ErrorKind;
use crate::secret::SecretString;

/// Jeton d'accès OAuth, gardé en mémoire seulement (EXF-AUTH-010).
#[derive(Debug, Clone)]
pub struct AccessToken(pub SecretString);

/// Clé d'une entrée du coffre du système (service `collabview`, 05 §6).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VaultKey(pub String);

/// Erreur du port `TokenProvider` (02 §4).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// `invalid_grant` : état `reauth_required` (EXF-AUTH-011).
    #[error("reconnexion nécessaire")]
    ReauthRequired,
    /// Aucune connexion établie.
    #[error("non connecté")]
    NotConnected,
    /// Client OAuth non configuré (`client_id` vide ou secret client absent
    /// du coffre) : `NOT_CONFIGURED`.
    #[error("client OAuth non configuré")]
    NotConfigured,
    /// Coffre indisponible (`vault_unavailable`, ENF-AUTH-002).
    #[error("coffre indisponible : {0}")]
    Vault(#[from] VaultError),
    /// Serveur OAuth injoignable, 5xx ou délai dépassé (pas de relance
    /// automatique : la spécification n'en prévoit pas pour OAuth).
    #[error("serveur OAuth indisponible")]
    Unavailable,
    /// Refus du point de jeton autre que `invalid_grant` (ex.
    /// `invalid_client`) : code d'erreur OAuth (RFC 6749 §5.2), sans secret.
    #[error("refus du serveur OAuth : {0}")]
    Rejected(String),
    /// Réponse du serveur OAuth non conforme (champ obligatoire absent…).
    #[error("réponse OAuth non conforme : {0}")]
    Protocol(String),
    /// Changement d'état de connexion absent de 03 §3.1 (EXF-DAT-005).
    #[error("{0}")]
    IllegalTransition(crate::ids::DomainError),
}

impl AuthError {
    /// Classement (02 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::ReauthRequired | Self::NotConnected | Self::NotConfigured => {
                ErrorKind::UserAction
            }
            Self::Vault(e) => e.kind(),
            Self::Unavailable => ErrorKind::Retryable,
            Self::Rejected(_) => ErrorKind::UserAction,
            Self::Protocol(_) | Self::IllegalTransition(_) => ErrorKind::Fatal,
        }
    }
}

/// Erreur du port `SecretVault` (02 §4, ENF-AUTH-002, ENF-AUTH-006).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    /// Aucun magasin de secrets disponible.
    #[error("coffre du système absent")]
    Unavailable,
    /// Délai de 30 s dépassé (`VAULT_LOCKED`, ENF-AUTH-006).
    #[error("coffre du système verrouillé")]
    Locked,
    /// Erreur rapportée par le magasin (message sans secret).
    #[error("erreur du coffre : {0}")]
    Backend(String),
}

impl VaultError {
    /// Classement (02 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Unavailable | Self::Locked => ErrorKind::UserAction,
            Self::Backend(_) => ErrorKind::Fatal,
        }
    }
}

/// Cause d'un coffre indisponible (ENF-AUTH-002, ENF-AUTH-004, ENF-AUTH-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultUnavailableCause {
    /// Aucun magasin de secrets utilisable (composant absent).
    Missing,
    /// Magasin verrouillé ou en attente de déverrouillage (`VAULT_LOCKED`).
    Locked,
    /// Erreur rapportée par le magasin.
    Failed,
}

impl VaultUnavailableCause {
    /// Cause correspondant à une erreur du coffre.
    #[must_use]
    pub fn of(error: &VaultError) -> Self {
        match error {
            VaultError::Unavailable => Self::Missing,
            VaultError::Locked => Self::Locked,
            VaultError::Backend(_) => Self::Failed,
        }
    }
}

/// État de connexion (05 ; noms de la spécification : `not_configured`,
/// `disconnected`, `connected`, `reauth_required`, `vault_unavailable`).
///
/// Machine à états : `crate::state` (03 §3.1, EXF-DAT-005) ; tout
/// changement passe par `collabview_auth::transition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    /// Aucun client OAuth configuré (`oauth.client_id` vide).
    NotConfigured,
    /// Client configuré, aucun jeton de rafraîchissement.
    Disconnected,
    /// Jeton de rafraîchissement présent dans le coffre.
    Connected,
    /// `invalid_grant` au rafraîchissement (EXF-AUTH-011, ENF-RES-002).
    ReauthRequired,
    /// Coffre indisponible : connexion impossible (ENF-AUTH-002).
    VaultUnavailable(VaultUnavailableCause),
}

impl AuthState {
    /// Nom stable de l'état (05).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::Disconnected => "disconnected",
            Self::Connected => "connected",
            Self::ReauthRequired => "reauth_required",
            Self::VaultUnavailable(_) => "vault_unavailable",
        }
    }
}
