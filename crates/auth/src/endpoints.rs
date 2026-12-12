//! Points d'accès OAuth de Google et garde réseau (ENF-PRIV-001, ENF-TST-004).
//!
//! - Binaire publié (sans `test-fakes`) : seuls les trois points d'accès
//!   de 05 §1 sont admis ([`OAuthEndpoints::loopback`] n'existe pas).
//! - Build de test (`test-fakes`) : tout point d'accès doit viser l'hôte
//!   `127.0.0.1` ; les vrais points d'accès Google sont refusés, ce qui
//!   empêche tout test de les contacter.

use reqwest::Url;

use crate::error::LoginError;

/// Point d'autorisation (05 §1).
pub const GOOGLE_AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Point de jeton (05 §1).
pub const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
/// Point de révocation (05 §1).
pub const GOOGLE_REVOKE: &str = "https://oauth2.googleapis.com/revoke";

/// Type de build, pour la garde réseau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildKind {
    /// Binaire publié : sans `test-fakes`.
    Published,
    /// Build de test : avec `test-fakes`.
    TestFakes,
}

impl BuildKind {
    /// Type du build courant.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(feature = "test-fakes") {
            Self::TestFakes
        } else {
            Self::Published
        }
    }
}

/// Les trois points d'accès OAuth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthEndpoints {
    authorize: Url,
    token: Url,
    revoke: Url,
}

fn parse(s: &str) -> Result<Url, LoginError> {
    Url::parse(s).map_err(|e| LoginError::Setup(format!("URL de point d'accès invalide : {e}")))
}

impl OAuthEndpoints {
    /// Points d'accès réels de Google.
    ///
    /// # Panics
    /// Jamais : constantes valides (vérifié par les tests).
    #[must_use]
    pub fn production() -> Self {
        match (
            parse(GOOGLE_AUTHORIZE),
            parse(GOOGLE_TOKEN),
            parse(GOOGLE_REVOKE),
        ) {
            (Ok(authorize), Ok(token), Ok(revoke)) => Self {
                authorize,
                token,
                revoke,
            },
            _ => panic!("constantes des points d'accès Google invalides"),
        }
    }

    /// Faux OAuth local : `<base>/auth`, `<base>/token`, `<base>/revoke`,
    /// seulement sous `test-fakes`.
    ///
    /// # Errors
    /// URL illisible, ou hôte autre que `127.0.0.1`.
    #[cfg(feature = "test-fakes")]
    pub fn loopback(base: &str) -> Result<Self, LoginError> {
        let mut base = parse(base)?;
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        let join = |p: &str| {
            base.join(p)
                .map_err(|e| LoginError::Setup(format!("URL de point d'accès invalide : {e}")))
        };
        let endpoints = Self {
            authorize: join("auth")?,
            token: join("token")?,
            revoke: join("revoke")?,
        };
        check_endpoints(BuildKind::TestFakes, &endpoints)?;
        Ok(endpoints)
    }

    /// Point d'autorisation.
    #[must_use]
    pub fn authorize(&self) -> &Url {
        &self.authorize
    }

    /// Point de jeton.
    #[must_use]
    pub fn token(&self) -> &Url {
        &self.token
    }

    /// Point de révocation.
    #[must_use]
    pub fn revoke(&self) -> &Url {
        &self.revoke
    }
}

/// Garde réseau des points d'accès.
///
/// # Errors
/// [`LoginError::Setup`] si un point d'accès n'est pas admis pour ce type
/// de build.
pub fn check_endpoints(kind: BuildKind, e: &OAuthEndpoints) -> Result<(), LoginError> {
    let urls = [&e.authorize, &e.token, &e.revoke];
    match kind {
        BuildKind::TestFakes => {
            // Forme normalisée WHATWG : `localhost` et `[::1]` ne valent pas 127.0.0.1.
            if let Some(u) = urls.iter().find(|u| u.host_str() != Some("127.0.0.1")) {
                return Err(LoginError::Setup(format!(
                    "build de test : seul 127.0.0.1 est admis (hôte refusé : {})",
                    u.host_str().unwrap_or("<aucun>")
                )));
            }
            Ok(())
        }
        BuildKind::Published => {
            let expected = [GOOGLE_AUTHORIZE, GOOGLE_TOKEN, GOOGLE_REVOKE];
            if urls.iter().zip(expected).all(|(u, x)| u.as_str() == x) {
                Ok(())
            } else {
                Err(LoginError::Setup(
                    "binaire publié : seuls les points d'accès OAuth de Google sont admis"
                        .to_owned(),
                ))
            }
        }
    }
}
