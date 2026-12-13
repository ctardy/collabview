//! Types IPC des commandes du lot 2b-2a (08 §4) : connexion, catalogue,
//! runtimes (lecture seule), consommation estimée, paramètres, diagnostic.
//!
//! - Entrées : types fermés, `deny_unknown_fields` ; les bornes sont
//!   vérifiées par [`crate::services`] (EXF-IPC-001).
//! - Sorties : aucun secret (EXF-IPC-002) : ni jeton, ni `connectionInfo`,
//!   ni URL d'autorisation (rendue au navigateur du système par Rust,
//!   décision du 2026-12-11). Seul `AuthStatus.account_email` porte une
//!   donnée personnelle, contractée par 08 §4, jamais journalisée
//!   (ENF-PRIV-007).
//! - Noms de champs en snake_case, comme les tableaux de 08 §4.
//! - Heures : millisecondes depuis l'époque Unix (UTC), `number` côté
//!   TypeScript ; l'âge des données s'en déduit (ENF-RES-001).

use serde::{Deserialize, Serialize};

use crate::error::{AppError, ErrorCode};

/// État de connexion (03 §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum AuthStateView {
    /// Aucun client OAuth configuré (EXF-AUTH-008).
    NotConfigured,
    /// Client configuré, pas de jeton.
    Disconnected,
    /// Connecté.
    Connected,
    /// Reconnexion nécessaire (EXF-AUTH-011).
    ReauthRequired,
    /// Coffre indisponible (ENF-AUTH-002).
    VaultUnavailable,
}

/// Cause d'un coffre indisponible (ENF-AUTH-004 : « absent » distinct de
/// « verrouillé »).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum VaultCauseView {
    /// Composant absent.
    Missing,
    /// Verrouillé.
    Locked,
    /// Autre erreur du coffre.
    Failed,
}

/// Provenance de l'échéance du jeton de rafraîchissement (EXF-AUTH-017).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ExpirySourceView {
    /// Réponse du point de jeton (`refresh_token_expires_in`).
    TokenResponse,
    /// Projet déclaré « Testing » : connexion + 7 jours (EXF-AUTH-012).
    TestingDeclared,
}

/// Échéance connue du jeton de rafraîchissement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ExpiryView {
    /// Échéance (ms depuis l'époque Unix, UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub at: i64,
    /// Provenance.
    pub source: ExpirySourceView,
}

/// Sortie de `auth_status`, `auth_start_login`, `auth_cancel_login`,
/// `auth_logout` et charge utile de `auth://state` (08 §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AuthStatus {
    /// État de connexion.
    pub state: AuthStateView,
    /// Cause, si `state` vaut `vault_unavailable`.
    pub vault_cause: Option<VaultCauseView>,
    /// E-mail du compte connecté par ce processus ; `null` : inconnu
    /// (après un redémarrage, 05 §3). À afficher, jamais à journaliser.
    pub account_email: Option<String>,
    /// Scopes accordés à la connexion faite par ce processus ; `null` :
    /// inconnus (après un redémarrage, décision du 2026-12-11).
    pub scopes: Option<Vec<String>>,
    /// Échéance du jeton de rafraîchissement ; `null` : « inconnue », aucun
    /// arrêt préventif ne sera programmé (EXF-AUTH-017).
    pub testing_expiry: Option<ExpiryView>,
    /// Vrai à partir de 24 h avant l'échéance connue (bandeau,
    /// EXF-AUTH-012).
    pub expiry_banner: bool,
    /// Connexion en cours (navigateur du système ouvert, écoute active).
    pub login_pending: bool,
    /// Échec de la dernière connexion (délai, refus, scope…), rendu ici
    /// parce que la connexion se termine après `auth_start_login`.
    pub login_error: Option<AppError>,
    /// Avertissements de la dernière action : `STATE_NOT_VERIFIED`,
    /// `REVOKE_FAILED` (EXF-AUTH-006, 013, 014), `OPEN_EXTERNAL_FAILED`
    /// (navigateur non ouvert : `open_external(google_authorize)` le
    /// rouvre).
    pub warnings: Vec<ErrorCode>,
}

/// Entrée de `catalog_get`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CatalogGetInput {
    /// Vrai : relire Colab ; faux : catalogue en mémoire s'il existe.
    pub refresh: bool,
}

/// Provenance d'un taux (EXF-CST-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum RateSourceView {
    /// « défaut non vérifié ».
    UnverifiedDefault,
    /// « saisi (date inconnue) » : la date de saisie n'est enregistrée
    /// nulle part (EXF-CST-001, décision du 2026-12-11).
    UserEntered,
}

/// Taux estimé en CU/h et sa provenance.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RateView {
    /// CU par heure (estimé).
    pub cu_per_hour: f64,
    /// Provenance.
    pub source: RateSourceView,
}

/// Type de runtime (EXF-RTM-001). Valeurs d'énumération brutes de l'API,
/// y compris inconnues (EXF-COL-004).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuntimeSpecView {
    /// `VARIANT_*`.
    pub variant: String,
    /// Accélérateur (`NONE` pour le CPU).
    pub accelerator: String,
    /// `SHAPE_*`.
    pub shape: String,
    /// Faux : visible, non sélectionnable (« non éligible pour ce compte »).
    pub eligible: bool,
    /// `null` : coût inconnu (06 §3).
    pub rate: Option<RateView>,
}

/// Sortie de `catalog_get`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CatalogView {
    /// Niveau d'abonnement (`SUBSCRIPTION_TIER_*`, brut si inconnu).
    pub subscription: String,
    /// Types de runtime, dans l'ordre de l'API.
    pub specs: Vec<RuntimeSpecView>,
    /// Heure de la lecture chez Colab (ms UTC) : âge affiché (ENF-RES-001).
    #[cfg_attr(test, ts(type = "number"))]
    pub fetched_at: i64,
    /// Non nul : la relecture a échoué, les données sont celles de
    /// `fetched_at` (hors ligne, ENF-RES-001).
    pub stale: Option<AppError>,
}

/// Runtime existant (lecture seule), sans `connectionInfo` (EXF-IPC-002).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuntimeView {
    /// Identifiant (`runtimes/{id}` sans le préfixe).
    pub id: String,
    /// `VARIANT_*`.
    pub variant: String,
    /// Accélérateur.
    pub accelerator: String,
    /// `SHAPE_*`.
    pub shape: String,
    /// Première observation par ce processus (ms UTC) : base du coût
    /// minimum (06 §3).
    #[cfg_attr(test, ts(type = "number"))]
    pub first_seen_at: i64,
    /// Taux actuel de son accélérateur ; `null` : coût inconnu.
    pub rate: Option<RateView>,
    /// CU estimés depuis `first_seen_at` ; `null` si le taux est inconnu.
    pub estimated_cu: Option<f64>,
    /// Vrai : le coût réel est au moins celui-ci (« ≥ », 06 §3).
    pub minimum: bool,
    /// État vu par le pilotage (jalon 3) ; `null` si le pilotage ne tourne
    /// pas (base indisponible, connexion jamais ouverte).
    pub pilot: Option<crate::pilot_views::PilotRuntimeView>,
}

/// Sortie de `runtime_list`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuntimeListView {
    /// Runtimes du compte : la page demandée, triée par identifiant
    /// (EXF-IPC-004, jalon 5).
    pub items: Vec<RuntimeView>,
    /// Curseur de la page suivante ; `null` sur la dernière.
    pub next_cursor: Option<String>,
    /// Nombre de runtimes de toute la liste (barre supérieure, EXF-UI-001).
    pub total: u32,
    /// Heure de la lecture chez Colab (ms UTC, ENF-RES-001).
    #[cfg_attr(test, ts(type = "number"))]
    pub fetched_at: i64,
    /// Non nul : la relecture a échoué (hors ligne, ENF-RES-001).
    pub stale: Option<AppError>,
    /// État du pilotage (jalon 3) ; `null` : pilotage indisponible, avec
    /// sa raison dans `pilot_error`.
    pub pilot: Option<crate::pilot_views::PilotStatusView>,
    /// Pourquoi le pilotage ne tourne pas (base illisible, connexion
    /// jamais ouverte…) ; `null` s'il tourne.
    pub pilot_error: Option<AppError>,
}

/// Entrée de `usage_summary`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageSummaryInput {
    /// Jour local, `AAAA-MM-JJ`.
    pub day: String,
}

/// Somme estimée (06 §3).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EstimateView {
    /// CU estimés des runtimes au taux connu.
    pub known_cu: f64,
    /// Runtimes au taux inconnu : somme partielle s'il y en a.
    pub unknown_rate_runtimes: u32,
    /// Vrai : au moins un terme est un minimum (« ≥ »).
    pub minimum: bool,
}

/// Solde estimé depuis la dernière saisie (en mémoire au jalon 2,
/// EXF-CST-005 reportée au jalon 4).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct BalanceView {
    /// Solde saisi.
    pub entered_cu: f64,
    /// Heure de la saisie (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub entered_at: i64,
    /// Consommation estimée depuis la saisie.
    pub consumed: EstimateView,
    /// Saisie − consommation estimée.
    pub remaining_cu: f64,
}

/// Sortie de `usage_summary`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageSummary {
    /// Jour local demandé.
    pub day: String,
    /// Consommation estimée du jour (runtimes observés par ce processus).
    pub consumed: EstimateView,
    /// Provenances des taux utilisés (EXF-CST-001).
    pub rate_sources: Vec<RateSourceView>,
    /// Plafond journalier configuré (`guards.daily_cap_cu`).
    pub daily_cap_cu: f64,
    /// `null` : aucun solde saisi depuis le démarrage.
    pub balance: Option<BalanceView>,
}

/// Entrée de `usage_record_balance`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageRecordBalanceInput {
    /// Solde de CU lu par l'utilisateur dans Colab.
    pub balance_cu: f64,
}

/// Origine d'un échantillon de solde (03 §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum UsageSampleSource {
    /// Saisie manuelle.
    Manual,
}

/// Sortie de `usage_record_balance`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UsageSample {
    /// Solde saisi.
    pub balance_cu: f64,
    /// Heure de la saisie (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub recorded_at: i64,
    /// Origine.
    pub source: UsageSampleSource,
}

/// Scopes demandés (`oauth.scopes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum OAuthScopesView {
    /// `colaboratory`.
    Full,
    /// `colaboratory.readonly`.
    Readonly,
}

/// Taux configuré et sa provenance (EXF-CST-001).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RateEntry {
    /// Accélérateur.
    pub accelerator: String,
    /// CU par heure.
    pub cu_per_hour: f64,
    /// Provenance.
    pub source: RateSourceView,
}

/// Sortie de `settings_get` et `settings_save` : valeurs effectives.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Settings {
    /// `oauth.client_id` (vide : non configuré).
    pub client_id: String,
    /// `oauth.scopes`.
    pub scopes: OAuthScopesView,
    /// `oauth.testing_project` (EXF-AUTH-012).
    pub testing_project: bool,
    /// Taux `[rates]`.
    pub rates: Vec<RateEntry>,
    /// `guards.daily_cap_cu`.
    pub daily_cap_cu: f64,
    /// `guards.session_cap_cu`.
    pub session_cap_cu: f64,
    /// `guards.idle_timeout_min`.
    pub idle_timeout_min: u32,
    /// Clés surchargées par une variable `COLLABVIEW_*` (EXF-CFG-003) :
    /// une valeur enregistrée dans le fichier n'y change rien.
    pub env_overrides: Vec<String>,
}

/// Entrée de `settings_save` (EXF-CFG-005). Jalon 2 : `testing_project`
/// seulement ; champ absent : inchangé. `client_id` est refusé
/// (`deny_unknown_fields`) : le client OAuth ne change que par
/// `auth_import_client_file` (sélecteur natif, ENF-SEC-008).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SettingsSaveInput {
    /// `oauth.testing_project` (EXF-AUTH-012).
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub testing_project: Option<bool>,
}

/// Issue de `auth_import_client_file`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ClientImportOutcome {
    /// Client importé : secret au coffre, `client_id` dans la configuration.
    Imported,
    /// Sélecteur fermé sans fichier : rien n'a changé (pas une erreur).
    Cancelled,
}

/// Sortie de `auth_import_client_file` : issue explicite et état de
/// connexion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClientImportOutput {
    /// Importé ou annulé.
    pub outcome: ClientImportOutcome,
    /// État de connexion après l'import.
    pub status: AuthStatus,
}

/// Résultat d'une vérification de `doctor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum CheckStatusView {
    /// Réussie.
    Ok,
    /// Informative.
    Info,
    /// Avertissement.
    Warn,
    /// Erreur.
    Error,
    /// Sans objet à ce jalon.
    NotApplicable,
}

/// Ligne du rapport `doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CheckLineView {
    /// Identifiant stable (10 §3).
    pub id: String,
    /// Résultat.
    pub status: CheckStatusView,
    /// Détail sans secret, chemins sous `~` (EXF-DIAG-002).
    pub detail: String,
}

/// Sortie de `doctor_run` (EXF-DIAG-001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DoctorReport {
    /// Lignes, dans l'ordre de 10 §3.
    pub checks: Vec<CheckLineView>,
    /// 0, 1 (avertissement) ou 2 (erreur), comme la CLI.
    pub exit_code: u8,
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tauri::ipc::InvokeBody;

    use super::*;
    use crate::ipc::parse_input;

    fn ok<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        parse_input::<T>(&InvokeBody::Json(v)).unwrap()
    }

    fn refused<T: serde::de::DeserializeOwned>(v: serde_json::Value) {
        assert!(
            parse_input::<T>(&InvokeBody::Json(v.clone())).is_err(),
            "accepté : {v}"
        );
    }

    #[test]
    fn exf_ipc_001_new_inputs_are_closed_types() {
        assert!(ok::<CatalogGetInput>(json!({"refresh": true})).refresh);
        for bad in [
            json!({}),
            json!({"refresh": "oui"}),
            json!({"refresh": true, "x": 1}),
            json!([true]),
        ] {
            refused::<CatalogGetInput>(bad);
        }
        assert_eq!(
            ok::<UsageSummaryInput>(json!({"day": "2026-12-11"})).day,
            "2026-12-11"
        );
        for bad in [
            json!({}),
            json!({"day": 20261211}),
            json!({"day": "2026-12-11", "tz": 1}),
        ] {
            refused::<UsageSummaryInput>(bad);
        }
        assert!(
            (ok::<UsageRecordBalanceInput>(json!({"balance_cu": 12.5})).balance_cu - 12.5).abs()
                < f64::EPSILON
        );
        for bad in [
            json!({}),
            json!({"balance_cu": "12"}),
            json!({"balance_cu": 1, "at": 0}),
        ] {
            refused::<UsageRecordBalanceInput>(bad);
        }
        let s = ok::<SettingsSaveInput>(json!({"testing_project": true}));
        assert_eq!(s.testing_project, Some(true));
        for bad in [
            json!({"testing_project": "oui"}),
            json!({"rates": {"A100": 0.0}}),
            json!({"guards": {"daily_cap_cu": 1e9}}),
            json!({"oauth": {"client_id": "x"}}),
        ] {
            refused::<SettingsSaveInput>(bad);
        }
    }
}

#[cfg(test)]
mod settings_tests {
    use serde_json::json;
    use tauri::ipc::InvokeBody;

    use super::SettingsSaveInput;
    use crate::error::ErrorCode;
    use crate::ipc::Call;

    /// ENF-SEC-008 : le client OAuth ne change que par le sélecteur natif
    /// (`auth_import_client_file`) ; `settings_save` refuse `client_id`.
    #[test]
    fn enf_sec_008_settings_save_refuses_client_id_as_invalid_input() {
        let call = Call::begin("settings_save");
        for body in [
            json!({"client_id": "x.apps.googleusercontent.com"}),
            json!({"client_id": "x.apps.googleusercontent.com", "testing_project": true}),
        ] {
            let e = call
                .input::<SettingsSaveInput>(&InvokeBody::Json(body.clone()))
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidInput, "{body}");
            assert_eq!(e.correlation_id, call.request_id());
        }
    }
}
