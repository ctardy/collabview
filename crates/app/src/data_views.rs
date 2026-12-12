//! Types IPC des données locales (jalon 4, lot B, 08 §4) : état et tailles
//! de la base (EXF-DAT-025), récupération d'une base corrompue
//! (ENF-RES-006), export et suppression complète (EXF-DAT-024).
//!
//! Aucun chemin complet n'est rendu : seulement des noms de fichiers ou de
//! dossiers (le dossier de l'utilisateur n'apparaît jamais, EXF-DIAG-002).
//! Heures en millisecondes UTC.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::AppError;

/// Intégrité de `collabview.sqlite3` (ENF-RES-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum IntegrityView {
    /// Contrôle pas encore lancé (avant le premier rendu).
    NotChecked,
    /// `quick_check` en cours (au-delà du budget de 5 s : poursuivi en
    /// tâche de fond).
    Checking,
    /// `quick_check` sans erreur.
    Ok,
    /// Base corrompue : écran de récupération.
    Corrupt,
    /// Contrôle impossible (base non ouverte pour une autre raison, erreur
    /// d'entrée-sortie).
    Failed,
}

/// Tailles des fichiers (EXF-DAT-025).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DataSizesView {
    /// `collabview.sqlite3` et son journal WAL, en octets.
    #[cfg_attr(test, ts(type = "number"))]
    pub main_bytes: u64,
    /// `outputs.sqlite3` et son journal WAL, en octets.
    #[cfg_attr(test, ts(type = "number"))]
    pub outputs_bytes: u64,
    /// Dossier `backups/`, en octets.
    #[cfg_attr(test, ts(type = "number"))]
    pub backups_bytes: u64,
}

/// Sorte de sauvegarde.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum BackupKindView {
    /// Quotidienne (EXF-DAT-023).
    Daily,
    /// Avant migration (EXF-DAT-011).
    PreMigration,
}

/// Une sauvegarde.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct BackupView {
    /// Nom du fichier.
    pub file_name: String,
    /// Sorte.
    pub kind: BackupKindView,
    /// Version de schéma sauvegardée.
    #[cfg_attr(test, ts(type = "number"))]
    pub schema_version: i64,
    /// Heure de la sauvegarde (ms UTC).
    #[cfg_attr(test, ts(type = "number"))]
    pub taken_at: i64,
}

/// Sortie de `data_status` (Paramètres, écran de récupération).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DataStatusView {
    /// Intégrité de la base principale.
    pub integrity: IntegrityView,
    /// Base corrompue : l'écran de récupération propose ses deux voies.
    pub recovery_needed: bool,
    /// Base ouverte en lecture seule explicite (ENF-RES-005).
    pub read_only: bool,
    /// Tailles ; `null` si la base n'est pas ouverte.
    pub sizes: Option<DataSizesView>,
    /// Sauvegardes, de la plus récente à la plus ancienne.
    pub backups: Vec<BackupView>,
    /// Erreur d'ouverture de la base, s'il y en a une.
    pub open_error: Option<AppError>,
}

/// Voie de récupération (ENF-RES-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum RecoveryActionView {
    /// Restaurer la sauvegarde la plus récente.
    RestoreLatest,
    /// Repartir d'une base vide.
    StartEmpty,
}

/// Entrée de `data_recover`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DataRecoverInput {
    /// Voie choisie.
    pub action: RecoveryActionView,
}

/// Sortie de `data_recover`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DataRecoverOutput {
    /// Nom du fichier corrompu mis de côté (renommé, conservé).
    pub set_aside: String,
    /// Sauvegarde restaurée ; `null` : base vide.
    pub restored_from: Option<String>,
    /// État après la récupération.
    pub status: DataStatusView,
}

/// Export écrit (EXF-DAT-024).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DataExportView {
    /// Nom du dossier créé dans la destination choisie.
    pub dir_name: String,
    /// Lignes par table.
    #[cfg_attr(test, ts(type = "Record<string, number>"))]
    pub rows: BTreeMap<String, u64>,
    /// Fichiers de prompts écrits.
    #[cfg_attr(test, ts(type = "number"))]
    pub prompt_files: u64,
    /// Octets écrits.
    #[cfg_attr(test, ts(type = "number"))]
    pub bytes: u64,
}

/// Sortie de `data_export` : `exported` est `null` si le sélecteur a été
/// fermé sans choix (rien n'est écrit, ce n'est pas une erreur).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DataExportOutput {
    /// Export écrit.
    pub exported: Option<DataExportView>,
}

/// Élément retiré par `data_delete_all`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DeletedItemView {
    /// `database`, `backup`, `log`, `config`, `lock` ou `vault`.
    pub kind: String,
    /// Nom du fichier ou de l'entrée du coffre.
    pub name: String,
    /// Taille (0 pour une entrée du coffre).
    #[cfg_attr(test, ts(type = "number"))]
    pub bytes: u64,
}

/// Sortie de `data_delete_all` : éléments retirés et échecs, listés.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DataDeleteOutput {
    /// Éléments retirés.
    pub removed: Vec<DeletedItemView>,
    /// Éléments non retirés (la raison est journalisée).
    pub failed: Vec<DeletedItemView>,
    /// Tous les éléments du plan ont été retirés.
    pub complete: bool,
}
