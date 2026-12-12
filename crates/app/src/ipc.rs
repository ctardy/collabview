//! Frontière IPC : identifiant de corrélation, journaux de début et de fin
//! d'appel (10 §2) et validation stricte des entrées (EXF-IPC-001).
//!
//! L'interface n'est pas une frontière de confiance : chaque commande lit
//! le corps brut de la requête et le désérialise dans un type fermé
//! (`deny_unknown_fields`, énumérés fermés). Tout écart (champ inconnu,
//! champ manquant, type faux, valeur hors énuméré, corps binaire) rend
//! `INVALID_INPUT`, jamais une valeur par défaut.

use std::time::Instant;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use tauri::ipc::InvokeBody;

use crate::error::AppError;

/// Contexte d'un appel IPC : opération, `request_id`, début.
#[derive(Debug)]
pub struct Call {
    op: &'static str,
    request_id: String,
    started: Instant,
}

impl Call {
    /// Début d'un appel : tire un `request_id` (UUID v4) et journalise en
    /// `DEBUG` (10 §2).
    #[must_use]
    pub fn begin(op: &'static str) -> Self {
        let request_id = uuid::Uuid::new_v4().to_string();
        tracing::debug!(op, request_id = %request_id, "appel IPC reçu");
        Self {
            op,
            request_id,
            started: Instant::now(),
        }
    }

    /// `request_id`, repris dans `AppError.correlationId`.
    #[must_use]
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// Fin d'un appel : `INFO` en cas de succès, `WARN` en cas d'échec
    /// (code, classement), avec `duration_ms` (10 §2). Un échec est aussi la
    /// mesure `error` d'ENF-OBS-010 (source `ipc`, 10 §4). Le résultat est
    /// rendu tel quel.
    pub fn finish<T>(self, result: Result<T, AppError>) -> Result<T, AppError> {
        let duration_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match &result {
            Ok(_) => tracing::info!(
                op = self.op,
                request_id = %self.request_id,
                duration_ms,
                "appel IPC terminé"
            ),
            Err(e) => tracing::warn!(
                metric = "error",
                source = "ipc",
                op = self.op,
                request_id = %self.request_id,
                duration_ms,
                error_code = e.code.as_str(),
                kind = ?e.kind,
                "appel IPC en échec"
            ),
        }
        result
    }

    /// Désérialise le corps de la requête dans `T` ; tout écart rend
    /// `INVALID_INPUT`. Le détail de serde (qui peut citer la valeur
    /// reçue, par exemple un chemin) n'est journalisé qu'en `DEBUG`
    /// (ENF-PRIV-005) ; il est rendu dans `params.detail`.
    pub fn input<T: DeserializeOwned>(&self, body: &InvokeBody) -> Result<T, AppError> {
        parse_input(body).map_err(|detail| {
            tracing::debug!(op = self.op, request_id = %self.request_id, detail = %detail, "entrée IPC refusée");
            AppError::invalid_input(&self.request_id, &detail)
        })
    }
}

/// Désérialisation stricte d'un corps de requête.
///
/// # Errors
/// Texte du refus si le corps n'est pas du JSON conforme à `T`.
pub fn parse_input<T: DeserializeOwned>(body: &InvokeBody) -> Result<T, String> {
    match body {
        // Objet JSON seulement : serde accepterait aussi une structure
        // sous forme de tableau (`["GooglePermissions"]`).
        InvokeBody::Json(value @ serde_json::Value::Object(_)) => {
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())
        }
        InvokeBody::Json(_) => Err("objet JSON attendu".to_owned()),
        InvokeBody::Raw(_) => Err("corps binaire refusé : JSON attendu".to_owned()),
    }
}

/// Entrée des commandes sans paramètre : seul `{}` est admis.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoInput {}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn exf_ipc_001_no_input_accepts_only_an_empty_object() {
        assert!(parse_input::<NoInput>(&InvokeBody::Json(json!({}))).is_ok());
        for bad in [json!({"x": 1}), json!(null), json!([]), json!("a")] {
            assert!(
                parse_input::<NoInput>(&InvokeBody::Json(bad.clone())).is_err(),
                "{bad}"
            );
        }
        assert!(parse_input::<NoInput>(&InvokeBody::Raw(b"{}".to_vec())).is_err());
    }

    #[test]
    fn exf_ipc_001_refused_input_becomes_invalid_input_with_correlation() {
        let call = Call::begin("test");
        let e = call
            .input::<NoInput>(&InvokeBody::Json(json!({"inattendu": true})))
            .unwrap_err();
        assert_eq!(e.code, crate::error::ErrorCode::InvalidInput);
        assert_eq!(e.correlation_id, call.request_id());
        assert!(e.params["detail"].contains("inattendu"), "{e:?}");
    }
}
