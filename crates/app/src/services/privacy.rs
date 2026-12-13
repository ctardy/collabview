//! Artefacts et confidentialité dans les services (jalon 5, lot C ; 07 §5,
//! 09 §5). API offerte au lancement des runs (lot B) et à l'interface
//! (lot D) :
//!
//! - [`AppServices::upload_permit`] (ENF-PRIV-004) : permis d'envoi d'une
//!   entrée d'un projet ; boîte native pour un projet `sensitive` sans
//!   accord ; refus → `NOT_CONFIRMED`, rien n'est envoyé. Chaque entrée
//!   part ensuite par `collabview_engine::privacy::upload_with_permit`, qui
//!   consomme le permis et le recontrôle (projet, nom, `sensitive`).
//! - [`AppServices::collect_run`] (EXF-ART-001 à 004, 007, EXF-DAT-004,
//!   ENF-RES-005) : run `collecting` exigé ; collecte vérifiée dans
//!   `<dossier de sortie>/<run_id>/`, verdict appliqué (`collecting →
//!   succeeded` ou `failed` avec sa raison : aucun run ne reste
//!   `collecting`), puis, pour un projet `sensitive`, suppression de `in/`
//!   (et de `out/` si tout est vérifié) sur le runtime (ENF-PRIV-003). Un
//!   échec du nettoyage lève le bandeau `REMOTE_CLEANUP_FAILED` et écrit le
//!   `GuardEvent` `remote_cleanup_failed` ; il ne change pas l'issue du run.
//! - [`AppServices::recover_interrupted_collections`] (ENF-RES-005) : au
//!   démarrage, reprise des collectes interrompues des runs `collecting`
//!   (`.part` retirés, artefacts `downloading` passés `failed`).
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
use collabview_core::repo::{FailureReason, ProjectRepo, Run, RunId, RunRepo, RunTransition};
use collabview_core::state::{RunState, StateMachine as _};
use collabview_engine::collect::{
    self, CollectError, CollectReport, CollectTarget, LocalVolume, OutputVolume,
};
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
    /// Run relu après l'application du verdict (`succeeded` ou `failed`).
    pub run: Run,
    /// Nettoyage distant (projet `sensitive` seulement).
    pub cleanup: Option<Result<CleanupReport, CleanupError>>,
}

impl RunCollection {
    /// Raison d'échec du run (arc `collecting → failed`, 03 §3.3) ; `None`
    /// si tous les artefacts sont vérifiés. Toute erreur de la collecte a
    /// une raison ([`CollectError::failure_reason`]).
    #[must_use]
    pub fn failure_reason(&self) -> Option<FailureReason> {
        verdict(&self.outcome)
    }

    /// Refus à montrer à l'utilisateur quand la collecte entière a échoué
    /// pour une cause qu'il peut corriger : dossier de sortie disparu
    /// (`OUTPUT_DIR_MISSING`), espace libre insuffisant
    /// (`OUTPUT_DISK_FULL`, paramètres `needed_bytes`, `available_bytes`).
    /// `None` sinon (la raison d'échec du run suffit).
    #[must_use]
    pub fn refusal(&self, cid: &str) -> Option<AppError> {
        match &self.outcome {
            Err(CollectError::OutputDirMissing) => Some(AppError::new(
                ErrorCode::OutputDirMissing,
                ErrorKind::UserAction,
                cid,
            )),
            Err(CollectError::InsufficientSpace { needed, available }) => Some(
                AppError::new(ErrorCode::OutputDiskFull, ErrorKind::UserAction, cid)
                    .with_param("needed_bytes", &needed.to_string())
                    .with_param("available_bytes", &available.to_string()),
            ),
            _ => None,
        }
    }
}

fn verdict(outcome: &Result<CollectReport, CollectError>) -> Option<FailureReason> {
    match outcome {
        Ok(report) => report.failure_reason(),
        Err(e) => Some(e.failure_reason()),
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

    /// Collecte des artefacts d'un run `collecting`, verdict appliqué,
    /// puis nettoyage distant d'un projet `sensitive` (voir le module).
    ///
    /// # Errors
    /// `INVALID_INPUT`, `NOT_FOUND`, `ILLEGAL_TRANSITION` (run qui n'est
    /// pas `collecting` : rien n'est lu ni écrit), `COLLECTION_IN_PROGRESS`
    /// (une autre opération sur les fichiers du run est en cours : aucun
    /// verdict appliqué), `OUTPUT_DIR_MISSING`
    /// (projet sans dossier de sortie), erreurs de la base (lecture, ou
    /// écriture du verdict).
    pub async fn collect_run(
        &self,
        session: &dyn RuntimeSession,
        volume: &dyn OutputVolume,
        run: &str,
        cid: &str,
    ) -> Result<RunCollection, AppError> {
        let id = run_id(run, cid)?;
        // La reprise au démarrage se termine avant toute collecte.
        if let Err(e) = self.recover_interrupted_collections(cid).await {
            tracing::error!(
                request_id = cid,
                error_code = e.code.as_str(),
                "reprise des collectes interrompues incomplète : collecte poursuivie (elle reprend son propre run)"
            );
        }
        let store = self.store(cid).await?;
        let r = RunRepo::get(&*store, &id)
            .await
            .map_err(|e| store_error(&e, cid))?;
        if r.state != RunState::Collecting {
            tracing::warn!(
                request_id = cid,
                run_id = id.as_str(),
                state = r.state.as_str(),
                "collecte refusée : run hors de l'état collecting"
            );
            return Err(
                AppError::new(ErrorCode::IllegalTransition, ErrorKind::Fatal, cid)
                    .with_param("state", r.state.as_str()),
            );
        }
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
        let outcome = collect::collect(session, &*store, volume, &target).await;
        // Une autre opération sur ce run est en cours : elle appliquera son
        // verdict ; rien n'est touché ici.
        if matches!(outcome, Err(CollectError::RunBusy)) {
            return Err(
                AppError::new(ErrorCode::CollectionInProgress, ErrorKind::Retryable, cid)
                    .with_param("run_id", id.as_str()),
            );
        }
        if let Err(e) = &outcome {
            tracing::error!(request_id = cid, run_id = id.as_str(), error = %e, "collecte des artefacts en échec");
        }
        let reason = verdict(&outcome);
        let change = RunTransition {
            from: RunState::Collecting,
            to: if reason.is_some() {
                RunState::Failed
            } else {
                RunState::Succeeded
            },
            failure_reason: reason,
            exit_code: None,
            started_at: None,
            ended_at: None,
            estimated_cu: None,
        };
        let run_after = RunRepo::transition(&*store, &id, change)
            .await
            .map_err(|e| store_error(&e, cid))?;
        tracing::info!(
            request_id = cid,
            run_id = id.as_str(),
            state = run_after.state.as_str(),
            failure_reason = reason.map_or("none", FailureReason::as_str),
            "verdict de la collecte appliqué"
        );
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
        Ok(RunCollection {
            outcome,
            run: run_after,
            cleanup,
        })
    }

    /// Reprise, au démarrage, des collectes interrompues (ENF-RES-005,
    /// revues du lot C) : pour chaque run `collecting` dont le projet a un
    /// dossier de sortie, `collect::recover_interrupted`. Tous les runs
    /// sont tentés ; chaque échec est journalisé (`ERROR`). Faite **une
    /// seule fois** (résultat mémorisé) ; [`AppServices::collect_run`]
    /// l'attend avant toute collecte.
    ///
    /// # Errors
    /// Erreurs de la base à la lecture des runs ; sinon le premier échec
    /// d'une reprise, une fois toutes tentées.
    pub async fn recover_interrupted_collections(&self, cid: &str) -> Result<usize, AppError> {
        self.collections_recovered
            .get_or_init(|| self.recover_all_collections(cid))
            .await
            .clone()
    }

    async fn recover_all_collections(&self, cid: &str) -> Result<usize, AppError> {
        let store = self.store(cid).await?;
        let runs = RunRepo::list_unfinished(&*store)
            .await
            .map_err(|e| store_error(&e, cid))?;
        let mut recovered = 0usize;
        let mut first_error: Option<AppError> = None;
        for r in runs.iter().filter(|r| r.state == RunState::Collecting) {
            let output_dir = match ProjectRepo::get(&*store, &r.project_id).await {
                Ok(p) => p.output_dir,
                Err(e) => {
                    tracing::error!(request_id = cid, run_id = r.id.as_str(), error = %e, "reprise de la collecte : projet illisible");
                    first_error.get_or_insert_with(|| store_error(&e, cid));
                    continue;
                }
            };
            let Some(output_dir) = output_dir else {
                continue;
            };
            let target = CollectTarget {
                run_id: r.id.clone(),
                output_dir: PathBuf::from(output_dir),
            };
            match collect::recover_interrupted(&*store, &LocalVolume, &target).await {
                Ok(_) => recovered += 1,
                Err(e) => {
                    tracing::error!(request_id = cid, run_id = r.id.as_str(), error = %e, "reprise de la collecte en échec");
                    first_error.get_or_insert_with(|| match &e {
                        CollectError::Store(s) => store_error(s, cid),
                        // Lecture ou retrait local impossible (seule autre
                        // erreur de la reprise) ; motif sans chemin.
                        _ => AppError::new(ErrorCode::TransferLocalIo, ErrorKind::Retryable, cid)
                            .with_param("detail", &e.to_string()),
                    });
                }
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(recovered),
        }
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
