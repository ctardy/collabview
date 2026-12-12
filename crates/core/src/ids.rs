//! Identifiants du domaine : runtime (EXF-DAT-001), installation, ULID.

use crate::error::ErrorKind;

/// Erreurs du domaine (02 §4 : `DomainError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    /// Identifiant de runtime non conforme à la règle de l'API (EXF-DAT-001).
    #[error("identifiant de runtime invalide {value:?} : {rule}")]
    InvalidRuntimeId {
        /// Valeur refusée.
        value: String,
        /// Règle enfreinte.
        rule: &'static str,
    },
    /// Identifiant d'installation non conforme (8 caractères `[a-z0-9]`, EXF-DAT-008).
    #[error("identifiant d'installation invalide {value:?} : {rule}")]
    InvalidInstallationId {
        /// Valeur refusée.
        value: String,
        /// Règle enfreinte.
        rule: &'static str,
    },
    /// Transition absente des machines à états de 03 §3 (EXF-DAT-005).
    /// Le domaine ne journalise pas : `collabview-engine` la journalise en
    /// `ERROR` (décision du 2026-12-11).
    #[error("transition interdite ({machine}) : {from} → {to}")]
    IllegalTransition {
        /// Machine concernée (`runtime`, `run`).
        machine: &'static str,
        /// État courant.
        from: &'static str,
        /// État visé, refusé.
        to: &'static str,
    },
}

impl DomainError {
    /// Classement (02 §4) : un identifiant invalide ou une transition
    /// interdite casse un invariant.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        ErrorKind::Fatal
    }
}

/// Alphabet Crockford base32 en minuscules (sans i, l, o, u).
const CROCKFORD_LOWER: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// Longueur maximale d'un `runtime_id` (règle de l'API, EXF-DAT-001).
pub const RUNTIME_ID_MAX_LEN: usize = 63;

/// Longueur d'un identifiant d'installation (EXF-DAT-008).
pub const INSTALLATION_ID_LEN: usize = 8;

/// ULID (128 bits), rendu en 26 caractères Crockford base32 minuscules.
///
/// **Type minimal créé au lot 1a** : la crate `ulid` n'est pas dans la liste
/// des dépendances admises de `collabview-core` (02 §2). Le tirage (heure +
/// aléa) relève d'un service avec I/O (lot du jalon 3, EXF-DAT-008) ; le
/// domaine ne fait que l'encodage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ulid(u128);

impl Ulid {
    /// ULID à partir de sa valeur brute sur 128 bits.
    #[must_use]
    pub fn from_u128(value: u128) -> Self {
        Self(value)
    }

    /// Les 26 caractères Crockford base32, en minuscules.
    #[must_use]
    pub fn to_lowercase_string(self) -> String {
        // 26 × 5 = 130 bits : le premier caractère ne porte que les 3 bits
        // de poids fort (d'où « 7 » au plus), comme dans la spécification ULID.
        (0..26)
            .rev()
            .map(|i| {
                // Le masque garantit un index < 32.
                let index = ((self.0 >> (5 * i)) & 0x1f) as usize;
                char::from(CROCKFORD_LOWER[index])
            })
            .collect()
    }
}

/// Identifiant d'installation : 8 caractères `[a-z0-9]` (EXF-DAT-008).
/// Le tirage et le stockage (fichier `installation-id`) arrivent au jalon 3.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InstallationId(String);

impl InstallationId {
    /// Valide et construit un identifiant d'installation.
    ///
    /// # Errors
    /// [`DomainError::InvalidInstallationId`] si la valeur n'a pas exactement
    /// 8 caractères `[a-z0-9]`.
    pub fn parse(value: &str) -> Result<Self, DomainError> {
        let invalid = |rule| DomainError::InvalidInstallationId {
            value: value.to_owned(),
            rule,
        };
        if value.len() != INSTALLATION_ID_LEN {
            return Err(invalid("exactement 8 caractères attendus"));
        }
        if !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        {
            return Err(invalid("caractères autorisés : a-z et 0-9"));
        }
        Ok(Self(value.to_owned()))
    }

    /// Valeur textuelle.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identifiant de runtime (`runtime_id`), conforme à la règle de l'API
/// (EXF-DAT-001). Seul [`RuntimeId::parse`] et [`RuntimeId::for_app`] le
/// construisent : une valeur non conforme ne peut pas exister.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RuntimeId(String);

impl RuntimeId {
    /// Valide une valeur reçue (API, base) contre la règle de l'API.
    ///
    /// # Errors
    /// [`DomainError::InvalidRuntimeId`] avec la règle enfreinte.
    pub fn parse(value: &str) -> Result<Self, DomainError> {
        let invalid = |rule| DomainError::InvalidRuntimeId {
            value: value.to_owned(),
            rule,
        };
        let bytes = value.as_bytes();
        let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
            return Err(invalid("au moins 1 caractère"));
        };
        if bytes.len() > RUNTIME_ID_MAX_LEN {
            return Err(invalid("au plus 63 caractères"));
        }
        if !bytes
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(invalid("caractères autorisés : a-z, 0-9 et -"));
        }
        if !first.is_ascii_lowercase() {
            return Err(invalid("doit commencer par une lettre"));
        }
        if last == b'-' {
            return Err(invalid("doit finir par une lettre ou un chiffre"));
        }
        Ok(Self(value.to_owned()))
    }

    /// Identifiant d'un runtime créé par cette installation :
    /// `cv-<installation>-<ulid en minuscules>` (38 caractères).
    #[must_use]
    pub fn for_app(installation: &InstallationId, ulid: Ulid) -> Self {
        // Conforme par construction : « cv- » (lettre en tête), 8 car.
        // [a-z0-9] validés, « - », 26 car. Crockford minuscules (finit par
        // une lettre ou un chiffre) ; 38 caractères ≤ 63. Prouvé par les
        // tests de propriétés de EXF-DAT-001.
        Self(format!(
            "cv-{}-{}",
            installation.as_str(),
            ulid.to_lowercase_string()
        ))
    }

    /// Valeur textuelle.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Nom de ressource d'un runtime dans l'API : `runtimes/{runtime_id}`
/// (00 §3, glossaire « Runtime »).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RuntimeName(RuntimeId);

impl RuntimeName {
    /// Nom de ressource d'un identifiant valide.
    #[must_use]
    pub fn from_id(id: RuntimeId) -> Self {
        Self(id)
    }

    /// Identifiant du runtime.
    #[must_use]
    pub fn id(&self) -> &RuntimeId {
        &self.0
    }

    /// `runtimes/{runtime_id}`.
    #[must_use]
    pub fn resource_name(&self) -> String {
        format!("runtimes/{}", self.0.as_str())
    }
}
