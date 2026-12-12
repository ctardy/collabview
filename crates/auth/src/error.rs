//! Erreurs de la connexion et de la déconnexion (02 §4).
//!
//! Codes repris de la spécification : `NOT_CONFIGURED` (état
//! `not_configured`), `VAULT_UNAVAILABLE`, `VAULT_LOCKED`, `LOGIN_TIMEOUT`,
//! `SCOPE_DENIED`, `REVOKE_FAILED`. Codes **proposés** (la spécification
//! ne nomme pas ces cas) : `VAULT_ERROR`, `LOGIN_LISTENER`, `LOGIN_DENIED`,
//! `STATE_MISMATCH`, `PASTE_INVALID`, `OAUTH_REJECTED`, `OAUTH_UNAVAILABLE`,
//! `OAUTH_CONTRACT_VIOLATION`, `CLIENT_FILE_INVALID`, `AUTH_SETUP`,
//! `LOGIN_FINISHED`.
//!
//! Aucun message ne contient de secret : ni jeton, ni code, ni `state`,
//! ni `code_verifier`, ni secret client.

use collabview_core::ErrorKind;
use collabview_core::auth::VaultError;

/// Échec d'une connexion, d'une déconnexion ou de la configuration OAuth.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    /// Aucun client OAuth configuré (`oauth.client_id` vide ou secret
    /// client absent du coffre).
    #[error(
        "NOT_CONFIGURED : client OAuth non configuré (renseigner oauth.client_id et fournir le fichier du client « Desktop »)"
    )]
    NotConfigured,
    /// Coffre indisponible, verrouillé ou en erreur (ENF-AUTH-002, 006).
    #[error("{code} : {0}", code = vault_code(.0))]
    Vault(VaultError),
    /// Écoute de bouclage impossible.
    #[error("LOGIN_LISTENER : écoute sur 127.0.0.1 impossible : {0}")]
    Listener(String),
    /// Aucune réponse en 5 min (EXF-AUTH-003).
    #[error(
        "LOGIN_TIMEOUT : aucune réponse de Google en 5 min. Si Google a affiché « Erreur 403 : access_denied », ajoutez votre compte comme utilisateur test du projet Google Cloud (Audience > Test users), puis recommencez"
    )]
    Timeout,
    /// Google a renvoyé une erreur à la redirection (ex. `access_denied`).
    #[error("LOGIN_DENIED : Google a refusé la connexion ({0})")]
    Denied(String),
    /// `state` absent ou différent dans l'URL collée (EXF-AUTH-006).
    #[error("STATE_MISMATCH : l'URL collée ne correspond pas à cette connexion ; recommencez")]
    StateMismatch,
    /// Texte collé qui n'est ni une URL de retour ni un code.
    #[error("PASTE_INVALID : collez l'URL complète de la barre d'adresse (ou le code seul)")]
    PasteInvalid,
    /// Scope Colab non accordé ; le jeton obtenu a été révoqué (EXF-AUTH-007).
    #[error(
        "SCOPE_DENIED : le scope {missing} n'a pas été accordé ; recommencez en cochant l'accès à Colab sur l'écran de consentement (le jeton obtenu a été révoqué)"
    )]
    ScopeDenied {
        /// Scope manquant.
        missing: String,
    },
    /// Refus du point de jeton (RFC 6749 §5.2).
    #[error("OAUTH_REJECTED : refus du serveur OAuth ({error}{})", .description.as_deref().map(|d| format!(" : {d}")).unwrap_or_default())]
    Rejected {
        /// Code d'erreur OAuth (`invalid_grant`, `invalid_client`…).
        error: String,
        /// `error_description`, s'il est présent.
        description: Option<String>,
    },
    /// Serveur OAuth injoignable, 5xx ou délai dépassé.
    #[error("OAUTH_UNAVAILABLE : serveur OAuth indisponible (statut HTTP : {http_status:?})")]
    Unavailable {
        /// Statut HTTP, absent pour une erreur réseau.
        http_status: Option<u16>,
    },
    /// Réponse non conforme (champ obligatoire absent, JSON illisible).
    #[error("OAUTH_CONTRACT_VIOLATION : réponse OAuth non conforme : {0}")]
    Protocol(String),
    /// Fichier du client OAuth illisible ou d'un autre type que « Desktop ».
    #[error("CLIENT_FILE_INVALID : {0}")]
    ClientFile(String),
    /// Préparation impossible (générateur aléatoire, client HTTP, point
    /// d'accès refusé par la garde réseau).
    #[error("AUTH_SETUP : {0}")]
    Setup(String),
    /// La connexion est déjà terminée (collage tardif).
    #[error("LOGIN_FINISHED : cette connexion est terminée")]
    Finished,
    /// Changement d'état de connexion absent de 03 §3.1 (EXF-DAT-005).
    #[error("ILLEGAL_TRANSITION : {0}")]
    IllegalTransition(collabview_core::DomainError),
}

fn vault_code(e: &VaultError) -> &'static str {
    match e {
        VaultError::Unavailable => "VAULT_UNAVAILABLE",
        VaultError::Locked => "VAULT_LOCKED",
        VaultError::Backend(_) => "VAULT_ERROR",
    }
}

/// Longueur maximale d'un code d'erreur OAuth reçu de l'extérieur.
pub(crate) const OAUTH_ERROR_MAX: usize = 64;

/// Code d'erreur OAuth reçu par le callback ou collé (`error=`), donnée non
/// fiable : seuls les caractères ASCII imprimables sont gardés, au plus
/// [`OAUTH_ERROR_MAX`], avant tout journal ou affichage (pas d'injection
/// de lignes ni de séquences de terminal).
pub(crate) fn sanitize_oauth_error(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(OAUTH_ERROR_MAX)
        .collect()
}

impl LoginError {
    /// Code stable de `AppError` (02 §4).
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotConfigured => "NOT_CONFIGURED",
            Self::Vault(e) => vault_code(e),
            Self::Listener(_) => "LOGIN_LISTENER",
            Self::Timeout => "LOGIN_TIMEOUT",
            Self::Denied(_) => "LOGIN_DENIED",
            Self::StateMismatch => "STATE_MISMATCH",
            Self::PasteInvalid => "PASTE_INVALID",
            Self::ScopeDenied { .. } => "SCOPE_DENIED",
            Self::Rejected { .. } => "OAUTH_REJECTED",
            Self::Unavailable { .. } => "OAUTH_UNAVAILABLE",
            Self::Protocol(_) => "OAUTH_CONTRACT_VIOLATION",
            Self::ClientFile(_) => "CLIENT_FILE_INVALID",
            Self::Setup(_) => "AUTH_SETUP",
            Self::Finished => "LOGIN_FINISHED",
            Self::IllegalTransition(_) => "ILLEGAL_TRANSITION",
        }
    }

    /// Classement (02 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Vault(e) => e.kind(),
            Self::Unavailable { .. } | Self::Listener(_) => ErrorKind::Retryable,
            Self::Protocol(_) | Self::Setup(_) | Self::IllegalTransition(_) => ErrorKind::Fatal,
            Self::NotConfigured
            | Self::Timeout
            | Self::Denied(_)
            | Self::StateMismatch
            | Self::PasteInvalid
            | Self::ScopeDenied { .. }
            | Self::Rejected { .. }
            | Self::ClientFile(_)
            | Self::Finished => ErrorKind::UserAction,
        }
    }
}

impl From<VaultError> for LoginError {
    fn from(e: VaultError) -> Self {
        Self::Vault(e)
    }
}
