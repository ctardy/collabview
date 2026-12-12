//! Types du port `UserConfirm` (boîte de dialogue native, ENF-SEC-008).
//!
//! **Types minimaux créés au lot 1a** pour compiler le port ; le contenu
//! de la demande sera précisé avec la première confirmation (jalon 3).

use crate::error::ErrorKind;

/// Demande de confirmation : clé i18n du message et ses paramètres, sur le
/// modèle de `AppError { messageKey, params }` (02 §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmRequest {
    /// Clé i18n du message.
    pub message_key: String,
    /// Paramètres du message.
    pub params: Vec<(String, String)>,
}

/// Erreur du port `UserConfirm`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfirmError {
    /// La boîte de dialogue n'a pas pu s'ouvrir.
    #[error("boîte de dialogue de confirmation indisponible : {0}")]
    Unavailable(String),
}

impl ConfirmError {
    /// Classement (02 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        ErrorKind::Fatal
    }
}
