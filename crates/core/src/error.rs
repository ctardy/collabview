//! Classement commun des erreurs (02 §4).

/// Classement porté par chaque erreur de l'application (02 §4) :
/// `retryable`, `user_action` ou `fatal`. Il fixe le champ `kind` de
/// `AppError` à la frontière IPC (jalon 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// Peut réussir si on réessaie (relance bornée, ENF-COL-001).
    Retryable,
    /// L'utilisateur doit agir (configuration, reconnexion, quota…).
    UserAction,
    /// Erreur non récupérable (contrat violé, invariant cassé).
    Fatal,
}

impl ErrorKind {
    /// Valeur sérialisée du champ `kind` de `AppError` (02 §4).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Retryable => "retryable",
            Self::UserAction => "user_action",
            Self::Fatal => "fatal",
        }
    }
}
