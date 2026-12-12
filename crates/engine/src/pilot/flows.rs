//! Tâches filles de l'acteur : appels à Colab et à Jupyter, résultat rendu
//! à l'acteur par un message interne (envoi en attente sur le canal borné :
//! jamais perdu tant que l'acteur vit).

use std::sync::Arc;
use std::time::Duration;

use collabview_core::clock::Countdown;
use collabview_core::colab::{
    ColabError, ConnectionInfo, CreateRuntime, OperationRef, OperationStatus, RPC_ALREADY_EXISTS,
    RPC_FAILED_PRECONDITION, RemoteRuntime,
};
use collabview_core::gateway::{GatewayError, RemoteEntryKind, RemotePath};
use collabview_core::{RuntimeId, RuntimeName};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::actor::{Internal, Msg};
use super::{PilotPorts, UnknownRun};
use crate::runtime::{RuntimeAccessError, RuntimeSupervisor};

/// Plafond d'un appel `:wait` (ENF-COL-004 : 30 s par appel).
const WAIT_SLICE: Duration = Duration::from_secs(30);

/// Pause entre deux lectures d'une opération encore en cours (`:wait` est
/// « au mieux » et peut rendre la main tout de suite, 04 §2).
const OPERATION_POLL_PAUSE: Duration = Duration::from_secs(5);

/// Intervalle de la sonde `/api/status` (06 §2 étape 4) : 5 s.
const PROBE_INTERVAL: Duration = Duration::from_secs(5);

/// Dossier des runs sur le runtime (07 §3).
pub(super) const RUNS_DIR: &str = "content/collabview/runs";

/// Taille lue de `status.json` : bien au-delà de `{pid, pgid, started_at}`
/// puis `{exit_code, ended_at}` (07 §3). Un fichier plus long est refusé
/// (jamais tronqué en silence).
const STATUS_JSON_MAX: u64 = 64 * 1024;

/// Contexte `tracing` d'une tâche faite pour un runtime (ENF-OBS-002) :
/// chaque entrée émise pendant la tâche, appels HTTP compris, porte
/// `runtime_id` (champ du span recopié dans la ligne JSON). Niveau
/// `ERROR` : le span reste actif quel que soit le niveau du journal, si
/// bien qu'aucune entrée émise n'en perd le `runtime_id`.
pub(super) fn runtime_span(id: &RuntimeId) -> tracing::Span {
    tracing::error_span!("runtime", runtime_id = id.as_str())
}

pub(super) async fn report(tx: &mpsc::Sender<Msg>, event: Internal) {
    if let Err(e) = tx.send(Msg::Internal(event)).await {
        // L'acteur s'est arrêté (arrêt de l'application) : le résultat ne
        // peut plus être appliqué ; la réconciliation suivante le
        // retrouvera chez Colab.
        tracing::warn!(op = "runtime_manager", event = ?e.0, "résultat d'une tâche non remis : acteur arrêté");
    }
}

/// Vrai si l'erreur du `POST` garantit qu'aucun runtime n'a été créé
/// (04 §4) ; sinon l'issue est inconnue.
fn definitely_not_created(e: &ColabError) -> bool {
    match e {
        // Refus explicites ; 429 : « nothing was created » (référence MCP,
        // 04 §4) ; jeton OAuth indisponible : la requête n'est pas partie.
        ColabError::FailedPrecondition { .. }
        | ColabError::Rejected { .. }
        | ColabError::PermissionDenied { .. }
        | ColabError::Unauthorized
        | ColabError::Auth(_)
        | ColabError::RateLimited => true,
        // Délai, 5xx ou réseau après relances, réponse illisible, 404 :
        // la requête a pu aboutir.
        ColabError::Timeout
        | ColabError::Unavailable { .. }
        | ColabError::ContractViolation { .. }
        | ColabError::NotFound => false,
    }
}

/// Création, ou reprise d'une opération connue (EXF-RTM-003 a), ou rejeu
/// du même `POST` (EXF-RTM-003 b).
pub(super) struct Creation {
    pub id: RuntimeId,
    pub req: CreateRuntime,
    pub resume: Option<OperationRef>,
    pub creation_timeout: Duration,
    /// Annulé avant le `POST` : aucun `POST` n'est envoyé.
    pub cancel: CancellationToken,
}

pub(super) async fn creation_flow(ports: PilotPorts, tx: mpsc::Sender<Msg>, c: Creation) {
    let id = c.id.clone();
    let resuming = c.resume.is_some();
    let op = if let Some(op) = c.resume {
        op
    } else {
        if c.cancel.is_cancelled() {
            report(&tx, Internal::CreationAborted { id }).await;
            return;
        }
        tracing::info!(
            op = "runtime_create",
            runtime_id = id.as_str(),
            request_id = %c.req.request_id,
            "POST de création"
        );
        match ports.colab.create_runtime(c.req.clone()).await {
            Ok(op) => {
                report(
                    &tx,
                    Internal::OperationKnown {
                        id: id.clone(),
                        op: op.clone(),
                    },
                )
                .await;
                op
            }
            Err(e) if definitely_not_created(&e) => {
                report(&tx, Internal::CreationRefused { id, error: e }).await;
                return;
            }
            Err(e) => {
                report(&tx, Internal::OutcomeUnknown { id, error: e }).await;
                return;
            }
        }
    };
    let deadline = Countdown::new(ports.clock.monotonic(), c.creation_timeout);
    loop {
        let remaining = deadline.remaining(ports.clock.monotonic());
        if remaining.is_zero() {
            report(&tx, Internal::CreationTimedOut { id }).await;
            return;
        }
        match ports
            .colab
            .wait_operation(&op, remaining.min(WAIT_SLICE))
            .await
        {
            Ok(OperationStatus::Pending) => {
                tokio::time::sleep(OPERATION_POLL_PAUSE).await;
            }
            Ok(OperationStatus::Succeeded(rt)) => {
                report(&tx, Internal::Started { id, remote: rt }).await;
                return;
            }
            Ok(OperationStatus::Failed(f)) if f.code == RPC_ALREADY_EXISTS => {
                // Succès idempotent : notre runtimeId existe (04 §4).
                tracing::info!(
                    op = "runtime_create",
                    runtime_id = id.as_str(),
                    "ALREADY_EXISTS : succès idempotent, relecture du runtime"
                );
                match ports.colab.get_runtime(&c.req.name).await {
                    Ok(rt) => report(&tx, Internal::Started { id, remote: rt }).await,
                    Err(e) => report(&tx, Internal::OutcomeUnknown { id, error: e }).await,
                }
                return;
            }
            Ok(OperationStatus::Failed(f)) => {
                let error = if f.code == RPC_FAILED_PRECONDITION {
                    ColabError::FailedPrecondition {
                        reason: f.reason,
                        message: f.message,
                    }
                } else {
                    ColabError::Rejected {
                        http_status: None,
                        rpc_code: Some(f.code),
                        status: None,
                        reason: f.reason,
                    }
                };
                report(&tx, Internal::CreationRefused { id, error }).await;
                return;
            }
            // Reprise d'une opération enregistrée que Colab ne connaît plus
            // (404) : l'acteur tranche selon la fenêtre (EXF-RTM-003).
            Err(ColabError::NotFound) if resuming => {
                report(&tx, Internal::OperationGone { id }).await;
                return;
            }
            Err(e) => {
                report(&tx, Internal::OutcomeUnknown { id, error: e }).await;
                return;
            }
        }
    }
}

/// Sonde de démarrage (06 §2 étape 4) : `/api/status` toutes les 5 s ;
/// `ready` sur un 200 ; un 500 n'arrête pas la sonde (ENF-RES-012) ; seul
/// le délai conclut (EXF-RTM-004).
pub(super) async fn probe_flow(
    ports: PilotPorts,
    tx: mpsc::Sender<Msg>,
    id: RuntimeId,
    conn: ConnectionInfo,
    startup_timeout: Duration,
    cancel: CancellationToken,
) {
    let deadline = Countdown::new(ports.clock.monotonic(), startup_timeout);
    let session = match ports.sessions.open(&conn) {
        Ok(s) => s,
        Err(e) => {
            report(&tx, Internal::StartupFailed { id, error: e }).await;
            return;
        }
    };
    loop {
        if cancel.is_cancelled() {
            return;
        }
        match session.status().await {
            Ok(()) => {
                report(&tx, Internal::Ready { id }).await;
                return;
            }
            Err(e) => {
                tracing::warn!(
                    op = "runtime_probe",
                    runtime_id = id.as_str(),
                    error = %e,
                    "Jupyter pas encore prêt : la sonde continue jusqu'au délai de démarrage"
                );
            }
        }
        if deadline.is_elapsed(ports.clock.monotonic()) {
            report(&tx, Internal::StartupTimedOut { id }).await;
            return;
        }
        if cancel
            .run_until_cancelled(tokio::time::sleep(PROBE_INTERVAL))
            .await
            .is_none()
        {
            return;
        }
    }
}

/// `delete_runtime(allowMissing=true)`.
pub(super) async fn delete_flow(ports: PilotPorts, tx: mpsc::Sender<Msg>, id: RuntimeId) {
    let name = RuntimeName::from_id(id.clone());
    let result = ports.colab.delete_runtime(&name).await;
    report(&tx, Internal::Deleted { id, result }).await;
}

/// `runtimes.list` de la réconciliation.
pub(super) async fn list_flow(
    ports: PilotPorts,
    tx: mpsc::Sender<Msg>,
    reply: tokio::sync::oneshot::Sender<
        Result<Vec<collabview_core::reconcile::Decision>, super::PilotError>,
    >,
) {
    let result = ports.colab.list_runtimes().await;
    report(&tx, Internal::Listed { result, reply }).await;
}

/// Lecture unique de `content/collabview/runs/*/status.json` d'un runtime
/// reclassé (EXF-RTM-010) : un run sans `exit_code` est un « run inconnu
/// en cours ». Un dossier de run sans `status.json` ne compte pas (aucun
/// run n'y « figure ») : **choix signalé**.
///
/// Les requêtes passent par le `RuntimeSupervisor` (02 §3) : 404 à corps
/// vide → rafraîchissement du jeton court puis un seul rejeu (EXF-COL-006).
/// L'issue de l'accès à Jupyter est rendue à l'acteur, qui en tire l'état
/// du runtime (ENF-RES-012, 03 §3.2).
pub(super) async fn scan_flow(
    ports: PilotPorts,
    tx: mpsc::Sender<Msg>,
    id: RuntimeId,
    remote: RemoteRuntime,
) {
    let runtime = RuntimeSupervisor::new(
        remote,
        Arc::clone(&ports.colab),
        Arc::clone(&ports.sessions),
        Arc::clone(&ports.clock),
        Arc::clone(&ports.skew),
    );
    let (result, jupyter) = scan(&runtime).await;
    report(
        &tx,
        Internal::RunScan {
            id,
            result,
            jupyter,
        },
    )
    .await;
}

/// Issue de l'accès à Jupyter : `Ok` si Jupyter a répondu à chaque requête
/// faite (un 404 HTML « fichier absent » est une réponse).
type JupyterAccess = Result<(), RuntimeAccessError>;

async fn scan(runtime: &RuntimeSupervisor) -> (UnknownRun, JupyterAccess) {
    let failed = |e: &dyn std::fmt::Display| UnknownRun::ScanFailed(e.to_string());
    let entries = match runtime.list_dir(&RemotePath(RUNS_DIR.to_owned())).await {
        Ok(entries) => entries,
        Err(RuntimeAccessError::Gateway(GatewayError::FileNotFound)) => {
            return (UnknownRun::None, Ok(()));
        }
        Err(e) => return (failed(&e), Err(e)),
    };
    for dir in entries
        .iter()
        .filter(|e| e.kind == RemoteEntryKind::Directory)
    {
        let path = RemotePath(format!("{}/status.json", dir.path.0.trim_end_matches('/')));
        let bytes = match runtime.read_range(&path, 0, STATUS_JSON_MAX).await {
            Ok(b) => b,
            Err(RuntimeAccessError::Gateway(GatewayError::FileNotFound)) => continue,
            Err(e) => return (failed(&e), Err(e)),
        };
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) >= STATUS_JSON_MAX {
            return (failed(&format!("{} : fichier trop long", path.0)), Ok(()));
        }
        match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(serde_json::Value::Object(map)) => {
                if !map.contains_key("exit_code") {
                    return (UnknownRun::Running, Ok(()));
                }
            }
            Ok(_) => return (failed(&format!("{} : objet JSON attendu", path.0)), Ok(())),
            Err(e) => return (failed(&format!("{} : {e}", path.0)), Ok(())),
        }
    }
    (UnknownRun::None, Ok(()))
}

/// Réveille la passe des garde-fous à la fin d'un compte à rebours.
pub(super) async fn wake_after(tx: mpsc::Sender<Msg>, after: Duration) {
    tokio::time::sleep(after).await;
    if tx.send(Msg::Tick { reply: None }).await.is_err() {
        tracing::debug!(op = "cost_guard", "réveil non remis : acteur arrêté");
    }
}
