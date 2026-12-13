//! `reveal_artifact_dir` (EXF-IPC-005, EXF-ART-005) : montre dans
//! l'explorateur le dossier des artefacts d'un run, `<dossier de sortie du
//! projet>/<run_id>/` (EXF-ART-001), **confiné** au dossier de sortie du
//! projet.
//!
//! Jalon 2 : aucun run n'existe encore (base SQLite au jalon 4, exécution
//! au jalon 5). Le port [`RunOutputDirs`] n'a donc pas d'adaptateur de
//! production autre que [`NoRuns`] : tout `run_id` bien formé est inconnu
//! et refusé (`INVALID_INPUT`, « identifiants existants » d'EXF-IPC-001).

use std::path::{Path, PathBuf};

use serde::Deserialize;

use collabview_core::ErrorKind;

use crate::error::{AppError, ErrorCode};
use crate::external::SystemOpener;

/// Entrée de `reveal_artifact_dir`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RevealArtifactDirInput {
    /// Identifiant du run (ULID, 26 caractères Crockford base32).
    pub run_id: String,
}

/// Dossier de sortie du projet d'un run (port de lecture ; adaptateur
/// SQLite au jalon 4).
pub trait RunOutputDirs {
    /// Dossier de sortie du projet du run, ou `None` si le run est inconnu.
    fn project_output_dir(&self, run_id: &str) -> Option<PathBuf>;
}

/// Aucun run (jalon 2) : tout identifiant est inconnu.
#[derive(Debug, Default)]
pub struct NoRuns;

impl RunOutputDirs for NoRuns {
    fn project_output_dir(&self, _run_id: &str) -> Option<PathBuf> {
        None
    }
}

/// Alphabet Crockford base32 (ULID), sans `I`, `L`, `O`, `U`.
const CROCKFORD: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Vrai si `s` est un ULID : 26 caractères Crockford base32 (casse
/// indifférente), premier caractère au plus `7` (128 bits).
#[must_use]
pub fn is_ulid(s: &str) -> bool {
    s.len() == 26
        && s.chars()
            .all(|c| CROCKFORD.contains(c.to_ascii_uppercase()) && c.is_ascii())
        && s.chars().next().is_some_and(|c| ('0'..='7').contains(&c))
}

/// Dossier des artefacts du run, confiné au dossier de sortie du projet :
/// les deux chemins sont résolus (`canonicalize` : liens, `..`) et le
/// dossier du run doit être **sous** le dossier de sortie.
///
/// # Errors
/// `INVALID_INPUT` si le dossier du run est hors du dossier de sortie, ou
/// si l'un des deux n'existe pas.
pub fn confined_run_dir(
    output_dir: &Path,
    run_id: &str,
    correlation_id: &str,
) -> Result<PathBuf, AppError> {
    let refuse = |detail: &str| AppError::invalid_input(correlation_id, detail);
    if !is_ulid(run_id) {
        return Err(refuse("run_id : ULID attendu"));
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "bloquant : appelé dans spawn_blocking (commande reveal_artifact_dir)"
    )]
    let root = output_dir
        .canonicalize()
        .map_err(|e| refuse(&format!("dossier de sortie illisible : {e}")))?;
    #[expect(
        clippy::disallowed_methods,
        reason = "bloquant : appelé dans spawn_blocking (commande reveal_artifact_dir)"
    )]
    let dir = root
        .join(run_id)
        .canonicalize()
        .map_err(|e| refuse(&format!("dossier du run illisible : {e}")))?;
    if dir == root || !dir.starts_with(&root) {
        return Err(refuse("dossier du run hors du dossier de sortie du projet"));
    }
    Ok(dir)
}

/// `reveal_artifact_dir` sans Tauri.
///
/// # Errors
/// `INVALID_INPUT` (identifiant mal formé ou inconnu, dossier hors du
/// dossier de sortie) ; `OPEN_EXTERNAL_FAILED` si l'explorateur refuse.
pub fn reveal_artifact_dir(
    input: &RevealArtifactDirInput,
    runs: &dyn RunOutputDirs,
    opener: &dyn SystemOpener,
    correlation_id: &str,
) -> Result<(), AppError> {
    if !is_ulid(&input.run_id) {
        return Err(AppError::invalid_input(
            correlation_id,
            "run_id : ULID attendu",
        ));
    }
    let output_dir = runs
        .project_output_dir(&input.run_id)
        .ok_or_else(|| AppError::invalid_input(correlation_id, "run_id inconnu"))?;
    let dir = confined_run_dir(&output_dir, &input.run_id, correlation_id)?;
    opener.reveal_dir(&dir).map_err(|detail| {
        tracing::warn!(detail = %detail, "explorateur : ouverture refusée");
        AppError::new(
            ErrorCode::OpenExternalFailed,
            ErrorKind::Retryable,
            correlation_id,
        )
        .with_param("detail", &detail)
    })
}

#[cfg(test)]
// ENF-CNC-005 : fichiers du test préparés hors du code livré.
#[allow(clippy::disallowed_methods)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::external::tests::RecordingOpener;

    const RUN: &str = "01JF0000000000000000000000";
    const OTHER: &str = "01JF0000000000000000000001";

    struct Runs(BTreeMap<String, PathBuf>);

    impl RunOutputDirs for Runs {
        fn project_output_dir(&self, run_id: &str) -> Option<PathBuf> {
            self.0.get(run_id).cloned()
        }
    }

    #[test]
    fn exf_ipc_005_reveal_artifact_dir_opens_the_confined_run_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("projet");
        std::fs::create_dir_all(out.join(RUN)).unwrap();
        let runs = Runs([(RUN.to_owned(), out.clone())].into());
        let opener = RecordingOpener::default();
        let input = RevealArtifactDirInput {
            run_id: RUN.to_owned(),
        };
        reveal_artifact_dir(&input, &runs, &opener, "r").unwrap();
        assert_eq!(
            *opener.dirs.borrow(),
            [out.join(RUN).canonicalize().unwrap()]
        );
    }

    #[test]
    fn exf_ipc_005_reveal_artifact_dir_of_a_run_of_another_folder_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("projet");
        let elsewhere = tmp.path().join("ailleurs");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::create_dir_all(elsewhere.join(OTHER)).unwrap();
        // Le run OTHER n'a pas de dossier sous la sortie du projet `out` :
        // son dossier réel est ailleurs → refus, rien n'est ouvert.
        let runs = Runs([(OTHER.to_owned(), out.clone())].into());
        let opener = RecordingOpener::default();
        let e = reveal_artifact_dir(
            &RevealArtifactDirInput {
                run_id: OTHER.to_owned(),
            },
            &runs,
            &opener,
            "r",
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        assert!(opener.dirs.borrow().is_empty());

        // Traversée : identifiants qui sortiraient du dossier → refusés
        // avant tout accès au disque.
        for bad in ["..", "../ailleurs", "01JF000000000000000000000/", "C:x", ""] {
            assert!(
                confined_run_dir(&out, bad, "r").is_err(),
                "{bad} doit être refusé"
            );
        }
    }

    #[test]
    fn exf_ipc_001_unknown_or_malformed_run_id_is_invalid_input() {
        let opener = RecordingOpener::default();
        for (id, why) in [
            (RUN, "inconnu"),
            ("pas-un-ulid", "mal formé"),
            ("81JF0000000000000000000000", "dépasse 128 bits"),
            ("01JF000000000000000000000I", "lettre hors alphabet"),
        ] {
            let e = reveal_artifact_dir(
                &RevealArtifactDirInput {
                    run_id: id.to_owned(),
                },
                &NoRuns,
                &opener,
                "r",
            )
            .unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidInput, "{why}");
        }
        assert!(opener.dirs.borrow().is_empty());
    }
}
