//! `pick_directory` (EXF-IPC-005) : sélecteur natif de dossier ouvert par
//! Rust (plugin `dialog`, aucune permission côté webview, ENF-UIS-002).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use collabview_core::ErrorKind;

use crate::error::{AppError, ErrorCode};

/// Usage du dossier demandé (énuméré fermé).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum DirectoryPurpose {
    /// Dossier de sortie d'un projet (EXF-PRJ-003).
    #[serde(rename = "output_dir")]
    OutputDir,
}

/// Entrée de `pick_directory`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PickDirectoryInput {
    /// Usage du dossier.
    pub purpose: DirectoryPurpose,
}

/// Sortie de `pick_directory` : `path` absent si l'utilisateur annule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PickDirectoryOutput {
    /// Dossier choisi.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub path: Option<String>,
}

/// Convertit le choix du sélecteur. Un chemin qui n'est pas de l'Unicode
/// valide est refusé (`DIALOG_FAILED`) plutôt que transmis altéré.
///
/// # Errors
/// `DIALOG_FAILED` si le chemin n'est pas représentable sans perte.
pub fn to_output(
    choice: Option<PathBuf>,
    correlation_id: &str,
) -> Result<PickDirectoryOutput, AppError> {
    let Some(path) = choice else {
        return Ok(PickDirectoryOutput { path: None });
    };
    let text = path.into_os_string().into_string().map_err(|_| {
        AppError::new(
            ErrorCode::DialogFailed,
            ErrorKind::UserAction,
            correlation_id,
        )
        .with_param("detail", "chemin non représentable en Unicode")
    })?;
    Ok(PickDirectoryOutput { path: Some(text) })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tauri::ipc::InvokeBody;

    use super::*;
    use crate::ipc::parse_input;

    #[test]
    fn exf_ipc_001_pick_directory_accepts_only_the_closed_purpose() {
        let ok: PickDirectoryInput =
            parse_input(&InvokeBody::Json(json!({"purpose": "output_dir"}))).unwrap();
        assert_eq!(ok.purpose, DirectoryPurpose::OutputDir);
        for bad in [
            json!({"purpose": "C:\\Windows"}),
            json!({"purpose": "OutputDir"}),
            json!({"purpose": "output_dir", "defaultPath": "C:\\"}),
            json!({}),
        ] {
            assert!(
                parse_input::<PickDirectoryInput>(&InvokeBody::Json(bad.clone())).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn exf_ipc_005_pick_directory_output_omits_path_on_cancel() {
        let v = serde_json::to_value(to_output(None, "r").unwrap()).unwrap();
        assert_eq!(v, json!({}));
        let v = serde_json::to_value(to_output(Some(PathBuf::from("D:\\sorties")), "r").unwrap())
            .unwrap();
        assert_eq!(v, json!({"path": "D:\\sorties"}));
    }
}
