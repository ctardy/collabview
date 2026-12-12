//! Client OAuth de l'utilisateur (modèle A, 05 §2) et scopes (05 §3).

use collabview_core::SecretString;
use serde::Deserialize;

use crate::error::LoginError;

/// Scope Colab en lecture et écriture.
pub const SCOPE_COLAB: &str = "https://www.googleapis.com/auth/colaboratory";
/// Scope Colab en lecture seule.
pub const SCOPE_COLAB_READONLY: &str = "https://www.googleapis.com/auth/colaboratory.readonly";

/// Scopes demandés (05 §3 ; `openid email` : Q8 encore ouverte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeChoice {
    /// `colaboratory` + `openid` + `email` (défaut).
    Full,
    /// `colaboratory.readonly` + `openid` + `email`.
    Readonly,
}

impl ScopeChoice {
    /// Scope Colab dont l'octroi est vérifié (EXF-AUTH-007).
    #[must_use]
    pub fn colab_scope(self) -> &'static str {
        match self {
            Self::Full => SCOPE_COLAB,
            Self::Readonly => SCOPE_COLAB_READONLY,
        }
    }

    /// Tous les scopes demandés, en une fois (pas d'autorisation
    /// incrémentale pour les applications installées, 05 §1).
    #[must_use]
    pub fn requested(self) -> Vec<&'static str> {
        vec![self.colab_scope(), "openid", "email"]
    }
}

/// Identifiants du client « Desktop » de l'utilisateur.
pub struct ClientCredentials {
    /// `client_id` (non secret).
    pub client_id: String,
    /// `client_secret` : exigé par Google à l'échange du code et au
    /// rafraîchissement (CONNAISSANCES, contraire à la doc) ; non
    /// confidentiel pour une application de bureau, mais jamais affiché.
    pub client_secret: SecretString,
}

impl std::fmt::Debug for ClientCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientCredentials")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret)
            .finish()
    }
}

/// Forme du fichier JSON téléchargé depuis la console Google Cloud pour un
/// client « Desktop app » (clé `installed`, lue par la sonde du jalon 0).
#[derive(Deserialize)]
struct ClientFile {
    installed: Option<Installed>,
}

#[derive(Deserialize)]
struct Installed {
    client_id: Option<String>,
    client_secret: Option<String>,
}

impl ClientCredentials {
    /// Lit le fichier JSON du client « Desktop ».
    ///
    /// # Errors
    /// [`LoginError::ClientFile`] : JSON illisible, clé `installed` absente
    /// (pas un client « Desktop »), `client_id` ou `client_secret` absent.
    /// Le message ne reprend jamais le contenu du fichier.
    pub fn from_google_json(bytes: &[u8]) -> Result<Self, LoginError> {
        let file: ClientFile = serde_json::from_slice(bytes).map_err(|e| {
            LoginError::ClientFile(format!(
                "fichier du client OAuth illisible (JSON invalide, ligne {}, colonne {})",
                e.line(),
                e.column()
            ))
        })?;
        let Some(installed) = file.installed else {
            return Err(LoginError::ClientFile(
                "ce fichier n'est pas un client OAuth « Desktop app » (clé `installed` absente)"
                    .to_owned(),
            ));
        };
        let client_id = installed
            .client_id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| LoginError::ClientFile("`client_id` absent du fichier".to_owned()))?;
        let client_secret = installed
            .client_secret
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                LoginError::ClientFile(
                    "`client_secret` absent du fichier : Google l'exige à l'échange du code"
                        .to_owned(),
                )
            })?;
        Ok(Self {
            client_id,
            client_secret: SecretString::new(client_secret),
        })
    }
}
