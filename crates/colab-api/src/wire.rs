//! Corps JSON de l'API, d'après la copie épinglée du contrat (EXF-COL-001),
//! et conversion stricte vers les types du domaine.
//!
//! Règles :
//! - un champ « Required » absent, une valeur mal formée ou un JSON
//!   invalide donnent `COLAB_CONTRACT_VIOLATION` avec la révision épinglée,
//!   sans aucune valeur par défaut (ENF-RES-010) ;
//! - JSON proto3 : un booléen à `false` est omis. Constaté pour `eligible`
//!   (CONNAISSANCES) ; appliqué de même à `Operation.done` (champ booléen du
//!   même encodage, la sonde du jalon 0 le traitait ainsi) ;
//! - une liste absente vaut liste vide (`runtimes.list` rend `{}`,
//!   CONNAISSANCES) ;
//! - une valeur d'énumération inconnue est conservée brute, avec un `WARN`
//!   (EXF-COL-004) ;
//! - les champs inconnus de l'API sont ignorés : la dérive du contrat est
//!   détectée par la tâche CI hebdomadaire (EXF-COL-005).
//!
//! Les messages d'erreur ne citent jamais une valeur reçue (un jeton
//! pourrait s'y trouver) : seulement le champ et la règle.

use collabview_core::colab::{
    ColabError, ColabMessage, ConnectionInfo, OperationFailure, OperationStatus, RemoteRuntime,
    RuntimeSpec, RuntimeSpecKey, Shape, Subscription, SubscriptionTier, Variant,
};
use collabview_core::{RuntimeId, RuntimeName, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::UtcDateTime;
use time::format_description::well_known::Rfc3339;

use crate::contract::CONTRACT_REVISION;

/// Violation du contrat épinglé (ENF-RES-010).
pub(crate) fn violation(detail: impl Into<String>) -> ColabError {
    ColabError::ContractViolation {
        revision: CONTRACT_REVISION.to_owned(),
        detail: detail.into(),
    }
}

/// Décode un corps JSON ; l'erreur ne cite que la catégorie et la position.
pub(crate) fn decode<T: for<'de> Deserialize<'de>>(
    body: &[u8],
    what: &str,
) -> Result<T, ColabError> {
    serde_json::from_slice(body).map_err(|e| {
        violation(format!(
            "{what} : JSON non conforme ({:?}, ligne {}, colonne {})",
            e.classify(),
            e.line(),
            e.column()
        ))
    })
}

fn required<T>(v: Option<T>, field: &str) -> Result<T, ColabError> {
    v.ok_or_else(|| violation(format!("champ requis absent : {field}")))
}

/// `Key` (`runtimeSpec`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireKey {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accelerator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
}

fn unknown_enum(field: &'static str, raw: &str) {
    tracing::warn!(field, value = raw, "valeur d'énumération inconnue");
}

fn variant_from(raw: String) -> Variant {
    let v = Variant::from_api_value(&raw);
    if matches!(v, Variant::Unknown(_)) {
        unknown_enum("variant", &raw);
    }
    v
}

fn variant_to(v: &Variant) -> Result<String, ColabError> {
    Ok(match v {
        Variant::Cpu => "VARIANT_CPU",
        Variant::Gpu => "VARIANT_GPU",
        Variant::Tpu => "VARIANT_TPU",
        Variant::Unspecified => "VARIANT_UNSPECIFIED",
        Variant::Unknown(raw) => {
            return Err(violation(format!(
                "variant « {raw} » absente du contrat épinglé : création refusée"
            )));
        }
    }
    .to_owned())
}

fn shape_from(raw: String) -> Shape {
    let s = Shape::from_api_value(&raw);
    if matches!(s, Shape::Unknown(_)) {
        unknown_enum("shape", &raw);
    }
    s
}

fn shape_to(s: &Shape) -> Result<String, ColabError> {
    Ok(match s {
        Shape::Standard => "SHAPE_STANDARD",
        Shape::Highmem => "SHAPE_HIGHMEM",
        Shape::Unspecified => "SHAPE_UNSPECIFIED",
        Shape::Unknown(raw) => {
            return Err(violation(format!(
                "shape « {raw} » absente du contrat épinglé : création refusée"
            )));
        }
    }
    .to_owned())
}

impl WireKey {
    pub(crate) fn into_domain(self, at: &str) -> Result<RuntimeSpecKey, ColabError> {
        Ok(RuntimeSpecKey {
            variant: variant_from(required(self.variant, &format!("{at}.variant"))?),
            accelerator: required(self.accelerator, &format!("{at}.accelerator"))?,
            shape: shape_from(required(self.shape, &format!("{at}.shape"))?),
        })
    }

    pub(crate) fn from_domain(k: &RuntimeSpecKey) -> Result<Self, ColabError> {
        Ok(Self {
            variant: Some(variant_to(&k.variant)?),
            accelerator: Some(k.accelerator.clone()),
            shape: Some(shape_to(&k.shape)?),
        })
    }
}

/// `Subscription`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireSubscription {
    name: Option<String>,
    tier: Option<String>,
}

impl WireSubscription {
    pub(crate) fn into_domain(self) -> Result<Subscription, ColabError> {
        let raw = required(self.tier, "tier")?;
        let tier = match raw.as_str() {
            "SUBSCRIPTION_TIER_FREE" => SubscriptionTier::Free,
            "SUBSCRIPTION_TIER_PRO" => SubscriptionTier::Pro,
            "SUBSCRIPTION_TIER_PRO_PLUS" => SubscriptionTier::ProPlus,
            "SUBSCRIPTION_TIER_UNSPECIFIED" => SubscriptionTier::Unspecified,
            _ => {
                unknown_enum("tier", &raw);
                SubscriptionTier::Unknown(raw)
            }
        };
        Ok(Subscription {
            name: required(self.name, "name")?,
            tier,
        })
    }
}

/// `RuntimeSpec`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRuntimeSpec {
    key: Option<WireKey>,
    eligible: Option<bool>,
}

/// `ListRuntimeSpecsResponse`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireRuntimeSpecs {
    runtime_specs: Option<Vec<WireRuntimeSpec>>,
}

impl WireRuntimeSpecs {
    pub(crate) fn into_domain(self) -> Result<Vec<RuntimeSpec>, ColabError> {
        self.runtime_specs
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                let at = format!("runtimeSpecs[{i}].key");
                Ok(RuntimeSpec {
                    key: required(s.key, &at)?.into_domain(&at)?,
                    // Absent = non éligible (proto3, CONNAISSANCES).
                    eligible: s.eligible.unwrap_or(false),
                })
            })
            .collect()
    }
}

/// `ConnectionInfo` : tous les champs sont « Required ».
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireConnectionInfo {
    url: Option<String>,
    token: Option<String>,
    expire_time: Option<String>,
}

/// `Runtime`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireRuntime {
    name: Option<String>,
    runtime_spec: Option<WireKey>,
    version: Option<String>,
    connection_info: Option<WireConnectionInfo>,
}

/// `runtimes/{runtime_id}` → nom du domaine.
pub(crate) fn runtime_name(raw: &str, at: &str) -> Result<RuntimeName, ColabError> {
    let id = raw
        .strip_prefix("runtimes/")
        .ok_or_else(|| violation(format!("{at} : forme runtimes/{{runtime_id}} attendue")))?;
    RuntimeId::parse(id)
        .map(RuntimeName::from_id)
        .map_err(|e| violation(format!("{at} : {e}")))
}

impl WireRuntime {
    pub(crate) fn into_domain(self, at: &str) -> Result<RemoteRuntime, ColabError> {
        let name = runtime_name(
            &required(self.name, &format!("{at}name"))?,
            &format!("{at}name"),
        )?;
        let spec_at = format!("{at}runtimeSpec");
        let spec = required(self.runtime_spec, &spec_at)?.into_domain(&spec_at)?;
        let ci = required(self.connection_info, &format!("{at}connectionInfo"))?;
        let url = required(ci.url, &format!("{at}connectionInfo.url"))?;
        let token = required(ci.token, &format!("{at}connectionInfo.token"))?;
        let expire_raw = required(ci.expire_time, &format!("{at}connectionInfo.expireTime"))?;
        let expire_time = UtcDateTime::parse(&expire_raw, &Rfc3339).map_err(|_| {
            violation(format!(
                "{at}connectionInfo.expireTime : date RFC 3339 attendue"
            ))
        })?;
        Ok(RemoteRuntime {
            name,
            spec,
            // « Optional » ; absent ou vide (proto3) = image la plus récente.
            version: self.version.filter(|v| !v.is_empty()),
            connection: ConnectionInfo {
                url: SecretString::new(url),
                token: SecretString::new(token),
                expire_time,
            },
        })
    }
}

/// `ListRuntimesResponse`.
#[derive(Deserialize)]
pub(crate) struct WireRuntimes {
    runtimes: Option<Vec<WireRuntime>>,
    /// Absent du contrat épinglé (aucune pagination, 04 §2). Lu seulement
    /// pour refuser une liste incomplète : la réconciliation ne doit jamais
    /// conclure `lost` sur une page partielle.
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

impl WireRuntimes {
    pub(crate) fn into_domain(self) -> Result<Vec<RemoteRuntime>, ColabError> {
        if self
            .next_page_token
            .as_deref()
            .is_some_and(|t| !t.is_empty())
        {
            return Err(violation(
                "ListRuntimesResponse.nextPageToken présent : liste incomplète refusée \
                 (pagination hors contrat épinglé)",
            ));
        }
        self.runtimes
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, r)| r.into_domain(&format!("runtimes[{i}].")))
            .collect()
    }
}

/// Corps de création : `Runtime {runtimeSpec, version?}`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireCreateRuntime {
    pub runtime_spec: WireKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// `Status` (`google.rpc.Status`).
#[derive(Debug, Deserialize)]
pub(crate) struct WireStatus {
    code: Option<i32>,
    message: Option<String>,
    details: Option<Vec<Map<String, Value>>>,
}

/// Type d'un détail `ErrorInfo` (`google.protobuf.Any` du message
/// `google.rpc.ErrorInfo`).
const ERROR_INFO_TYPE_SUFFIX: &str = "/google.rpc.ErrorInfo";

/// `ErrorInfo.reason` du premier détail `ErrorInfo`, s'il y en a un.
pub(crate) fn error_info_reason(details: Option<&[Map<String, Value>]>) -> Option<String> {
    details?.iter().find_map(|d| {
        let is_info = d
            .get("@type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.ends_with(ERROR_INFO_TYPE_SUFFIX));
        if is_info {
            d.get("reason").and_then(Value::as_str).map(str::to_owned)
        } else {
            None
        }
    })
}

/// `Operation`.
#[derive(Deserialize)]
pub(crate) struct WireOperation {
    pub name: Option<String>,
    done: Option<bool>,
    error: Option<WireStatus>,
    response: Option<WireRuntime>,
}

impl WireOperation {
    pub(crate) fn status(self) -> Result<OperationStatus, ColabError> {
        // proto3 : `done` absent = false.
        if !self.done.unwrap_or(false) {
            return Ok(OperationStatus::Pending);
        }
        match (self.error, self.response) {
            (Some(err), _) => Ok(OperationStatus::Failed(OperationFailure {
                code: required(err.code, "error.code")?,
                reason: error_info_reason(err.details.as_deref()),
                message: err.message.map(ColabMessage::new),
            })),
            (None, Some(rt)) => Ok(OperationStatus::Succeeded(rt.into_domain("response.")?)),
            (None, None) => Err(violation("opération terminée sans `error` ni `response`")),
        }
    }
}

/// Corps d'erreur des API Google (AIP-193) : `{"error": {code, message, status, details}}`.
/// Hors contrat machine : lu sans exigence, seul le statut HTTP fait foi.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct WireErrorBody {
    error: Option<WireErrorInner>,
}

#[derive(Debug, Default, Deserialize)]
struct WireErrorInner {
    status: Option<String>,
    message: Option<String>,
    details: Option<Vec<Map<String, Value>>>,
}

/// Champs d'un corps d'erreur Google (AIP-193), s'il est lisible.
#[derive(Debug, Default)]
pub(crate) struct ErrorBody {
    pub status: Option<String>,
    pub reason: Option<String>,
    pub message: Option<ColabMessage>,
}

/// `status`, `ErrorInfo.reason` et `message` d'un corps d'erreur. Un corps
/// absent ou non JSON (page HTML d'un 5xx, par exemple) n'a aucun champ :
/// le statut HTTP seul classe alors l'erreur (04 §4).
pub(crate) fn error_body(body: &[u8]) -> ErrorBody {
    let parsed: WireErrorBody = serde_json::from_slice(body).unwrap_or_default();
    match parsed.error {
        Some(e) => ErrorBody {
            reason: error_info_reason(e.details.as_deref()),
            status: e.status,
            message: e.message.map(ColabMessage::new),
        },
        None => ErrorBody::default(),
    }
}
