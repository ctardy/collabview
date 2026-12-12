//! Confidentialité des projets `sensitive` (09 §5 ; jalon 5, lot C).
//!
//! - **ENF-PRIV-004, accord d'envoi** : [`upload_permit`] est le seul moyen
//!   d'obtenir un [`UploadPermit`], et [`upload_with_permit`] le seul
//!   chemin d'envoi d'une entrée de run qui l'exige. Projet non `sensitive`
//!   → permis sans question ; `sensitive` avec accord déjà enregistré
//!   (`project.upload_consent_at`) → permis sans question ; sinon boîte
//!   native (port `UserConfirm`, ENF-SEC-008, clé
//!   [`CONSENT_MESSAGE_KEY`]) : refus → [`ConsentError::Refused`], aucun
//!   envoi possible ; accord → enregistré une fois
//!   (`ProjectRepo::record_upload_consent`), plus demandé pour ce projet.
//! - **ENF-PRIV-003, nettoyage distant** : [`cleanup_sensitive_run`]
//!   supprime `in/` du run, puis `out/` si tous les artefacts sont vérifiés
//!   (sinon `out/` reste pour « télécharger de nouveau », décision du
//!   2026-12-12, lot C) ; un échec écrit le `GuardEvent`
//!   `remote_cleanup_failed` (détail `run_id`, `error`) et rend une erreur
//!   que l'application montre en bandeau.
//! - **ENF-PRIV-003, fin de session de travail** (décision n° 10 du
//!   2026-12-12) : [`stop_offer_after_run`] dit s'il faut **proposer**
//!   l'arrêt du runtime après le dernier run d'un projet `sensitive` sur ce
//!   runtime (jamais un arrêt automatique). La proposition à la fermeture
//!   de l'application est celle d'ENF-CNC-002 (tout runtime `app` actif).

use collabview_core::confirm::{ConfirmError, ConfirmRequest};
use collabview_core::gateway::{GatewayError, ProgressSink, RemotePath, UploadSource};
use collabview_core::guard::{GuardEvent, GuardEventKind};
use collabview_core::ids::RuntimeId;
use collabview_core::ports::{Clock, RuntimeSession, UserConfirm};
use collabview_core::repo::{
    GuardEventRepo, ProjectId, ProjectRepo, Run, RunId, RunRepo, StoreError,
};
use collabview_core::state::StateMachine as _;

use crate::collect::remote_run_dir;

/// Clé i18n de la boîte d'accord d'envoi d'un projet `sensitive`
/// (paramètre `name` : nom du projet).
pub const CONSENT_MESSAGE_KEY: &str = "confirm.sensitive_upload";

/// Droit d'envoyer les entrées d'un projet sur un runtime (ENF-PRIV-004).
/// Ne se construit que par [`upload_permit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadPermit {
    project_id: ProjectId,
    asked: bool,
}

impl UploadPermit {
    /// Projet concerné.
    #[must_use]
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }

    /// Vrai si la boîte d'accord a été montrée pour obtenir ce permis.
    #[must_use]
    pub fn asked(&self) -> bool {
        self.asked
    }
}

/// Refus ou impossibilité d'obtenir un [`UploadPermit`].
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ConsentError {
    /// L'utilisateur a refusé : rien n'est envoyé (`NOT_CONFIRMED`).
    #[error("envoi refusé par l'utilisateur")]
    Refused,
    /// Boîte native impossible à ouvrir (`CONFIRM_UNAVAILABLE`) : rien
    /// n'est envoyé, jamais une réponse supposée.
    #[error("boîte d'accord indisponible : {0}")]
    ConfirmUnavailable(ConfirmError),
    /// Base.
    #[error("base : {0}")]
    Store(#[from] StoreError),
}

/// Permis d'envoi pour `project` (voir le module).
///
/// # Errors
/// [`ConsentError`] : refus, boîte indisponible, projet inconnu, base.
pub async fn upload_permit(
    projects: &dyn ProjectRepo,
    confirm: &dyn UserConfirm,
    project: &ProjectId,
) -> Result<UploadPermit, ConsentError> {
    let p = projects.get(project).await?;
    if !p.sensitive || p.upload_consent_at.is_some() {
        return Ok(UploadPermit {
            project_id: p.id,
            asked: false,
        });
    }
    let req = ConfirmRequest {
        message_key: CONSENT_MESSAGE_KEY.to_owned(),
        params: vec![("name".to_owned(), p.name.clone())],
    };
    let accepted = confirm
        .confirm(req)
        .await
        .map_err(ConsentError::ConfirmUnavailable)?;
    if !accepted {
        tracing::info!(
            op = "upload_consent",
            project_id = project.as_str(),
            "envoi d'un projet sensible refusé : aucun envoi (ENF-PRIV-004)"
        );
        return Err(ConsentError::Refused);
    }
    projects.record_upload_consent(project).await?;
    tracing::info!(
        op = "upload_consent",
        project_id = project.as_str(),
        "accord d'envoi enregistré (ENF-PRIV-004)"
    );
    Ok(UploadPermit {
        project_id: p.id,
        asked: true,
    })
}

/// Envoi d'une entrée de run sous couvert d'un permis (ENF-PRIV-004) : le
/// lancement d'un run (lot B) n'envoie une entrée que par cette fonction.
///
/// # Errors
/// [`GatewayError`] de l'envoi.
pub async fn upload_with_permit(
    session: &dyn RuntimeSession,
    permit: &UploadPermit,
    path: &RemotePath,
    src: Box<dyn UploadSource>,
    progress: ProgressSink,
) -> Result<(), GatewayError> {
    tracing::debug!(op = "upload", project_id = permit.project_id.as_str(), path = %path.0, "envoi sous permis");
    session.upload(path, src, progress).await
}

/// Ce qui a été supprimé sur le runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    /// Dossiers supprimés (ou déjà absents).
    pub removed: Vec<RemotePath>,
    /// `out/` gardé : des artefacts ne sont pas vérifiés.
    pub kept_out: bool,
}

/// Échec du nettoyage distant (ENF-PRIV-003).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CleanupError {
    /// Suppression en échec ; `GuardEvent` `remote_cleanup_failed` écrit
    /// (`event_recorded`), ou pas si la base a refusé aussi.
    #[error("suppression distante en échec ({path}) : {error}")]
    Failed {
        /// Dossier distant non supprimé.
        path: String,
        /// Erreur du runtime.
        error: GatewayError,
        /// `GuardEvent` écrit.
        event_recorded: bool,
    },
}

async fn remove(session: &dyn RuntimeSession, path: &RemotePath) -> Result<(), GatewayError> {
    match session.delete(path).await {
        // Déjà absent (run sans entrée, `out/` vide) : le but est atteint.
        Ok(()) | Err(GatewayError::FileNotFound) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Supprime `in/` et, si `all_verified`, `out/` du run sur le runtime
/// (ENF-PRIV-003). Appelé après la collecte d'un run d'un projet
/// `sensitive`.
///
/// # Errors
/// [`CleanupError::Failed`] à la première suppression en échec (la
/// suivante est quand même tentée) ; `GuardEvent` écrit.
pub async fn cleanup_sensitive_run(
    session: &dyn RuntimeSession,
    events: &dyn GuardEventRepo,
    clock: &dyn Clock,
    runtime: &RuntimeId,
    run: &RunId,
    all_verified: bool,
) -> Result<CleanupReport, CleanupError> {
    let dir = remote_run_dir(run);
    let mut targets = vec![RemotePath(format!("{}/in", dir.0))];
    if all_verified {
        targets.push(RemotePath(format!("{}/out", dir.0)));
    }
    let mut removed = Vec::new();
    let mut first_failure: Option<(String, GatewayError)> = None;
    for t in targets {
        match remove(session, &t).await {
            Ok(()) => removed.push(t),
            Err(e) => {
                tracing::error!(
                    op = "remote_cleanup",
                    run_id = run.as_str(),
                    runtime_id = runtime.as_str(),
                    error = %e,
                    "suppression distante en échec (ENF-PRIV-003)"
                );
                if first_failure.is_none() {
                    first_failure = Some((t.0, e));
                }
            }
        }
    }
    let Some((path, error)) = first_failure else {
        tracing::info!(
            op = "remote_cleanup",
            run_id = run.as_str(),
            runtime_id = runtime.as_str(),
            kept_out = !all_verified,
            "entrées et sorties distantes supprimées (ENF-PRIV-003)"
        );
        return Ok(CleanupReport {
            removed,
            kept_out: !all_verified,
        });
    };
    let event = GuardEvent {
        at: clock.now(),
        runtime_id: Some(runtime.clone()),
        kind: GuardEventKind::RemoteCleanupFailed,
        detail: vec![
            ("run_id", run.as_str().to_owned()),
            ("error", error.to_string()),
        ],
    };
    let event_recorded = match events.record(event).await {
        Ok(()) => true,
        Err(e) => {
            tracing::error!(
                op = "remote_cleanup",
                run_id = run.as_str(),
                error = %e,
                "GuardEvent remote_cleanup_failed non écrit"
            );
            false
        }
    };
    Err(CleanupError::Failed {
        path,
        error,
        event_recorded,
    })
}

/// Proposition d'arrêter un runtime (ENF-PRIV-003, décision n° 10) :
/// jamais un arrêt automatique ; l'acceptation passe par l'arrêt
/// ordinaire du runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopOffer {
    /// Runtime à proposer d'arrêter.
    pub runtime_id: RuntimeId,
    /// Projet `sensitive` dont le dernier run vient de finir.
    pub project_id: ProjectId,
}

/// Règle pure : proposer l'arrêt si le projet est `sensitive`, si `run` est
/// dans un état final et si aucun autre run non terminé du même projet ne
/// reste sur le même runtime.
#[must_use]
pub fn offer_after(sensitive: bool, run: &Run, unfinished: &[Run]) -> Option<StopOffer> {
    if !sensitive || !run.state.is_final() {
        return None;
    }
    let others = unfinished.iter().any(|r| {
        r.id != run.id && r.project_id == run.project_id && r.runtime_id == run.runtime_id
    });
    (!others).then(|| StopOffer {
        runtime_id: run.runtime_id.clone(),
        project_id: run.project_id.clone(),
    })
}

/// Proposition d'arrêt après la fin de `run` (voir [`offer_after`]).
///
/// # Errors
/// Base (run ou projet inconnus).
pub async fn stop_offer_after_run(
    projects: &dyn ProjectRepo,
    runs: &dyn RunRepo,
    run: &RunId,
) -> Result<Option<StopOffer>, StoreError> {
    let r = runs.get(run).await?;
    let p = projects.get(&r.project_id).await?;
    let unfinished = runs.list_unfinished().await?;
    let offer = offer_after(p.sensitive, &r, &unfinished);
    tracing::info!(
        op = "stop_offer",
        run_id = run.as_str(),
        state = r.state.as_str(),
        offered = offer.is_some(),
        "fin de session de travail (ENF-PRIV-003)"
    );
    Ok(offer)
}
