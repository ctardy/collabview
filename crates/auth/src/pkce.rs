//! PKCE `S256` (EXF-AUTH-001), `state` (EXF-AUTH-002) et analyse du texte
//! collé par l'utilisateur (EXF-AUTH-006).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use collabview_core::SecretString;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;
use zeroize::Zeroize as _;

use crate::error::LoginError;

/// Octets aléatoires du `code_verifier` et du `state` : 32 octets, soit
/// 43 caractères base64url (05 §4 ; 256 bits pour le `state`).
const RANDOM_BYTES: usize = 32;

/// `code_verifier` (secret) et son `code_challenge` S256.
pub struct Pkce {
    /// `code_verifier` : 43 caractères non réservés (RFC 7636 §4.1).
    pub verifier: SecretString,
    /// `code_challenge` = base64url(SHA-256(verifier)).
    pub challenge: String,
}

impl std::fmt::Debug for Pkce {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pkce")
            .field("verifier", &self.verifier)
            .finish_non_exhaustive()
    }
}

/// Chaîne base64url de [`RANDOM_BYTES`] octets du générateur du système.
fn random_b64() -> Result<SecretString, LoginError> {
    let mut buf = [0_u8; RANDOM_BYTES];
    getrandom::fill(&mut buf)
        .map_err(|e| LoginError::Setup(format!("générateur aléatoire du système : {e}")))?;
    let s = URL_SAFE_NO_PAD.encode(buf);
    buf.zeroize();
    Ok(SecretString::new(s))
}

impl Pkce {
    /// Tire un `code_verifier` du générateur cryptographique du système.
    ///
    /// # Errors
    /// [`LoginError::Setup`] si le générateur est indisponible.
    pub fn generate() -> Result<Self, LoginError> {
        let verifier = random_b64()?;
        let challenge = challenge_s256(verifier.expose_secret());
        Ok(Self {
            verifier,
            challenge,
        })
    }
}

/// `code_challenge` S256 : base64url sans remplissage de SHA-256(verifier).
#[must_use]
pub fn challenge_s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// `state` de 256 bits (EXF-AUTH-002).
///
/// # Errors
/// [`LoginError::Setup`] si le générateur est indisponible.
pub fn generate_state() -> Result<SecretString, LoginError> {
    random_b64()
}

/// Comparaison en temps constant (EXF-AUTH-002) ; un `state` attendu vide
/// ne correspond jamais.
#[must_use]
pub fn state_matches(expected: &SecretString, received: &str) -> bool {
    let e = expected.expose_secret().as_bytes();
    !e.is_empty() && bool::from(e.ct_eq(received.as_bytes()))
}

/// Texte collé par l'utilisateur (repli manuel, EXF-AUTH-006). `Debug`
/// masque le `code` et le `state` (ENF-AUTH-003).
#[derive(Clone, PartialEq, Eq)]
pub enum Pasted {
    /// URL complète de retour : paramètres `code`, `error`, `state`.
    Callback {
        /// `code`.
        code: Option<String>,
        /// `error` (ex. `access_denied`).
        error: Option<String>,
        /// `state`.
        state: Option<String>,
    },
    /// Code seul : le `state` ne peut pas être vérifié (avertissement).
    CodeOnly(String),
    /// Ni l'un ni l'autre.
    Invalid,
}

impl std::fmt::Debug for Pasted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mask = |v: &Option<String>| v.as_ref().map(|_| collabview_core::secret::REDACTED);
        match self {
            Self::Callback { code, error, state } => f
                .debug_struct("Callback")
                .field("code", &mask(code))
                .field("error", error)
                .field("state", &mask(state))
                .finish(),
            Self::CodeOnly(_) => f
                .debug_tuple("CodeOnly")
                .field(&collabview_core::secret::REDACTED)
                .finish(),
            Self::Invalid => f.write_str("Invalid"),
        }
    }
}

/// Classe le texte collé : une URL (`…://…`) qui porte `code` ou `error`,
/// un code seul (un mot sans `://`), ou rien d'exploitable.
#[must_use]
pub fn parse_pasted(text: &str) -> Pasted {
    let t = text.trim();
    if t.is_empty() || t.chars().any(char::is_whitespace) {
        return Pasted::Invalid;
    }
    if !t.contains("://") {
        return Pasted::CodeOnly(t.to_owned());
    }
    let Ok(url) = reqwest::Url::parse(t) else {
        return Pasted::Invalid;
    };
    let (mut code, mut error, mut state) = (None, None, None);
    for (k, v) in url.query_pairs() {
        let slot = match k.as_ref() {
            "code" => &mut code,
            "error" => &mut error,
            "state" => &mut state,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(v.into_owned());
        }
    }
    if code.is_none() && error.is_none() {
        return Pasted::Invalid;
    }
    Pasted::Callback { code, error, state }
}
