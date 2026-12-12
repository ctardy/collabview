//! Types IPC du pilotage (jalon 3, 08 §4) : création, arrêt, arrêt
//! d'urgence, comptes à rebours et plafonds, état du pilotage.
//!
//! - Entrées : types fermés, `deny_unknown_fields` (EXF-IPC-001) ; les
//!   valeurs (identifiants, plafonds) sont validées par
//!   [`crate::services`].
//! - Sorties : aucun secret (EXF-IPC-002) : ni `connectionInfo`, ni jeton
//!   court, ni URL de runtime. Les messages d'erreur de Colab qu'elles
//!   portent sont déjà masqués par le pilotage (`gaiaID`, EXF-COL-001).
//! - Heures en millisecondes UTC, durées en secondes, noms en snake_case.

use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::views::EstimateView;

/// Type de runtime demandé (`runtime_create { spec_key }`) : valeurs brutes
/// de l'API, comme `RuntimeSpecView`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SpecKeyInput {
    /// `VARIANT_*`.
    pub variant: String,
    /// Accélérateur (`NONE` pour le CPU).
    pub accelerator: String,
    /// `SHAPE_*`.
    pub shape: String,
}

/// Entrée de `runtime_create`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuntimeCreateInput {
    /// Type à créer.
    pub spec_key: SpecKeyInput,
}

/// Entrée de `runtime_stop` et de `guard_cancel_countdown`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuntimeIdInput {
    /// Identifiant du runtime (EXF-DAT-001).
    pub runtime_id: String,
}

/// Entrée de `runtime_stop_all`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuntimeStopAllInput {
    /// Vrai : après les runtimes `app`, arrêter aussi les `discovered`,
    /// chacun après sa confirmation native (EXF-RTM-008).
    pub include_discovered: bool,
}

/// Langue choisie dans l'interface (liste fermée, ENF-I18N-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum UiLang {
    /// Français.
    Fr,
    /// Anglais.
    En,
}

/// Entrée de `ui_set_lang`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UiSetLangInput {
    /// Langue choisie dans l'interface.
    pub lang: UiLang,
}

/// Entrée de `guard_raise_cap`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct GuardRaiseCapInput {
    /// Runtime.
    pub runtime_id: String,
    /// Nouveau plafond de session en CU (fini, supérieur au plafond
    /// courant, EXF-CST-012).
    pub new_cap_cu: f64,
}

/// Compte à rebours en cours (EXF-CST-010, 012, 013, 018).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CountdownView {
    /// Garde-fou : `idle`, `session_cap`, `daily_cap`, `preventive`.
    pub reason: String,
    /// Secondes restantes (arrondi supérieur).
    #[cfg_attr(test, ts(type = "number"))]
    pub remaining_s: u64,
}

/// Consommation estimée pendant la fermeture de l'application
/// (EXF-RTM-031), après une fermeture propre.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClosureCostView {
    /// Durée de la fermeture, en secondes.
    #[cfg_attr(test, ts(type = "number"))]
    pub duration_s: u64,
    /// CU estimés ; `null` : taux inconnu.
    pub cu: Option<f64>,
}

/// État d'un runtime vu par le pilotage (03 §3.2, 06).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PilotRuntimeView {
    /// `requested`, `starting`, `ready`, `busy`, `unreachable`,
    /// `stopping`, `stopped`, `failed`, `lost`.
    pub state: String,
    /// `app` ou `discovered`.
    pub origin: String,
    /// `cv-` d'une autre installation (« créé par une autre
    /// installation », EXF-RTM-009).
    pub other_installation: bool,
    /// Création en cours (POST, opération ou sonde).
    pub creating: bool,
    /// Compte à rebours en cours.
    pub countdown: Option<CountdownView>,
    /// CU estimés de la session ; `null` si le taux est inconnu.
    pub session_cu: Option<f64>,
    /// Plafond de session effectif ; `null` : inapplicable.
    pub session_cap_cu: Option<f64>,
    /// Alerte à 80 % du plafond de session (EXF-CST-012).
    pub cap_alert: bool,
    /// Bandeau « coût inconnu » (EXF-CST-002).
    pub unknown_rate: bool,
    /// Run inconnu d'un runtime reclassé (EXF-RTM-010) : `not_checked`,
    /// `checking`, `none`, `running`, `scan_failed`.
    pub unknown_run: String,
    /// Motif d'arrêt enregistré (06 §2), s'il y en a un.
    pub stop_reason: Option<String>,
    /// Dernier échec de suppression (EXF-CST-016).
    pub stop_failed: Option<String>,
    /// Refus ou échec de la création (message de Colab masqué).
    pub creation_error: Option<String>,
    /// Consommation pendant la fermeture précédente (EXF-RTM-031).
    pub closure: Option<ClosureCostView>,
}

/// État global du pilotage, avec `runtime_list`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PilotStatusView {
    /// Première réconciliation pas encore faite : « vérification en
    /// cours » (EXF-RTM-021).
    pub verifying: bool,
    /// Somme estimée du jour local vue par les garde-fous (EXF-CST-013).
    pub daily: EstimateView,
    /// Plafond journalier atteint : aucune création admise.
    pub daily_cap_reached: bool,
    /// Garde-fous aveugles (EXF-CST-016) : cause, sinon `null`.
    pub guards_blind: Option<String>,
    /// Dernière écriture en base en échec (bandeau rouge) : aucune action
    /// distante tant qu'elle n'est pas résolue (06 §2).
    pub store_error: Option<String>,
}

/// Issue de l'arrêt d'un runtime dans `runtime_stop_all`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum StopOutcomeView {
    /// `delete` confirmé.
    Stopped,
    /// Arrêt demandé et enregistré (runtime `discovered`) ; la suppression
    /// suit, publiée par `runtime://state`.
    Stopping,
    /// Échec : nouvelle tentative proposée (EXF-CST-014).
    Failed,
    /// Création en cours : suppression à son issue.
    CancellationPending,
    /// Délai de l'arrêt écoulé (ENF-CNC-003).
    TimedOut,
}

/// Résultat par runtime (EXF-CST-014 : « le résultat par runtime est
/// affiché »).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct StopReport {
    /// Runtime.
    pub runtime_id: String,
    /// Issue.
    pub outcome: StopOutcomeView,
    /// Erreur de l'échec, s'il y en a une.
    pub error: Option<AppError>,
}

/// Sortie de `runtime_stop_all`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct StopAllView {
    /// Résultat par runtime (`app`, puis `discovered` si demandé).
    pub results: Vec<StopReport>,
    /// Runtimes `discovered` actifs non arrêtés : à proposer ensuite
    /// (EXF-CST-014).
    pub discovered: Vec<String>,
    /// Écriture en base refusée pendant l'arrêt : les suppressions sont
    /// parties quand même (06 §2, `StopAllReport.store_error`).
    pub store_error: Option<AppError>,
}

/// Charge utile de `guard://alert` (08 §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct GuardAlert {
    /// Nature du `GuardEvent` (liste fermée de 06 §4).
    pub kind: String,
    /// Runtime concerné.
    pub runtime_id: Option<String>,
    /// Secondes restantes du compte à rebours lancé, s'il y en a un.
    #[cfg_attr(test, ts(type = "number | null"))]
    pub countdown_s: Option<u64>,
    /// Valeur mesurée (`idle_minutes`, `used_cu`…), texte du
    /// `GuardEvent`.
    pub measured: Option<String>,
    /// Seuil (`threshold`, `cap_cu`…), texte du `GuardEvent`.
    pub threshold: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tauri::ipc::InvokeBody;

    use super::*;
    use crate::ipc::parse_input;

    fn refused<T: serde::de::DeserializeOwned>(v: serde_json::Value) {
        assert!(
            parse_input::<T>(&InvokeBody::Json(v.clone())).is_err(),
            "accepté : {v}"
        );
    }

    #[test]
    fn exf_ipc_001_pilot_inputs_are_closed_types() {
        let ok = parse_input::<RuntimeCreateInput>(&InvokeBody::Json(json!({
            "spec_key": {"variant": "VARIANT_GPU", "accelerator": "T4", "shape": "SHAPE_STANDARD"}
        })))
        .unwrap();
        assert_eq!(ok.spec_key.accelerator, "T4");
        for bad in [
            json!({}),
            json!({"spec_key": "T4"}),
            json!({"spec_key": {"variant": "VARIANT_GPU", "accelerator": "T4"}}),
            json!({"spec_key": {"variant": "VARIANT_GPU", "accelerator": "T4", "shape": "SHAPE_STANDARD", "x": 1}}),
        ] {
            refused::<RuntimeCreateInput>(bad);
        }
        for bad in [
            json!({}),
            json!({"runtime_id": 3}),
            json!({"runtime_id": "a", "x": 1}),
        ] {
            refused::<RuntimeIdInput>(bad);
        }
        for bad in [json!({}), json!({"include_discovered": "oui"})] {
            refused::<RuntimeStopAllInput>(bad);
        }
        for bad in [
            json!({"runtime_id": "a"}),
            json!({"runtime_id": "a", "new_cap_cu": "12"}),
        ] {
            refused::<GuardRaiseCapInput>(bad);
        }
    }
}
