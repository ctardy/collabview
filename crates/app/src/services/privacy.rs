//! Artefacts et confidentialité dans les services (jalon 5, lot C ; 07 §5,
//! 09 §5). API offerte au lancement des runs (lot B) et à l'interface
//! (lot D) :
//!
//! - [`AppServices::upload_permit`] (ENF-PRIV-004) : permis d'envoi d'un
//!   projet, obtenu avant le **premier** envoi d'une entrée ; boîte native
//!   pour un projet `sensitive` sans accord ; refus → `NOT_CONFIRMED`, rien
//!   n'est envoyé. Les entrées partent ensuite par
//!   `collabview_engine::privacy::upload_with_permit`.
//! - [`AppServices::collect_run`] (EXF-ART-001 à 004, 007, EXF-DAT-004) :
//!   collecte vérifiée dans `<dossier de sortie>/<run_id>/`, puis, pour un
//!   projet `sensitive`, suppression de `in/` (et de `out/` si tout est
//!   vérifié) sur le runtime (ENF-PRIV-003). Un échec du nettoyage lève le
//!   bandeau `REMOTE_CLEANUP_FAILED` et écrit le `GuardEvent`
//!   `remote_cleanup_failed` ; il ne change pas l'issue du run.
//! - [`AppServices::stop_offer_after_run`] (ENF-PRIV-003, décision n° 10) :
//!   proposition d'arrêter le runtime après le dernier run d'un projet
//!   `sensitive` ; l'interface la montre et, sur accord, appelle l'arrêt
//!   ordinaire du runtime. Jamais d'arrêt automatique.
//! - [`AppServices::acknowledge_remote_cleanup_failure`] : retire le
//!   bandeau une fois lu.

use std::collections::BTreeMap;
use std::path::PathBuf;

use collabview_core::ErrorKind;
use collabview_core::ports::RuntimeSession;
use collabview_core::repo::{FailureReason, ProjectRepo, RunId, RunRepo};
use collabview_engine::collect::{self, CollectError, CollectReport, CollectTarget};
use collabview_engine::privacy::{
    self, CleanupError, CleanupReport, ConsentError, StopOffer, UploadPermit,
};

use super::AppServices;
use crate::error::{AppError, ErrorCode};
use crate::notices::NoticeLevel;
use crate::pilot_host::store_error;

/// Résultat de [`AppServices::collect_run`].
#[derive(Debug)]
pub struct RunCollection {
    /// Collecte : compte rendu, ou échec de la collecte entière.
    pub outcome: Result<CollectReport, CollectError>,
    /// Nettoyage distant (projet `sensitive` seulement).
    pub cleanup: Option<Result<CleanupReport, CleanupError>>,
}

impl RunCollection {
    /// Raison d'échec du run (arc `collecting → failed`, 03 §3.3) ; `None`
    /// si tous les artefacts sont vérifiés. Une erreur de la base pendant
    /// la collecte rend `Err` : le run reste `collecting`, rien n'est
    /// supposé.
    ///
    /// # Errors
    /// La [`CollectError`] de la base.
    pub fn failure_reason(&self) -> Result<Option<FailureReason>, &CollectError> {
        match &self.outcome {
            Ok(report) => Ok(report.failure_reason()),
            Err(e) => e.failure_reason().map(Some).ok_or(e),
        }
    }
}

fn run_id(raw: &str, cid: &str) -> Result<RunId, AppError> {
    RunId::parse(raw).map_err(|_| AppError::invalid_input(cid, "run_id : ULID attendu"))
}

impl AppServices {
    /// Permis d'envoi des entrées d'un projet (ENF-PRIV-004).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `NOT_CONFIRMED` (refus : aucun envoi),
    /// `CONFIRM_UNAVAILABLE`, erreurs de la base.
    pub async fn upload_permit(&self, project: &str, cid: &str) -> Result<UploadPermit, AppError> {
        let id = collabview_core::repo::ProjectId::parse(project)
            .map_err(|_| AppError::invalid_input(cid, "project_id : ULID attendu"))?;
        let confirm = self.confirm_port(cid)?;
        let store = self.store(cid).await?;
        privacy::upload_permit(&*store, &*confirm, &id)
            .await
            .map_err(|e| match e {
                ConsentError::Refused => {
                    AppError::new(ErrorCode::NotConfirmed, ErrorKind::UserAction, cid)
                }
                ConsentError::ConfirmUnavailable(c) => {
                    AppError::new(ErrorCode::ConfirmUnavailable, ErrorKind::Fatal, cid)
                        .with_param("detail", &c.to_string())
                }
                ConsentError::Store(s) => store_error(&s, cid),
            })
    }

    /// Collecte des artefacts d'un run terminé, puis nettoyage distant d'un
    /// projet `sensitive` (voir le module).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `OUTPUT_DIR_MISSING` (projet sans
    /// dossier de sortie), erreurs de la base avant la collecte.
    pub async fn collect_run(
        &self,
        session: &dyn RuntimeSession,
        run: &str,
        cid: &str,
    ) -> Result<RunCollection, AppError> {
        let id = run_id(run, cid)?;
        let store = self.store(cid).await?;
        let r = RunRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let project = ProjectRepo::get(&*store, &r.project_id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let Some(output_dir) = project.output_dir.clone() else {
            return Err(AppError::new(
                ErrorCode::OutputDirMissing,
                ErrorKind::UserAction,
                cid,
            ));
        };
        let target = CollectTarget {
            run_id: id.clone(),
            output_dir: PathBuf::from(output_dir),
        };
        let outcome = collect::collect(session, &*store, &target).await;
        if let Err(e) = &outcome {
            tracing::error!(request_id = cid, run_id = id.as_str(), error = %e, "collecte des artefacts en échec");
        }
        let cleanup = if project.sensitive {
            let all_verified = outcome.as_ref().is_ok_and(CollectReport::all_verified);
            let done = privacy::cleanup_sensitive_run(
                session,
                &*store,
                &*self.clock,
                &r.runtime_id,
                &id,
                all_verified,
            )
            .await;
            if done.is_err() {
                let params = BTreeMap::from([("run_id".to_owned(), id.as_str().to_owned())]);
                if let Err(e) =
                    self.notices
                        .raise(NoticeLevel::Error, ErrorCode::RemoteCleanupFailed, params)
                {
                    tracing::error!(request_id = cid, detail = %e, "bandeau REMOTE_CLEANUP_FAILED non émis (lisible par notice_list)");
                }
            }
            Some(done)
        } else {
            None
        };
        Ok(RunCollection { outcome, cleanup })
    }

    /// Proposition d'arrêt du runtime après la fin d'un run (ENF-PRIV-003).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, erreurs de la base.
    pub async fn stop_offer_after_run(
        &self,
        run: &str,
        cid: &str,
    ) -> Result<Option<StopOffer>, AppError> {
        let id = run_id(run, cid)?;
        let store = self.store(cid).await?;
        privacy::stop_offer_after_run(&*store, &*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))
    }

    /// Retire le bandeau `REMOTE_CLEANUP_FAILED` (lu par l'utilisateur).
    ///
    /// # Errors
    /// `DIALOG_FAILED` si l'annonce de retrait n'a pas pu être émise.
    pub fn acknowledge_remote_cleanup_failure(&self, cid: &str) -> Result<(), AppError> {
        self.notices
            .clear(ErrorCode::RemoteCleanupFailed)
            .map_err(|e| {
                AppError::new(ErrorCode::DialogFailed, ErrorKind::Retryable, cid)
                    .with_param("detail", &e.to_string())
            })
    }
}
