//! Types IPC des runs (jalon 5, lot D, 08 §4) : `run_list`, `run_get`,
//! `run_start`, `run_output_page`, `run_output_search`,
//! `run_output_subscribe`, `run_output_unsubscribe`, `guard_event_list`, et
//! l'entrée paginée de `runtime_list` (EXF-IPC-004).
//!
//! - Entrées fermées (`deny_unknown_fields`, EXF-IPC-001) ; bornes et
//!   identifiants vérifiés par les services.
//! - Positions de sortie en **octets** de `output.log` (EXF-RUN-014) ;
//!   heures en millisecondes UTC ; noms en snake_case.
//! - Le texte de la sortie est du texte non fiable déjà nettoyé par
//!   `collabview_core::output` ; l'interface l'affiche par `textContent`.

use serde::{Deserialize, Serialize};
use tauri::ipc::JavaScriptChannelId;

/// État d'un run (03 §3.3), sur le fil.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum RunStateView {
    /// En attente.
    Pending,
    /// Envoi des entrées.
    Uploading,
    /// En cours.
    Running,
    /// Collecte des artefacts.
    Collecting,
    /// Réussi.
    Succeeded,
    /// Échoué.
    Failed,
    /// Annulation en cours.
    Cancelling,
    /// Annulé.
    Cancelled,
    /// Interrompu (runtime perdu).
    Interrupted,
}

/// Nature d'un run (`main` ou `setup`, EXF-RUN-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum RunKindView {
    /// Prompt `code` ou `text`.
    Main,
    /// Prompt `setup`.
    Setup,
}

/// Raison d'échec (liste fermée de 03 §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum FailureReasonView {
    /// Code de sortie non nul.
    ExitCode,
    /// Durée maximale dépassée.
    Timeout,
    /// Envoi des entrées en échec.
    UploadError,
    /// Téléchargement des artefacts en échec.
    DownloadError,
    /// Artefact corrompu.
    ArtifactCorrupt,
    /// Lancement impossible.
    LaunchError,
}

/// Un run (03 §4, table `run`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunView {
    /// Identifiant (ULID).
    pub id: String,
    /// Projet.
    pub project_id: String,
    /// Prompt.
    pub prompt_id: String,
    /// Version figée du prompt.
    pub prompt_version: u32,
    /// Runtime.
    pub runtime_id: String,
    /// Nature.
    pub kind: RunKindView,
    /// Exécuteur figé (prompt `text`).
    pub executor_prompt_id: Option<String>,
    /// Version figée de l'exécuteur.
    pub executor_version: Option<u32>,
    /// Valeurs des paramètres, JSON canonique.
    pub params_json: String,
    /// État.
    pub state: RunStateView,
    /// Raison d'échec (état `failed`).
    pub failure_reason: Option<FailureReasonView>,
    /// Code de sortie du processus.
    #[cfg_attr(test, ts(type = "number | null"))]
    pub exit_code: Option<i64>,
    /// Création (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: i64,
    /// Démarrage du processus (ms UTC).
    #[cfg_attr(test, ts(type = "number | null"))]
    pub started_at: Option<i64>,
    /// Fin (ms UTC).
    #[cfg_attr(test, ts(type = "number | null"))]
    pub ended_at: Option<i64>,
    /// Octets de `output.log` reçus.
    #[cfg_attr(test, ts(type = "number"))]
    pub output_bytes_seen: u64,
    /// Sortie conservée tronquée (EXF-DAT-020).
    pub output_truncated: bool,
    /// Sortie purgée (rétention, plafond global).
    pub output_purged: bool,
    /// Sortie perdue (`outputs.sqlite3` recréé).
    pub output_lost: bool,
    /// Coût estimé du runtime pendant ce run, non réparti entre les runs
    /// parallèles (décision n° 14 du 2026-12-12).
    pub estimated_cu: Option<f64>,
}

/// Sortie de `run_get` : le run et ce qu'il faut pour l'afficher.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunDetailView {
    /// Le run.
    pub run: RunView,
    /// Titre du prompt.
    pub prompt_title: String,
    /// Nom du projet.
    pub project_name: String,
}

/// Filtre de `run_list` ; `null` : sans condition.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunListFilter {
    /// Runs d'un projet.
    pub project_id: Option<String>,
    /// Runs dans un état.
    pub state: Option<RunStateView>,
}

/// Entrée de `run_list` (EXF-IPC-004).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunListInput {
    /// Filtre.
    pub filter: RunListFilter,
    /// Curseur rendu par la page précédente.
    pub cursor: Option<String>,
    /// Taille de la page, 1 à 100.
    pub limit: u32,
}

/// Sortie de `run_list`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunPage {
    /// Runs, du plus récent au plus ancien.
    pub items: Vec<RunView>,
    /// Curseur de la page suivante ; `null` sur la dernière.
    pub next_cursor: Option<String>,
}

/// Entrée de `run_get`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunIdInput {
    /// Identifiant du run (ULID).
    pub run_id: String,
}

/// Entrée de `run_start` (EXF-RUN-001, EXF-RUN-013).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunStartInput {
    /// Projet.
    pub project_id: String,
    /// Prompt.
    pub prompt_id: String,
    /// Version du prompt à figer.
    pub version: u32,
    /// Valeurs des paramètres : objet JSON (nom → valeur ; un paramètre
    /// `files` reçoit la liste des identifiants de références choisies).
    #[cfg_attr(test, ts(type = "Record<string, unknown>"))]
    pub params: serde_json::Map<String, serde_json::Value>,
    /// Références de fichiers du projet envoyées.
    pub file_ids: Vec<String>,
    /// Runtime choisi.
    pub runtime_id: String,
}

/// Entrée de `run_output_page` (ENF-PERF-009).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunOutputPageInput {
    /// Run.
    pub run_id: String,
    /// Première position lue, en octets.
    #[cfg_attr(test, ts(type = "number"))]
    pub from_offset: u64,
    /// Taille maximale, au plus 1 Mio.
    #[cfg_attr(test, ts(type = "number"))]
    pub max_bytes: u64,
}

/// Morceau de ligne de la sortie (texte nettoyé, sans fin de ligne).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OutputLineView {
    /// Position en octets du premier octet du morceau.
    #[cfg_attr(test, ts(type = "number"))]
    pub offset: u64,
    /// Texte.
    pub text: String,
    /// La ligne se termine ici ; sinon, le morceau suivant la continue.
    pub complete: bool,
}

/// Octets non conservés `[from, to)` (EXF-RUN-014).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OutputGapView {
    /// Premier octet non conservé.
    #[cfg_attr(test, ts(type = "number"))]
    pub from: u64,
    /// Premier octet conservé après le trou.
    #[cfg_attr(test, ts(type = "number"))]
    pub to: u64,
}

/// Lot de sortie (08 §4) : rendu par `run_output_page` et poussé dans le
/// canal de `run_output_subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OutputBatch {
    /// Run.
    pub run_id: String,
    /// Position du premier octet du lot.
    #[cfg_attr(test, ts(type = "number"))]
    pub offset: u64,
    /// Position où reprendre la lecture (après le dernier octet consommé).
    #[cfg_attr(test, ts(type = "number"))]
    pub next_offset: u64,
    /// Morceaux de lignes, dans l'ordre.
    pub lines: Vec<OutputLineView>,
    /// Trou unique de la sortie conservée, s'il existe (bornes actuelles).
    pub gap: Option<OutputGapView>,
    /// Lots fusionnés parce que l'affichage était en retard
    /// (contre-pression, ENF-PERF-005) : « sortie accélérée ».
    pub accelerated: bool,
    /// Fin de la sortie reçue jusqu'ici (`output_bytes_seen` conservé).
    #[cfg_attr(test, ts(type = "number"))]
    pub end: u64,
}

/// Entrée de `run_output_search` (EXF-UI-009).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunOutputSearchInput {
    /// Run.
    pub run_id: String,
    /// Texte cherché (texte simple), 1 à 200 caractères.
    pub query: String,
    /// Sensible à la casse.
    pub case_sensitive: bool,
    /// Curseur rendu par la page précédente.
    pub cursor: Option<String>,
}

/// Occurrence trouvée.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SearchHitView {
    /// Position en octets du début de la ligne.
    #[cfg_attr(test, ts(type = "number"))]
    pub offset: u64,
    /// Extrait de la ligne (au plus 256 caractères).
    pub line: String,
}

/// Sortie de `run_output_search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OutputSearchView {
    /// Occurrences (au plus 100 par page).
    pub hits: Vec<SearchHitView>,
    /// Curseur de la page suivante.
    pub next_cursor: Option<String>,
}

/// Entrée de `run_output_subscribe` : `channel` est le canal créé par
/// l'interface (`Channel<OutputBatch>`). Pas de `Debug` : le canal n'en a
/// pas.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunOutputSubscribeInput {
    /// Run suivi.
    pub run_id: String,
    /// Première position voulue.
    #[cfg_attr(test, ts(type = "number"))]
    pub from_offset: u64,
    /// Canal Tauri (`__CHANNEL__:<id>`).
    #[cfg_attr(test, ts(type = "unknown"))]
    pub channel: JavaScriptChannelId,
}

/// Sortie de `run_output_subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SubscriptionView {
    /// Identifiant de l'abonnement.
    pub subscription_id: String,
}

/// Entrée de `run_output_unsubscribe`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunOutputUnsubscribeInput {
    /// Abonnement à fermer.
    pub subscription_id: String,
}

/// Entrée des listes paginées sans filtre : `runtime_list`,
/// `guard_event_list` (EXF-IPC-004).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PageInput {
    /// Curseur rendu par la page précédente.
    pub cursor: Option<String>,
    /// Taille de la page, 1 à 100.
    pub limit: u32,
}

/// Un `GuardEvent` (06 §4), sur le fil.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct GuardEventView {
    /// Identifiant de la ligne.
    pub id: String,
    /// Heure (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub at: i64,
    /// Runtime concerné.
    pub runtime_id: Option<String>,
    /// Nature (liste fermée de 06 §4).
    pub kind: String,
    /// Détail (clés de la liste fermée, valeurs texte).
    pub detail: Vec<(String, String)>,
}

/// Sortie de `guard_event_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct GuardEventPage {
    /// Événements, du plus récent au plus ancien.
    pub items: Vec<GuardEventView>,
    /// Curseur de la page suivante.
    pub next_cursor: Option<String>,
}
