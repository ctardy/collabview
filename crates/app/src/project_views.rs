//! Types IPC des projets et des prompts (jalon 4, 08 §4) : `project_*` et
//! `prompt_*`.
//!
//! - Entrées : types fermés, `deny_unknown_fields` (EXF-IPC-001) ; bornes
//!   et identifiants vérifiés par [`crate::services`].
//! - Listes paginées par curseur opaque, `limit` de 1 à 100 (EXF-IPC-004).
//! - Heures en millisecondes UTC, noms en snake_case. Le chemin local d'un
//!   fichier d'entrée et le dossier de sortie sont rendus à l'interface,
//!   qui les affiche à leur propriétaire ; ils ne sont jamais journalisés
//!   au-dessus de `DEBUG` (ENF-PRIV-005).

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;

/// Entrée de `project_list`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectListInput {
    /// Curseur rendu par la page précédente (`next_cursor`).
    pub cursor: Option<String>,
    /// Taille de la page, 1 à 100.
    pub limit: u32,
    /// Inclure les projets archivés.
    pub include_archived: bool,
}

/// Entrée de `project_get`, `project_archive`, `project_delete`,
/// `project_add_file`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectIdInput {
    /// Identifiant du projet (ULID).
    pub project_id: String,
}

/// Entrée de `project_save` : création si `project_id` est `null`, sinon
/// remplacement des champs modifiables (EXF-PRJ-001, 004). Le dossier de
/// sortie n'y figure pas : il n'est choisi que par
/// `project_pick_output_dir`, sélecteur natif ouvert par Rust (décision du
/// 2026-12-12) ; un champ `output_dir` est refusé (`deny_unknown_fields`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectSaveInput {
    /// Projet à modifier ; `null` : création.
    pub project_id: Option<String>,
    /// Nom unique, 1 à 120 caractères.
    pub name: String,
    /// Description (au plus 10 000 caractères).
    pub description: String,
    /// Données personnelles (EXF-PRJ-004).
    pub sensitive: bool,
    /// Exécuteur des prompts `text` : un prompt `code` du projet ; `null` à
    /// la création.
    pub executor_prompt_id: Option<String>,
}

/// Entrée de `project_remove_file`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectFileIdInput {
    /// Projet auquel la référence doit appartenir.
    pub project_id: String,
    /// Identifiant de la référence.
    pub project_file_id: String,
}

/// Projet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectView {
    /// Identifiant.
    pub id: String,
    /// Nom.
    pub name: String,
    /// Description.
    pub description: String,
    /// Données personnelles (EXF-PRJ-004, 09 §5).
    pub sensitive: bool,
    /// Dossier de sortie ; `null` : aucun run lançable (EXF-PRJ-003).
    pub output_dir: Option<String>,
    /// Exécuteur des prompts `text`.
    pub executor_prompt_id: Option<String>,
    /// Création (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: i64,
    /// Dernière modification (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub updated_at: i64,
    /// Archivage (ms UTC).
    #[cfg_attr(test, ts(type = "number | null"))]
    pub archived_at: Option<i64>,
}

/// Page de `project_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectPage {
    /// Projets, par ordre de création.
    pub items: Vec<ProjectView>,
    /// Curseur de la page suivante ; `null` sur la dernière.
    pub next_cursor: Option<String>,
}

/// Référence à un fichier d'entrée (EXF-PRJ-005) : jamais copié.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectFileView {
    /// Identifiant.
    pub id: String,
    /// Nom du fichier (dernier composant du chemin).
    pub name: String,
    /// Chemin local.
    pub local_path: String,
    /// Taille en octets à l'ajout.
    #[cfg_attr(test, ts(type = "number"))]
    pub size_bytes: u64,
    /// SHA-256 à l'ajout.
    pub sha256: String,
    /// Ajout (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub added_at: i64,
}

/// Sortie de `project_get` : fiche du projet et références de fichiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectDetailView {
    /// Projet.
    pub project: ProjectView,
    /// Fichiers d'entrée référencés.
    pub files: Vec<ProjectFileView>,
}

/// Lignes supprimées avec un projet (EXF-PRJ-002), affichées aussi par la
/// confirmation native.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectVolumesView {
    /// Prompts.
    #[cfg_attr(test, ts(type = "number"))]
    pub prompts: u64,
    /// Versions de prompts.
    #[cfg_attr(test, ts(type = "number"))]
    pub prompt_versions: u64,
    /// Références de fichiers d'entrée.
    #[cfg_attr(test, ts(type = "number"))]
    pub files: u64,
    /// Runs (et leurs sorties).
    #[cfg_attr(test, ts(type = "number"))]
    pub runs: u64,
    /// Références d'artefacts.
    #[cfg_attr(test, ts(type = "number"))]
    pub artifacts: u64,
}

/// Sortie de `project_add_file` : `file` absent si le sélecteur natif a
/// été fermé sans choix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectFileAddOutput {
    /// Référence ajoutée.
    pub file: Option<ProjectFileView>,
}

/// Sortie de `project_pick_output_dir` : `project` absent si le sélecteur
/// natif a été fermé sans choix (rien n'est modifié).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProjectOutputDirOutput {
    /// Projet avec son nouveau dossier de sortie.
    pub project: Option<ProjectView>,
}

/// Type d'un prompt (07 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum PromptKindView {
    /// Programme Python.
    Code,
    /// Texte exécuté par l'exécuteur du projet.
    Text,
    /// Préparation du runtime.
    Setup,
}

/// Entrée de `prompt_list`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptListInput {
    /// Projet.
    pub project_id: String,
    /// Curseur rendu par la page précédente.
    pub cursor: Option<String>,
    /// Taille de la page, 1 à 100.
    pub limit: u32,
}

/// Entrée de `prompt_get` : `version` absente → dernière version.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptGetInput {
    /// Prompt.
    pub prompt_id: String,
    /// Version à afficher.
    pub version: Option<u32>,
}

/// Entrée de `prompt_save` : création (version 1) si `prompt_id` est
/// `null` (`project_id`, `title`, `kind` requis), sinon nouvelle version
/// `n+1` (`project_id`, `title`, `kind` à `null`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptSaveInput {
    /// Prompt à modifier ; `null` : création.
    pub prompt_id: Option<String>,
    /// Projet (création).
    pub project_id: Option<String>,
    /// Titre, 1 à 120 caractères (création).
    pub title: Option<String>,
    /// Type (création).
    pub kind: Option<PromptKindView>,
    /// Corps (au plus 1 048 576 caractères).
    pub body: String,
    /// Schéma des paramètres, JSON (07 §2, au plus 64 Kio).
    pub params_schema: String,
}

/// Entrée de `prompt_archive`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptIdInput {
    /// Prompt.
    pub prompt_id: String,
}

/// Entrée de `prompt_duplicate`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptDuplicateInput {
    /// Prompt source (sa dernière version est copiée).
    pub prompt_id: String,
    /// Titre du nouveau prompt.
    pub title: String,
}

/// Entrée de `prompt_diff`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptDiffInput {
    /// Prompt.
    pub prompt_id: String,
    /// Version de départ.
    pub from: u32,
    /// Version d'arrivée.
    pub to: u32,
}

/// Prompt, avec les raisons qui empêchent son lancement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptView {
    /// Identifiant.
    pub id: String,
    /// Projet.
    pub project_id: String,
    /// Titre.
    pub title: String,
    /// Type.
    pub kind: PromptKindView,
    /// Dernière version.
    pub current_version: u32,
    /// Création (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: i64,
    /// Archivage (ms UTC).
    #[cfg_attr(test, ts(type = "number | null"))]
    pub archived_at: Option<i64>,
    /// Raisons qui désactivent « Lancer » (EXF-PRJ-003, EXF-PRM-004),
    /// dans un ordre stable ; message `error.<CODE>`.
    pub launch_blockers: Vec<ErrorCode>,
}

/// Page de `prompt_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptPage {
    /// Prompts, par ordre de création.
    pub items: Vec<PromptView>,
    /// Curseur de la page suivante ; `null` sur la dernière.
    pub next_cursor: Option<String>,
}

/// Version d'un prompt (immuable, EXF-DAT-003).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptVersionView {
    /// Numéro.
    pub version: u32,
    /// Corps.
    pub body: String,
    /// Schéma des paramètres (JSON).
    pub params_schema: String,
    /// Création (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: i64,
}

/// Version dans la liste des versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptVersionSummary {
    /// Numéro.
    pub version: u32,
    /// Création (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: i64,
}

/// Sortie de `prompt_get`, `prompt_save`, `prompt_duplicate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptDetailView {
    /// Prompt.
    pub prompt: PromptView,
    /// Version affichée.
    pub version: PromptVersionView,
    /// Toutes les versions, de la plus ancienne à la plus récente.
    pub versions: Vec<PromptVersionSummary>,
}

/// Nature d'une ligne de comparaison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum DiffOpView {
    /// Identique.
    Same,
    /// Ajoutée.
    Added,
    /// Retirée.
    Removed,
}

/// Ligne de comparaison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DiffLineView {
    /// Nature.
    pub op: DiffOpView,
    /// Texte.
    pub text: String,
}

/// Sortie de `prompt_diff` (EXF-PRM-001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptDiffView {
    /// Version de départ.
    pub from: u32,
    /// Version d'arrivée.
    pub to: u32,
    /// Lignes, dans l'ordre.
    pub lines: Vec<DiffLineView>,
}
