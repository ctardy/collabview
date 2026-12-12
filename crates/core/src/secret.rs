//! Chaîne secrète non affichable (ENF-OBS-004, ENF-SEC-001).
//!
//! Le tampon reçu est repris sans copie et effacé (`zeroize`) à la
//! libération (ENF-AUTH-003 ; `zeroize` admis dans `collabview-core` par
//! décision du 2026-12-11). Un clone est un second tampon, effacé lui aussi.

use std::fmt;

use zeroize::{Zeroize, ZeroizeOnDrop};

/// Valeur secrète (jeton, secret client). `Debug` affiche `[REDACTED]` ;
/// pas de `Display` : la valeur ne sort que par [`SecretString::expose_secret`].
#[derive(Clone)]
pub struct SecretString(String);

/// Texte affiché à la place d'une valeur secrète.
pub const REDACTED: &str = "[REDACTED]";

impl SecretString {
    /// Enveloppe une valeur secrète. Le tampon de `value` est conservé tel
    /// quel (aucune réallocation, donc aucune copie laissée non effacée).
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// Accès explicite à la valeur ; chaque appel est un point de revue.
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Garantie : la valeur est effacée à la libération (voir `Drop`).
impl ZeroizeOnDrop for SecretString {}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}
