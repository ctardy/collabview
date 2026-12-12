//! Types du port `ColabControl` (API REST Colab, 04 §2).
//!
//! Champs alignés au lot 1b sur la copie épinglée du contrat
//! (`crates/colab-api/contract/`, révision 20261210, EXF-COL-001) :
//! valeurs `*_UNSPECIFIED` des énumérations `Key.variant` et `Key.shape`,
//! `Runtime.version` facultatif (« Optional »), erreurs d'authentification
//! et refus non classés.

use time::UtcDateTime;
use uuid::Uuid;

use crate::auth::AuthError;
use crate::error::ErrorKind;
use crate::ids::RuntimeName;
use crate::secret::SecretString;

/// Niveau d'abonnement (03 §1). Valeur inconnue conservée brute (EXF-COL-004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriptionTier {
    /// `SUBSCRIPTION_TIER_FREE`.
    Free,
    /// `SUBSCRIPTION_TIER_PRO`.
    Pro,
    /// `SUBSCRIPTION_TIER_PRO_PLUS`.
    ProPlus,
    /// `SUBSCRIPTION_TIER_UNSPECIFIED`.
    Unspecified,
    /// Valeur d'énumération inconnue, brute.
    Unknown(String),
}

/// Réponse de `GET /v1beta/subscription` : `Subscription {name, tier}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    /// Nom de ressource renvoyé par l'API.
    pub name: String,
    /// Niveau d'abonnement.
    pub tier: SubscriptionTier,
}

/// `RuntimeSpec.key.variant` (03 §1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Variant {
    /// `VARIANT_CPU`.
    Cpu,
    /// `VARIANT_GPU`.
    Gpu,
    /// `VARIANT_TPU`.
    Tpu,
    /// `VARIANT_UNSPECIFIED` (valeur par défaut du contrat, « unused »).
    Unspecified,
    /// Valeur inconnue, brute (EXF-COL-004).
    Unknown(String),
}

/// `RuntimeSpec.key.shape` (03 §1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Shape {
    /// `SHAPE_STANDARD`.
    Standard,
    /// `SHAPE_HIGHMEM`.
    Highmem,
    /// `SHAPE_UNSPECIFIED` (valeur par défaut du contrat, « unused »).
    Unspecified,
    /// Valeur inconnue, brute (EXF-COL-004).
    Unknown(String),
}

/// Clé d'un type de runtime : `{variant, accelerator, shape}` (03 §1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RuntimeSpecKey {
    /// CPU, GPU ou TPU.
    pub variant: Variant,
    /// Accélérateur, ex. `T4` ; `NONE` pour le CPU.
    pub accelerator: String,
    /// Forme standard ou highmem.
    pub shape: Shape,
}

/// Type de runtime et éligibilité du compte (champ absent = non éligible,
/// CONNAISSANCES 2026-12-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSpec {
    /// Clé du type.
    pub key: RuntimeSpecKey,
    /// Le compte peut-il créer ce type ?
    pub eligible: bool,
}

/// Demande de création : `POST /v1beta/runtimes?runtimeId=<id>&requestId=<uuid4>`,
/// corps `Runtime {runtimeSpec, version?}` (04 §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRuntime {
    /// Nom (et donc `runtimeId`) du runtime à créer.
    pub name: RuntimeName,
    /// `requestId` UUID4, stocké avant l'appel (idempotence, 04 §2).
    pub request_id: Uuid,
    /// Type demandé.
    pub spec: RuntimeSpecKey,
    /// Version facultative du runtime.
    pub version: Option<String>,
}

/// Référence d'une opération longue (`Operation.name`, `operations/...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationRef {
    /// Nom de ressource de l'opération.
    pub name: String,
}

/// Code `google.rpc.Code` `ALREADY_EXISTS` : notre `runtimeId` existe déjà,
/// succès idempotent (04 §4).
pub const RPC_ALREADY_EXISTS: i32 = 6;

/// Code `google.rpc.Code` `FAILED_PRECONDITION` : création refusée (ex.
/// `NO_RUNTIMES`), jamais relancée (ENF-COL-006).
pub const RPC_FAILED_PRECONDITION: i32 = 9;

/// Échec d'une opération (`google.rpc.Status` + `ErrorInfo`, 04 §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationFailure {
    /// Code `google.rpc.Code` (ex. 9 = `FAILED_PRECONDITION`, 6 = `ALREADY_EXISTS`).
    pub code: i32,
    /// `ErrorInfo.reason`, s'il est présent (ex. `NO_RUNTIMES`).
    pub reason: Option<String>,
    /// `Status.message`, s'il est présent (voir [`ColabMessage`]).
    pub message: Option<ColabMessage>,
}

/// Message brut d'une erreur Colab (`Status.message`). Il peut contenir un
/// identifiant interne du compte (CONNAISSANCES, `NO_RUNTIMES` du
/// 2026-12-11) : `Debug` ne l'affiche jamais, il n'est jamais journalisé,
/// et tout affichage passe par [`ColabMessage::masked`].
#[derive(Clone)]
pub struct ColabMessage(SecretString);

impl ColabMessage {
    /// Enveloppe un message brut.
    #[must_use]
    pub fn new(raw: String) -> Self {
        Self(SecretString::new(raw))
    }

    /// Message brut, non masqué : à n'utiliser que pour des comparaisons.
    #[must_use]
    pub fn expose_raw(&self) -> &str {
        self.0.expose_secret()
    }

    /// Message affichable : identifiants de compte masqués
    /// ([`mask_account_ids`]).
    #[must_use]
    pub fn masked(&self) -> String {
        mask_account_ids(self.0.expose_secret())
    }
}

impl std::fmt::Debug for ColabMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(crate::secret::REDACTED)
    }
}

impl PartialEq for ColabMessage {
    /// Égalité de valeur (comparaisons et tests).
    fn eq(&self, other: &Self) -> bool {
        self.expose_raw() == other.expose_raw()
    }
}
impl Eq for ColabMessage {}

/// Préfixe de l'identifiant de compte dans les messages Colab (forme
/// `gaiaID=<chiffres>`, constatée le 2026-12-11 dans un `NO_RUNTIMES`).
const ACCOUNT_ID_PREFIX: &str = "gaiaID=";
/// Remplaçant des chiffres masqués.
pub const MASKED_ACCOUNT_ID: &str = "<masqué>";

/// Remplace chaque identifiant de compte `gaiaID=<chiffres>` par
/// `gaiaID=<masqué>` ; le reste du texte est inchangé.
#[must_use]
pub fn mask_account_ids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(ACCOUNT_ID_PREFIX) {
        let after = pos + ACCOUNT_ID_PREFIX.len();
        out.push_str(&rest[..after]);
        let digits = rest[after..].bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            out.push_str(MASKED_ACCOUNT_ID);
        }
        rest = &rest[after + digits..];
    }
    out.push_str(rest);
    out
}

/// État d'une opération après `wait_operation` (04 §2 : `:wait` est « au
/// mieux » et peut rendre la main avant la fin).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationStatus {
    /// `done = false` au terme de l'attente.
    Pending,
    /// `done = true` avec la réponse : le `Runtime` complet.
    Succeeded(RemoteRuntime),
    /// `done = true` avec `error`.
    Failed(OperationFailure),
}

/// `connectionInfo` d'un runtime. `url` et `token` sont des secrets (04 §2,
/// CONNAISSANCES : jeton du proxy en clair dans les réponses).
#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    /// URL authentifiée du serveur Jupyter (seul l'hôte est journalisé).
    pub url: SecretString,
    /// Jeton court `X-Colab-Runtime-Proxy-Token` (~1 h).
    pub token: SecretString,
    /// Expiration du jeton court.
    pub expire_time: UtcDateTime,
}

impl PartialEq for ConnectionInfo {
    /// Égalité de valeur sur tous les champs, secrets compris. Ce n'est pas
    /// une vérification d'authentification (aucune exigence de temps
    /// constant) : elle sert aux comparaisons de valeurs et aux tests.
    fn eq(&self, other: &Self) -> bool {
        self.url.expose_secret() == other.url.expose_secret()
            && self.token.expose_secret() == other.token.expose_secret()
            && self.expire_time == other.expire_time
    }
}
impl Eq for ConnectionInfo {}

/// Ressource `Runtime` de l'API : `{name, runtimeSpec, version, connectionInfo}`.
/// Elle n'a aucun champ d'état (03 §3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRuntime {
    /// `runtimes/{id}`.
    pub name: RuntimeName,
    /// Type du runtime.
    pub spec: RuntimeSpecKey,
    /// Version de l'image (« Optional » dans le contrat ; absente = la plus récente).
    pub version: Option<String>,
    /// Accès au serveur Jupyter.
    pub connection: ConnectionInfo,
}

/// Erreur du port `ColabControl` (02 §4 ; situations du tableau 04 §4).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ColabError {
    /// HTTP 429 / `RESOURCE_EXHAUSTED` après toutes les relances (`COLAB_RATE_LIMITED`).
    #[error("quota de requêtes Colab dépassé")]
    RateLimited,
    /// `FAILED_PRECONDITION` sur création : jamais relancé (ENF-COL-006).
    #[error("Colab a refusé la création (raison : {reason:?})")]
    FailedPrecondition {
        /// `ErrorInfo.reason` brut.
        reason: Option<String>,
        /// `Status.message` (jamais journalisé ; afficher `masked()`).
        message: Option<ColabMessage>,
    },
    /// HTTP 401 après un rafraîchissement : reconnexion nécessaire.
    #[error("jeton OAuth refusé par Colab")]
    Unauthorized,
    /// Le fournisseur de jeton OAuth a échoué avant l'appel (port `TokenProvider`).
    #[error("jeton OAuth indisponible : {0}")]
    Auth(#[from] AuthError),
    /// Refus non classé par le tableau 04 §4 (ex. 400 `INVALID_ARGUMENT`,
    /// 409, opération terminée par un code autre que 6 ou 9) : jamais
    /// relancé ; `status` et `reason` bruts pour le diagnostic.
    #[error(
        "Colab a refusé la requête (HTTP {http_status:?}, code {rpc_code:?}, statut {status:?}, raison {reason:?})"
    )]
    Rejected {
        /// Statut HTTP, absent pour une opération terminée en erreur.
        http_status: Option<u16>,
        /// Code `google.rpc.Code` d'une opération, s'il y en a un.
        rpc_code: Option<i32>,
        /// `error.status` du corps d'erreur Google (ex. `INVALID_ARGUMENT`).
        status: Option<String>,
        /// `ErrorInfo.reason`, s'il est présent.
        reason: Option<String>,
    },
    /// HTTP 403 `PERMISSION_DENIED`.
    #[error("accès refusé par Colab (raison : {reason:?})")]
    PermissionDenied {
        /// `ErrorInfo.reason` brut.
        reason: Option<String>,
    },
    /// HTTP 404 sur une ressource Colab.
    #[error("ressource Colab absente")]
    NotFound,
    /// Délai dépassé (ENF-COL-004).
    #[error("délai dépassé")]
    Timeout,
    /// 5xx ou erreur réseau après relances.
    #[error("Colab indisponible (statut HTTP : {http_status:?})")]
    Unavailable {
        /// Statut HTTP, absent pour une erreur réseau.
        http_status: Option<u16>,
    },
    /// Réponse non conforme au contrat épinglé (`COLAB_CONTRACT_VIOLATION`, ENF-RES-010).
    #[error("réponse Colab non conforme au contrat épinglé (révision {revision}) : {detail}")]
    ContractViolation {
        /// Révision du contrat épinglé.
        revision: String,
        /// Champ ou règle en défaut.
        detail: String,
    },
}

impl ColabError {
    /// Classement (04 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::RateLimited | Self::Timeout | Self::Unavailable { .. } => ErrorKind::Retryable,
            Self::FailedPrecondition { .. }
            | Self::Unauthorized
            | Self::PermissionDenied { .. }
            | Self::NotFound => ErrorKind::UserAction,
            Self::Auth(e) => e.kind(),
            Self::ContractViolation { .. } | Self::Rejected { .. } => ErrorKind::Fatal,
        }
    }
}

impl SubscriptionTier {
    /// Valeur de l'API (`SUBSCRIPTION_TIER_*`), ou valeur inconnue brute,
    /// affichée telle quelle (EXF-COL-004).
    #[must_use]
    pub fn api_value(&self) -> &str {
        match self {
            Self::Free => "SUBSCRIPTION_TIER_FREE",
            Self::Pro => "SUBSCRIPTION_TIER_PRO",
            Self::ProPlus => "SUBSCRIPTION_TIER_PRO_PLUS",
            Self::Unspecified => "SUBSCRIPTION_TIER_UNSPECIFIED",
            Self::Unknown(raw) => raw,
        }
    }
}

impl Variant {
    /// Valeur lue (API ou base) : une valeur inconnue est conservée telle
    /// quelle (`Unknown`, 03 §1) ; l'appelant la signale en `WARN`.
    #[must_use]
    pub fn from_api_value(raw: &str) -> Self {
        match raw {
            "VARIANT_CPU" => Self::Cpu,
            "VARIANT_GPU" => Self::Gpu,
            "VARIANT_TPU" => Self::Tpu,
            "VARIANT_UNSPECIFIED" => Self::Unspecified,
            other => Self::Unknown(other.to_owned()),
        }
    }

    /// Valeur de l'API (`VARIANT_*`), ou valeur inconnue brute, affichée
    /// telle quelle (EXF-COL-004).
    #[must_use]
    pub fn api_value(&self) -> &str {
        match self {
            Self::Cpu => "VARIANT_CPU",
            Self::Gpu => "VARIANT_GPU",
            Self::Tpu => "VARIANT_TPU",
            Self::Unspecified => "VARIANT_UNSPECIFIED",
            Self::Unknown(raw) => raw,
        }
    }
}

impl Shape {
    /// Valeur lue (API ou base) : une valeur inconnue est conservée telle
    /// quelle (`Unknown`, 03 §1) ; l'appelant la signale en `WARN`.
    #[must_use]
    pub fn from_api_value(raw: &str) -> Self {
        match raw {
            "SHAPE_STANDARD" => Self::Standard,
            "SHAPE_HIGHMEM" => Self::Highmem,
            "SHAPE_UNSPECIFIED" => Self::Unspecified,
            other => Self::Unknown(other.to_owned()),
        }
    }

    /// Valeur de l'API (`SHAPE_*`), ou valeur inconnue brute, affichée
    /// telle quelle (EXF-COL-004).
    #[must_use]
    pub fn api_value(&self) -> &str {
        match self {
            Self::Standard => "SHAPE_STANDARD",
            Self::Highmem => "SHAPE_HIGHMEM",
            Self::Unspecified => "SHAPE_UNSPECIFIED",
            Self::Unknown(raw) => raw,
        }
    }
}
