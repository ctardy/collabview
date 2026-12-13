//! Doublures en mémoire du pilotage (jalon 3), sous la fonctionnalité
//! `test-fakes` (ENF-TST-004) :
//! - [`MemColab`] : port `ColabControl` en mémoire, pour
//!   `collabview-engine`, qui ne peut dépendre de l'adaptateur HTTP
//!   (ENF-ARC-003). Il reproduit les règles du contrat et des constats :
//!   idempotence par `requestId`, `ALREADY_EXISTS` (code 6) sur notre
//!   `runtimeId`, `NO_RUNTIMES` (`FAILED_PRECONDITION`, code 9),
//!   `delete` avec `allowMissing`, nouveau jeton à chaque `get`/`list`
//!   (CONNAISSANCES) ;
//! - [`MemSessions`] : port `RuntimeSessionFactory` (sonde `/api/status`
//!   programmable, fichiers du runtime), qui compte chaque requête Jupyter
//!   (EXF-RTM-022) ; au jalon 5 (lot A0), opérations de fichiers en
//!   mémoire et exécution de contrôle confiée à un
//!   [`crate::exec::ExecHandler`] (refusée sans gestionnaire) ;
//! - [`ScriptedConfirm`] : port `UserConfirm` simulé (ENF-SEC-008) ;
//! - [`MemPilotStore`] : ports `RuntimeRepo`, `PilotWriteRepo`, `GuardEventRepo` et
//!   `AppStateRepo` en mémoire (la vraie base est `collabview-store`, que
//!   `collabview-engine` ne peut connaître, ENF-ARC-003), avec écritures en
//!   échec programmables et journal des écritures daté par rapport aux
//!   appels du [`MemColab`] observé (preuve « écrit avant l'appel »).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use collabview_core::colab::{
    ColabError, ColabMessage, ConnectionInfo, CreateRuntime, OperationFailure, OperationRef,
    OperationStatus, RPC_ALREADY_EXISTS, RPC_FAILED_PRECONDITION, RemoteRuntime, RuntimeSpec,
    RuntimeSpecKey, Subscription, SubscriptionTier,
};
use collabview_core::confirm::{ConfirmError, ConfirmRequest};
use collabview_core::gateway::{
    Bytes, ControlReply, ControlSnippet, ControlStatus, DownloadSink, GatewayError, KernelId,
    ProgressSink, RemoteEntry, RemoteEntryKind, RemotePath, TRANSFER_CHUNK_BYTES, TransferProgress,
    UploadSource,
};
use collabview_core::ports::{ColabControl, RuntimeSession, RuntimeSessionFactory, UserConfirm};
use collabview_core::{RuntimeId, RuntimeName, SecretString};
use tokio::sync::watch;

use crate::exec::{
    ExecHandler, ExecOutcome, ExecRequest, PRE_SEND_ATTEMPTS, RuntimeFiles, SharedExecHandler,
};
use crate::fake::test_epoch;

/// Appel reçu par [`MemColab`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColabCall {
    /// `get_subscription`.
    Subscription,
    /// `list_runtime_specs`.
    Specs,
    /// `create_runtime` : identifiant et `requestId`.
    Create {
        /// `runtimeId`.
        id: String,
        /// `requestId`.
        request_id: u128,
    },
    /// `wait_operation`.
    Wait(String),
    /// `get_runtime`.
    Get(String),
    /// `list_runtimes`.
    List,
    /// `delete_runtime`.
    Delete(String),
}

/// Comportement programmé de la prochaine création (défaut : succès).
#[derive(Debug, Clone)]
pub enum CreateScript {
    /// Opération terminée avec succès après `pending_polls` réponses
    /// `done = false`.
    Succeed {
        /// Réponses `Pending` avant `done`.
        pending_polls: u32,
    },
    /// Opération terminée en `FAILED_PRECONDITION` (code 9) avec cette
    /// raison (ex. `NO_RUNTIMES`) ; rien n'est créé.
    Refuse {
        /// `ErrorInfo.reason`.
        reason: String,
    },
    /// Le `POST` lui-même échoue ; rien n'est créé.
    RejectPost(ColabError),
    /// Le runtime est créé, mais la réponse du `POST` est perdue
    /// (`Timeout` rendu à l'appelant).
    LoseResponse,
    /// Le `POST` réussit, mais l'opération ne se termine jamais.
    NeverDone,
}

#[derive(Debug, Clone)]
struct Op {
    runtime: RuntimeName,
    key: RuntimeSpecKey,
    pending_polls: u32,
    outcome: OpOutcome,
}

#[derive(Debug, Clone)]
enum OpOutcome {
    Success,
    Failed(i32, Option<String>),
    Never,
}

#[derive(Debug, Default)]
struct State {
    runtimes: BTreeMap<String, RuntimeSpecKey>,
    ops: BTreeMap<String, Op>,
    by_request: HashMap<u128, String>,
    calls: Vec<ColabCall>,
    create_script: VecDeque<CreateScript>,
    list_errors: VecDeque<ColabError>,
    delete_errors: VecDeque<ColabError>,
    wait_errors: VecDeque<ColabError>,
    get_errors: VecDeque<ColabError>,
    specs: Vec<RuntimeSpec>,
    next_op: u64,
    next_token: u64,
    delete_hang: Option<Duration>,
    creates_reached: usize,
}

/// Port `ColabControl` en mémoire. Les clones partagent le même état.
#[derive(Debug, Clone, Default)]
pub struct MemColab {
    state: Arc<Mutex<State>>,
    wait_gate: Arc<Mutex<Option<watch::Sender<bool>>>>,
    delete_gate: Arc<Mutex<Option<watch::Sender<bool>>>>,
    create_gate: Arc<Mutex<Option<watch::Sender<bool>>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MemColab {
    /// Faux Colab vide, types `specs` (éligibilité comprise).
    #[must_use]
    pub fn new(specs: Vec<RuntimeSpec>) -> Self {
        let me = Self::default();
        lock(&me.state).specs = specs;
        me
    }

    /// Programme les prochaines créations, dans l'ordre.
    pub fn script_create(&self, script: CreateScript) {
        lock(&self.state).create_script.push_back(script);
    }

    /// Prochain `list_runtimes` en erreur.
    pub fn fail_next_list(&self, e: ColabError) {
        lock(&self.state).list_errors.push_back(e);
    }

    /// Prochain `delete_runtime` en erreur.
    pub fn fail_next_delete(&self, e: ColabError) {
        lock(&self.state).delete_errors.push_back(e);
    }

    /// Prochain `wait_operation` en erreur.
    pub fn fail_next_wait(&self, e: ColabError) {
        lock(&self.state).wait_errors.push_back(e);
    }

    /// Prochain `get_runtime` en erreur.
    pub fn fail_next_get(&self, e: ColabError) {
        lock(&self.state).get_errors.push_back(e);
    }

    /// Chaque `delete_runtime` attend `d` avant de répondre (Colab qui ne
    /// répond pas, ENF-CNC-003).
    pub fn hang_deletes(&self, d: Duration) {
        lock(&self.state).delete_hang = Some(d);
    }

    /// Retient chaque `wait_operation` jusqu'à [`MemColab::release_waits`].
    pub fn hold_waits(&self) {
        *lock(&self.wait_gate) = Some(watch::channel(false).0);
    }

    /// Relâche les `wait_operation` retenus (et les suivants).
    pub fn release_waits(&self) {
        if let Some(n) = lock(&self.wait_gate).take() {
            n.send_replace(true);
        }
    }

    /// Point d'arrêt juste avant le `POST` : chaque `create_runtime` attend,
    /// **avant** d'être enregistré, jusqu'à [`MemColab::release_creates`].
    pub fn hold_creates(&self) {
        *lock(&self.create_gate) = Some(watch::channel(false).0);
    }

    /// Relâche les `create_runtime` retenus.
    pub fn release_creates(&self) {
        if let Some(n) = lock(&self.create_gate).take() {
            n.send_replace(true);
        }
    }

    /// `create_runtime` arrivés au point d'arrêt (retenus ou passés).
    #[must_use]
    pub fn creates_reached(&self) -> usize {
        lock(&self.state).creates_reached
    }

    /// Retient chaque `delete_runtime` jusqu'à [`MemColab::release_deletes`].
    pub fn hold_deletes(&self) {
        *lock(&self.delete_gate) = Some(watch::channel(false).0);
    }

    /// Relâche les `delete_runtime` retenus.
    pub fn release_deletes(&self) {
        if let Some(n) = lock(&self.delete_gate).take() {
            n.send_replace(true);
        }
    }

    /// Runtime présent chez Colab (créé ailleurs : notebook, autre
    /// installation, ou par cette installation avant une perte de base).
    pub fn add_runtime(&self, id: &str, key: RuntimeSpecKey) {
        lock(&self.state).runtimes.insert(id.to_owned(), key);
    }

    /// Runtime tué par Colab (disparaît de la liste, ENF-RES-003).
    pub fn kill_runtime(&self, id: &str) {
        lock(&self.state).runtimes.remove(id);
    }

    /// Création déjà envoyée par un processus précédent (plantage avant
    /// l'enregistrement de `operation_name`, EXF-RTM-003 b) : l'opération
    /// existe pour ce `requestId` ; le runtime n'est visible qu'une fois
    /// l'opération lue terminée. Rend le nom de l'opération.
    pub fn preexisting_creation(&self, id: &str, key: RuntimeSpecKey, request_id: u128) -> String {
        let mut s = lock(&self.state);
        s.next_op += 1;
        let op = format!("operations/pre-{}", s.next_op);
        let runtime = RuntimeName::from_id(
            RuntimeId::parse(id).unwrap_or_else(|e| panic!("identifiant de test invalide : {e}")),
        );
        s.ops.insert(
            op.clone(),
            Op {
                runtime,
                key,
                pending_polls: 0,
                outcome: OpOutcome::Success,
            },
        );
        s.by_request.insert(request_id, op.clone());
        op
    }

    /// Appels reçus.
    #[must_use]
    pub fn calls(&self) -> Vec<ColabCall> {
        lock(&self.state).calls.clone()
    }

    /// Nombre d'appels `create_runtime`.
    #[must_use]
    pub fn create_calls(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| matches!(c, ColabCall::Create { .. }))
            .count()
    }

    /// Identifiants passés à `delete_runtime`, dans l'ordre.
    #[must_use]
    pub fn delete_calls(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                ColabCall::Delete(id) => Some(id),
                _ => None,
            })
            .collect()
    }

    /// Nombre d'appels `list_runtimes`.
    #[must_use]
    pub fn list_calls(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| matches!(c, ColabCall::List))
            .count()
    }

    /// Runtimes présents chez Colab.
    #[must_use]
    pub fn runtime_ids(&self) -> Vec<String> {
        lock(&self.state).runtimes.keys().cloned().collect()
    }

    fn remote(s: &mut State, id: &str, key: &RuntimeSpecKey) -> RemoteRuntime {
        s.next_token += 1;
        let name = RuntimeName::from_id(
            RuntimeId::parse(id).unwrap_or_else(|e| panic!("identifiant de test invalide : {e}")),
        );
        RemoteRuntime {
            name,
            spec: key.clone(),
            version: None,
            connection: ConnectionInfo {
                url: SecretString::new(format!("https://{id}.fake.colab.dev")),
                // Nouveau jeton à chaque lecture (CONNAISSANCES).
                token: SecretString::new(format!("proxy-token-{}", s.next_token)),
                expire_time: test_epoch() + Duration::from_secs(3600),
            },
        }
    }
}

#[async_trait]
impl ColabControl for MemColab {
    async fn get_subscription(&self) -> Result<Subscription, ColabError> {
        lock(&self.state).calls.push(ColabCall::Subscription);
        Ok(Subscription {
            name: "subscription".to_owned(),
            tier: SubscriptionTier::Pro,
        })
    }

    async fn list_runtime_specs(&self) -> Result<Vec<RuntimeSpec>, ColabError> {
        let mut s = lock(&self.state);
        s.calls.push(ColabCall::Specs);
        Ok(s.specs.clone())
    }

    async fn create_runtime(&self, req: CreateRuntime) -> Result<OperationRef, ColabError> {
        lock(&self.state).creates_reached += 1;
        let gate = lock(&self.create_gate)
            .as_ref()
            .map(watch::Sender::subscribe);
        if let Some(mut g) = gate {
            // Gate relâchée (émetteur abandonné) : on continue.
            if g.wait_for(|open| *open).await.is_err() {}
        }
        let mut s = lock(&self.state);
        let id = req.name.id().as_str().to_owned();
        let request_id = req.request_id.as_u128();
        s.calls.push(ColabCall::Create {
            id: id.clone(),
            request_id,
        });
        // Idempotence par requestId (04 §2) : même opération.
        if let Some(op) = s.by_request.get(&request_id) {
            return Ok(OperationRef { name: op.clone() });
        }
        s.next_op += 1;
        let op_name = format!("operations/{}", s.next_op);
        // runtimeId déjà existant : ALREADY_EXISTS (04 §2).
        if s.runtimes.contains_key(&id) {
            s.ops.insert(
                op_name.clone(),
                Op {
                    runtime: req.name.clone(),
                    key: req.spec.clone(),
                    pending_polls: 0,
                    outcome: OpOutcome::Failed(RPC_ALREADY_EXISTS, None),
                },
            );
            s.by_request.insert(request_id, op_name.clone());
            return Ok(OperationRef { name: op_name });
        }
        let script = s
            .create_script
            .pop_front()
            .unwrap_or(CreateScript::Succeed { pending_polls: 0 });
        let (pending_polls, outcome, lose) = match script {
            CreateScript::Succeed { pending_polls } => (pending_polls, OpOutcome::Success, false),
            CreateScript::Refuse { reason } => (
                0,
                OpOutcome::Failed(RPC_FAILED_PRECONDITION, Some(reason)),
                false,
            ),
            CreateScript::RejectPost(e) => return Err(e),
            CreateScript::LoseResponse => (0, OpOutcome::Success, true),
            CreateScript::NeverDone => (0, OpOutcome::Never, false),
        };
        if lose {
            s.runtimes.insert(id, req.spec.clone());
        }
        s.ops.insert(
            op_name.clone(),
            Op {
                runtime: req.name.clone(),
                key: req.spec.clone(),
                pending_polls,
                outcome,
            },
        );
        s.by_request.insert(request_id, op_name.clone());
        if lose {
            return Err(ColabError::Timeout);
        }
        Ok(OperationRef { name: op_name })
    }

    async fn wait_operation(
        &self,
        op: &OperationRef,
        _max: Duration,
    ) -> Result<OperationStatus, ColabError> {
        lock(&self.state)
            .calls
            .push(ColabCall::Wait(op.name.clone()));
        let gate = lock(&self.wait_gate).as_ref().map(watch::Sender::subscribe);
        if let Some(mut g) = gate {
            // Gate relâchée (émetteur abandonné) : on continue.
            if g.wait_for(|open| *open).await.is_err() {}
        }
        let mut s = lock(&self.state);
        if let Some(e) = s.wait_errors.pop_front() {
            return Err(e);
        }
        let Some(o) = s.ops.get_mut(&op.name) else {
            return Err(ColabError::NotFound);
        };
        if o.pending_polls > 0 {
            o.pending_polls -= 1;
            return Ok(OperationStatus::Pending);
        }
        let o = o.clone();
        match o.outcome {
            OpOutcome::Never => Ok(OperationStatus::Pending),
            OpOutcome::Failed(code, reason) => Ok(OperationStatus::Failed(OperationFailure {
                code,
                reason,
                message: Some(ColabMessage::new(
                    "CreateAssignment: assign quota exhausted (gaiaID=123456789 variant=DEFAULT): no backends available".to_owned(),
                )),
            })),
            OpOutcome::Success => {
                let id = o.runtime.id().as_str().to_owned();
                s.runtimes.insert(id.clone(), o.key.clone());
                Ok(OperationStatus::Succeeded(Self::remote(&mut s, &id, &o.key)))
            }
        }
    }

    async fn get_runtime(&self, name: &RuntimeName) -> Result<RemoteRuntime, ColabError> {
        let mut s = lock(&self.state);
        let id = name.id().as_str().to_owned();
        s.calls.push(ColabCall::Get(id.clone()));
        if let Some(e) = s.get_errors.pop_front() {
            return Err(e);
        }
        let Some(key) = s.runtimes.get(&id).cloned() else {
            return Err(ColabError::NotFound);
        };
        Ok(Self::remote(&mut s, &id, &key))
    }

    async fn list_runtimes(&self) -> Result<Vec<RemoteRuntime>, ColabError> {
        let mut s = lock(&self.state);
        s.calls.push(ColabCall::List);
        if let Some(e) = s.list_errors.pop_front() {
            return Err(e);
        }
        let all: Vec<(String, RuntimeSpecKey)> = s
            .runtimes
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Ok(all
            .iter()
            .map(|(id, key)| Self::remote(&mut s, id, key))
            .collect())
    }

    async fn delete_runtime(&self, name: &RuntimeName) -> Result<(), ColabError> {
        let id = name.id().as_str().to_owned();
        let hang = {
            let mut s = lock(&self.state);
            s.calls.push(ColabCall::Delete(id.clone()));
            s.delete_hang
        };
        let gate = lock(&self.delete_gate)
            .as_ref()
            .map(watch::Sender::subscribe);
        if let Some(mut g) = gate {
            // Gate relâchée (émetteur abandonné) : on continue.
            if g.wait_for(|open| *open).await.is_err() {}
        }
        if let Some(d) = hang {
            tokio::time::sleep(d).await;
        }
        let mut s = lock(&self.state);
        if let Some(e) = s.delete_errors.pop_front() {
            return Err(e);
        }
        // allowMissing=true : absent n'est pas une erreur.
        s.runtimes.remove(&id);
        Ok(())
    }
}

/// Réponse programmée de la sonde `/api/status`.
pub type StatusAnswer = Result<(), GatewayError>;

#[derive(Debug, Default)]
struct SessionsState {
    status: HashMap<String, VecDeque<StatusAnswer>>,
    status_default: HashMap<String, StatusAnswer>,
    files: HashMap<String, BTreeMap<String, Vec<u8>>>,
    opened: Vec<String>,
    exec_handler: Option<SharedExecHandler>,
    next_kernel: u64,
}

/// Fichiers d'un runtime en mémoire, vus par un [`ExecHandler`].
struct MemFiles<'a>(&'a mut BTreeMap<String, Vec<u8>>);

impl RuntimeFiles for MemFiles<'_> {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.0.get(path).cloned()
    }
    fn write(&mut self, path: &str, content: &[u8]) {
        self.0.insert(path.to_owned(), content.to_vec());
    }
    fn remove(&mut self, path: &str) -> bool {
        self.0.remove(path).is_some()
    }
}

/// Port `RuntimeSessionFactory` en mémoire : une session par
/// `connectionInfo`, rattachée au runtime par l'hôte de l'URL de
/// [`MemColab`]. Chaque requête Jupyter est comptée.
#[derive(Debug, Clone, Default)]
pub struct MemSessions {
    state: Arc<Mutex<SessionsState>>,
    requests: Arc<AtomicUsize>,
}

impl MemSessions {
    /// Fabrique vide ; `/api/status` répond 200 par défaut.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Réponses successives de `/api/status` pour `runtime` ; ensuite,
    /// la réponse par défaut.
    pub fn script_status(&self, runtime: &str, answers: Vec<StatusAnswer>) {
        lock(&self.state)
            .status
            .insert(runtime.to_owned(), answers.into());
    }

    /// Réponse par défaut de `/api/status` pour `runtime`.
    pub fn status_default(&self, runtime: &str, answer: StatusAnswer) {
        lock(&self.state)
            .status_default
            .insert(runtime.to_owned(), answer);
    }

    /// Fichier présent sur le runtime (chemin relatif à la racine).
    pub fn put_file(&self, runtime: &str, path: &str, content: &[u8]) {
        lock(&self.state)
            .files
            .entry(runtime.to_owned())
            .or_default()
            .insert(path.to_owned(), content.to_vec());
    }

    /// Branche l'exécution simulée des extraits de contrôle (jalon 5,
    /// lot A0) ; sans gestionnaire, `exec_control` rend
    /// [`GatewayError::NotImplemented`].
    pub fn set_exec_handler(&self, handler: Arc<dyn ExecHandler>) {
        lock(&self.state).exec_handler = Some(SharedExecHandler(handler));
    }

    /// Contenu d'un fichier du runtime, s'il existe.
    #[must_use]
    pub fn file(&self, runtime: &str, path: &str) -> Option<Vec<u8>> {
        lock(&self.state)
            .files
            .get(runtime)
            .and_then(|f| f.get(path).cloned())
    }

    /// Requêtes Jupyter reçues, toutes sessions confondues.
    #[must_use]
    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    /// Runtimes dont une session a été ouverte, dans l'ordre.
    #[must_use]
    pub fn opened(&self) -> Vec<String> {
        lock(&self.state).opened.clone()
    }
}

impl RuntimeSessionFactory for MemSessions {
    fn open(&self, conn: &ConnectionInfo) -> Result<Arc<dyn RuntimeSession>, GatewayError> {
        let url = conn.url.expose_secret();
        let runtime = url
            .strip_prefix("https://")
            .and_then(|h| h.strip_suffix(".fake.colab.dev"))
            .ok_or_else(|| GatewayError::ContractViolation {
                detail: "URL hors du faux Colab".to_owned(),
            })?
            .to_owned();
        lock(&self.state).opened.push(runtime.clone());
        Ok(Arc::new(MemSession {
            runtime,
            sessions: self.clone(),
        }))
    }
}

struct MemSession {
    runtime: String,
    sessions: MemSessions,
}

#[async_trait]
impl RuntimeSession for MemSession {
    async fn list_dir(&self, path: &RemotePath) -> Result<Vec<RemoteEntry>, GatewayError> {
        self.sessions.requests.fetch_add(1, Ordering::SeqCst);
        let s = lock(&self.sessions.state);
        let prefix = format!("{}/", path.0.trim_end_matches('/'));
        let Some(files) = s.files.get(&self.runtime) else {
            return Err(GatewayError::FileNotFound);
        };
        let mut seen = BTreeMap::new();
        for (p, content) in files {
            if let Some(rest) = p.strip_prefix(&prefix) {
                match rest.split_once('/') {
                    Some((dir, _)) => {
                        seen.insert(format!("{prefix}{dir}"), (RemoteEntryKind::Directory, None));
                    }
                    None => {
                        seen.insert(
                            p.clone(),
                            (RemoteEntryKind::File, u64::try_from(content.len()).ok()),
                        );
                    }
                }
            }
        }
        if seen.is_empty() {
            return Err(GatewayError::FileNotFound);
        }
        Ok(seen
            .into_iter()
            .map(|(p, (kind, size))| RemoteEntry {
                path: RemotePath(p),
                kind,
                size,
            })
            .collect())
    }

    async fn read_range(
        &self,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Bytes, GatewayError> {
        self.sessions.requests.fetch_add(1, Ordering::SeqCst);
        let s = lock(&self.sessions.state);
        let content = s
            .files
            .get(&self.runtime)
            .and_then(|f| f.get(&path.0))
            .ok_or(GatewayError::FileNotFound)?;
        let start = usize::try_from(from)
            .unwrap_or(usize::MAX)
            .min(content.len());
        let end = start
            .saturating_add(usize::try_from(max).unwrap_or(usize::MAX))
            .min(content.len());
        Ok(content[start..end].to_vec())
    }

    async fn status(&self) -> Result<(), GatewayError> {
        self.sessions.requests.fetch_add(1, Ordering::SeqCst);
        let mut s = lock(&self.sessions.state);
        if let Some(a) = s
            .status
            .get_mut(&self.runtime)
            .and_then(VecDeque::pop_front)
        {
            return a;
        }
        s.status_default
            .get(&self.runtime)
            .cloned()
            .unwrap_or(Ok(()))
    }

    async fn make_dir(&self, _path: &RemotePath) -> Result<(), GatewayError> {
        // Les dossiers ne sont pas modélisés : un fichier crée ses parents.
        self.sessions.requests.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn upload(
        &self,
        path: &RemotePath,
        mut src: Box<dyn UploadSource>,
        progress: ProgressSink,
    ) -> Result<(), GatewayError> {
        self.sessions.requests.fetch_add(1, Ordering::SeqCst);
        let total = src.size();
        let mut data = Vec::new();
        loop {
            let chunk = src.next_chunk(TRANSFER_CHUNK_BYTES).await?;
            if chunk.is_empty() {
                break;
            }
            data.extend_from_slice(&chunk);
        }
        let sent = u64::try_from(data.len()).unwrap_or(u64::MAX);
        if sent != total {
            return Err(GatewayError::LocalTransfer {
                detail: format!("source de {sent} octets pour {total} annoncés"),
            });
        }
        lock(&self.sessions.state)
            .files
            .entry(self.runtime.clone())
            .or_default()
            .insert(path.0.clone(), data);
        progress(TransferProgress {
            transferred: sent,
            total,
            bytes_per_second: 0.0,
        });
        Ok(())
    }

    async fn download_range(
        &self,
        path: &RemotePath,
        from: u64,
        len: u64,
        sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, GatewayError> {
        let data = self.read_range(path, from, len).await?;
        sink.write(&data).await?;
        Ok(u64::try_from(data.len()).unwrap_or(u64::MAX))
    }

    async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError> {
        self.sessions.requests.fetch_add(1, Ordering::SeqCst);
        let mut s = lock(&self.sessions.state);
        let files = s.files.entry(self.runtime.clone()).or_default();
        let prefix = format!("{}/", path.0.trim_end_matches('/'));
        let before = files.len();
        files.retain(|p, _| p != &path.0 && !p.starts_with(&prefix));
        if files.len() == before {
            return Err(GatewayError::FileNotFound);
        }
        Ok(())
    }

    async fn create_kernel(&self) -> Result<KernelId, GatewayError> {
        self.sessions.requests.fetch_add(1, Ordering::SeqCst);
        let mut s = lock(&self.sessions.state);
        s.next_kernel += 1;
        Ok(KernelId(format!("kernel-{}", s.next_kernel)))
    }

    async fn exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        _timeout: Duration,
    ) -> Result<ControlReply, GatewayError> {
        self.sessions.requests.fetch_add(1, Ordering::SeqCst);
        let mut s = lock(&self.sessions.state);
        let Some(handler) = s.exec_handler.clone() else {
            return Err(GatewayError::NotImplemented {
                operation: "exec_control",
            });
        };
        let files = s.files.entry(self.runtime.clone()).or_default();
        let req = ExecRequest {
            runtime_id: &self.runtime,
            kernel_id: &kernel.0,
            code: &code.0,
        };
        // Coupure avant l'envoi : réessai borné, comme la passerelle réelle
        // (D5) ; borne épuisée → `Unreachable` sans statut HTTP.
        for _ in 0..PRE_SEND_ATTEMPTS {
            return match handler.0.execute(&req, &mut MemFiles(files)) {
                ExecOutcome::Replied { output }
                | ExecOutcome::RepliedOutputAfterReply { output } => Ok(ControlReply {
                    output,
                    status: ControlStatus::Ok,
                }),
                ExecOutcome::Raised { ename, evalue } => Ok(ControlReply {
                    output: String::new(),
                    status: ControlStatus::Error { ename, evalue },
                }),
                ExecOutcome::LostAfterSend | ExecOutcome::Hung => Err(GatewayError::OutcomeUnknown),
                ExecOutcome::KernelNotFound => Err(GatewayError::KernelNotFound),
                ExecOutcome::LostBeforeSend => continue,
            };
        }
        Err(GatewayError::Unreachable { http_status: None })
    }
}

/// Port `UserConfirm` simulé : réponses programmées dans l'ordre (la
/// dernière est répétée), demandes enregistrées.
#[derive(Debug, Clone)]
pub struct ScriptedConfirm {
    by_key: Arc<Mutex<HashMap<String, bool>>>,
    answers: Arc<Mutex<VecDeque<bool>>>,
    last: Arc<Mutex<bool>>,
    asked: Arc<Mutex<Vec<ConfirmRequest>>>,
    gate: Arc<Mutex<Option<watch::Sender<bool>>>>,
}

impl ScriptedConfirm {
    /// Répond toujours `answer`.
    #[must_use]
    pub fn always(answer: bool) -> Self {
        Self {
            by_key: Arc::new(Mutex::new(HashMap::new())),
            answers: Arc::new(Mutex::new(VecDeque::new())),
            last: Arc::new(Mutex::new(answer)),
            asked: Arc::new(Mutex::new(Vec::new())),
            gate: Arc::new(Mutex::new(None)),
        }
    }

    /// Réponse fixe pour une clé de message (prioritaire sur les réponses
    /// programmées, qui ne sont pas consommées pour cette clé).
    pub fn answer_for(&self, message_key: &str, answer: bool) {
        lock(&self.by_key).insert(message_key.to_owned(), answer);
    }

    /// Ajoute une réponse programmée.
    pub fn then(&self, answer: bool) {
        lock(&self.answers).push_back(answer);
    }

    /// Retient les réponses jusqu'à [`ScriptedConfirm::release`].
    pub fn hold(&self) {
        *lock(&self.gate) = Some(watch::channel(false).0);
    }

    /// Relâche les réponses retenues.
    pub fn release(&self) {
        if let Some(n) = lock(&self.gate).take() {
            n.send_replace(true);
        }
    }

    /// Demandes reçues.
    #[must_use]
    pub fn asked(&self) -> Vec<ConfirmRequest> {
        lock(&self.asked).clone()
    }
}

#[async_trait]
impl UserConfirm for ScriptedConfirm {
    async fn confirm(&self, req: ConfirmRequest) -> Result<bool, ConfirmError> {
        let fixed = lock(&self.by_key).get(&req.message_key).copied();
        lock(&self.asked).push(req);
        let gate = lock(&self.gate).as_ref().map(watch::Sender::subscribe);
        if let Some(mut g) = gate {
            // Gate relâchée (émetteur abandonné) : on continue.
            if g.wait_for(|open| *open).await.is_err() {}
        }
        if let Some(answer) = fixed {
            return Ok(answer);
        }
        let next = lock(&self.answers).pop_front();
        Ok(next.unwrap_or(*lock(&self.last)))
    }
}

/// Écriture reçue par [`MemPilotStore`].
#[derive(Debug, Clone, PartialEq)]
pub enum StoreWrite {
    /// `RuntimeRepo::insert` ou `save` : ligne écrite.
    Runtime(collabview_core::repo::RuntimeRecord),
    /// `GuardEventRepo::record`.
    Event(collabview_core::guard::GuardEvent),
    /// `AppStateRepo::set_closed_at`.
    ClosedAt(collabview_core::clock::UtcDateTime),
}

#[derive(Debug, Default)]
struct StoreState {
    runtimes: BTreeMap<String, collabview_core::repo::RuntimeRecord>,
    events: Vec<collabview_core::guard::GuardEvent>,
    closed_at: Option<collabview_core::clock::UtcDateTime>,
    /// Écritures validées, avec le nombre d'appels Colab reçus avant elles.
    writes: Vec<(StoreWrite, usize)>,
    fail_writes: Option<collabview_core::repo::StoreError>,
    failed_writes: usize,
    write_delay: Option<Duration>,
}

/// Ports de dépôt du pilotage en mémoire. Les clones partagent le même
/// état : un nouveau pilotage démarré sur le même `MemPilotStore` simule
/// un redémarrage sur la même base.
#[derive(Debug, Clone, Default)]
pub struct MemPilotStore {
    state: Arc<Mutex<StoreState>>,
    colab: Arc<Mutex<Option<MemColab>>>,
}

impl MemPilotStore {
    /// Base vide.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Date chaque écriture par le nombre d'appels reçus par `colab`.
    pub fn observe(&self, colab: &MemColab) {
        *lock(&self.colab) = Some(colab.clone());
    }

    /// Toute écriture suivante échoue avec `error` (`None` : rétablit).
    pub fn fail_writes(&self, error: Option<collabview_core::repo::StoreError>) {
        lock(&self.state).fail_writes = error;
    }

    /// Chaque écriture attend `d` avant d'être validée (base lente) : une
    /// action lancée sans attendre l'écriture la devance alors.
    pub fn slow_writes(&self, d: Option<Duration>) {
        lock(&self.state).write_delay = d;
    }

    async fn pause(&self) {
        let d = lock(&self.state).write_delay;
        if let Some(d) = d {
            tokio::time::sleep(d).await;
        }
    }

    /// Écritures refusées depuis la création.
    #[must_use]
    pub fn failed_writes(&self) -> usize {
        lock(&self.state).failed_writes
    }

    /// Écritures validées, chacune avec le nombre d'appels Colab reçus
    /// avant elle.
    #[must_use]
    pub fn writes(&self) -> Vec<(StoreWrite, usize)> {
        lock(&self.state).writes.clone()
    }

    /// Ligne enregistrée.
    #[must_use]
    pub fn runtime(&self, id: &str) -> Option<collabview_core::repo::RuntimeRecord> {
        lock(&self.state).runtimes.get(id).cloned()
    }

    /// Événements enregistrés, dans l'ordre.
    #[must_use]
    pub fn events(&self) -> Vec<collabview_core::guard::GuardEvent> {
        lock(&self.state).events.clone()
    }

    /// Heure de fermeture enregistrée.
    #[must_use]
    pub fn closed_at(&self) -> Option<collabview_core::clock::UtcDateTime> {
        lock(&self.state).closed_at
    }

    /// Pose une ligne (base remplie avant le démarrage).
    pub fn put_runtime(&self, record: collabview_core::repo::RuntimeRecord) {
        lock(&self.state)
            .runtimes
            .insert(record.id.as_str().to_owned(), record);
    }

    /// Pose l'heure de fermeture (base remplie avant le démarrage).
    pub fn put_closed_at(&self, at: Option<collabview_core::clock::UtcDateTime>) {
        lock(&self.state).closed_at = at;
    }

    fn write(&self, w: StoreWrite) -> Result<(), collabview_core::repo::StoreError> {
        let calls = lock(&self.colab).as_ref().map_or(0, |c| c.calls().len());
        let mut s = lock(&self.state);
        if let Some(e) = s.fail_writes.clone() {
            s.failed_writes += 1;
            return Err(e);
        }
        match &w {
            StoreWrite::Runtime(r) => {
                s.runtimes.insert(r.id.as_str().to_owned(), r.clone());
            }
            StoreWrite::Event(e) => s.events.push(e.clone()),
            StoreWrite::ClosedAt(at) => s.closed_at = Some(*at),
        }
        s.writes.push((w, calls));
        Ok(())
    }
}

#[async_trait]
impl collabview_core::repo::RuntimeRepo for MemPilotStore {
    async fn insert(
        &self,
        record: collabview_core::repo::RuntimeRecord,
    ) -> Result<(), collabview_core::repo::StoreError> {
        self.pause().await;
        if lock(&self.state).runtimes.contains_key(record.id.as_str()) {
            return Err(collabview_core::repo::StoreError::Constraint {
                detail: format!("runtime_session.id déjà présent : {}", record.id.as_str()),
            });
        }
        self.write(StoreWrite::Runtime(record))
    }

    async fn save(
        &self,
        record: collabview_core::repo::RuntimeRecord,
    ) -> Result<(), collabview_core::repo::StoreError> {
        self.pause().await;
        self.write(StoreWrite::Runtime(record))
    }

    async fn get(
        &self,
        id: &RuntimeId,
    ) -> Result<collabview_core::repo::RuntimeRecord, collabview_core::repo::StoreError> {
        self.runtime(id.as_str())
            .ok_or_else(|| collabview_core::repo::StoreError::NotFound {
                entity: "runtime_session",
                id: id.as_str().to_owned(),
            })
    }

    async fn list_for_pilot(
        &self,
        since: collabview_core::clock::UtcDateTime,
    ) -> Result<Vec<collabview_core::repo::RuntimeRecord>, collabview_core::repo::StoreError> {
        use collabview_core::state::RuntimeState;
        Ok(lock(&self.state)
            .runtimes
            .values()
            .filter(|r| {
                !matches!(
                    r.state,
                    RuntimeState::Stopped | RuntimeState::Lost | RuntimeState::Failed
                ) || r.stopped_at.is_some_and(|t| t >= since)
                    || r.requested_at.is_some_and(|t| t >= since)
            })
            .cloned()
            .collect())
    }
}

#[async_trait]
impl collabview_core::repo::PilotWriteRepo for MemPilotStore {
    /// Tout ou rien, comme la transaction de la vraie base : un échec
    /// n'écrit rien (une seule écriture refusée comptée).
    async fn commit_batch(
        &self,
        batch: collabview_core::repo::PilotWrite,
    ) -> Result<(), collabview_core::repo::StoreError> {
        self.pause().await;
        let calls = lock(&self.colab).as_ref().map_or(0, |c| c.calls().len());
        let mut s = lock(&self.state);
        if let Some(e) = s.fail_writes.clone() {
            s.failed_writes += 1;
            return Err(e);
        }
        for r in batch.runtimes {
            s.runtimes.insert(r.id.as_str().to_owned(), r.clone());
            s.writes.push((StoreWrite::Runtime(r), calls));
        }
        for e in batch.events {
            s.events.push(e.clone());
            s.writes.push((StoreWrite::Event(e), calls));
        }
        Ok(())
    }
}

#[async_trait]
impl collabview_core::repo::GuardEventRepo for MemPilotStore {
    async fn record(
        &self,
        event: collabview_core::guard::GuardEvent,
    ) -> Result<(), collabview_core::repo::StoreError> {
        self.pause().await;
        self.write(StoreWrite::Event(event))
    }

    async fn recent(
        &self,
        limit: u32,
    ) -> Result<Vec<collabview_core::guard::GuardEvent>, collabview_core::repo::StoreError> {
        let s = lock(&self.state);
        let n = usize::try_from(limit).unwrap_or(usize::MAX);
        let skip = s.events.len().saturating_sub(n);
        Ok(s.events[skip..].to_vec())
    }
}

#[async_trait]
impl collabview_core::repo::AppStateRepo for MemPilotStore {
    async fn set_closed_at(
        &self,
        at: collabview_core::clock::UtcDateTime,
    ) -> Result<(), collabview_core::repo::StoreError> {
        self.pause().await;
        self.write(StoreWrite::ClosedAt(at))
    }

    async fn take_closed_at(
        &self,
    ) -> Result<Option<collabview_core::clock::UtcDateTime>, collabview_core::repo::StoreError>
    {
        let mut s = lock(&self.state);
        if let Some(e) = s.fail_writes.clone() {
            s.failed_writes += 1;
            return Err(e);
        }
        Ok(s.closed_at.take())
    }

    async fn read_closed_at(
        &self,
    ) -> Result<Option<collabview_core::clock::UtcDateTime>, collabview_core::repo::StoreError>
    {
        Ok(lock(&self.state).closed_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issues successives ; ensuite, coupure avant l'envoi.
    struct Seq(Mutex<VecDeque<ExecOutcome>>);

    impl ExecHandler for Seq {
        fn execute(&self, _req: &ExecRequest<'_>, _files: &mut dyn RuntimeFiles) -> ExecOutcome {
            lock(&self.0)
                .pop_front()
                .unwrap_or(ExecOutcome::LostBeforeSend)
        }
    }

    fn session(outcomes: Vec<ExecOutcome>) -> Arc<dyn RuntimeSession> {
        let s = MemSessions::new();
        s.set_exec_handler(Arc::new(Seq(Mutex::new(outcomes.into()))));
        let conn = ConnectionInfo {
            url: SecretString::new("https://rt1.fake.colab.dev".to_owned()),
            token: SecretString::new("t".to_owned()),
            expire_time: test_epoch(),
        };
        match s.open(&conn) {
            Ok(x) => x,
            Err(e) => panic!("{e:?}"),
        }
    }

    async fn exec(s: &Arc<dyn RuntimeSession>) -> Result<ControlReply, GatewayError> {
        s.exec_control(
            &KernelId("k".to_owned()),
            &ControlSnippet("x".to_owned()),
            Duration::from_secs(1),
        )
        .await
    }

    /// D5 (2026-12-12) : coupures avant l'envoi rejouées par la session en
    /// mémoire, comme le client réel ; au-delà de `PRE_SEND_ATTEMPTS`,
    /// `Unreachable` ; après l'envoi, `OutcomeUnknown` sans rejeu.
    #[tokio::test]
    async fn exf_col_007_mem_session_replays_cuts_before_send_only() {
        let s = session(vec![
            ExecOutcome::LostBeforeSend,
            ExecOutcome::LostBeforeSend,
            ExecOutcome::Replied {
                output: "ok".to_owned(),
            },
        ]);
        assert_eq!(
            exec(&s).await,
            Ok(ControlReply {
                output: "ok".to_owned(),
                status: ControlStatus::Ok,
            })
        );
        let s = session(vec![]);
        assert_eq!(
            exec(&s).await,
            Err(GatewayError::Unreachable { http_status: None })
        );
        let s = session(vec![
            ExecOutcome::LostAfterSend,
            ExecOutcome::Replied {
                output: "jamais".to_owned(),
            },
        ]);
        assert_eq!(exec(&s).await, Err(GatewayError::OutcomeUnknown));
        let s = session(vec![ExecOutcome::Raised {
            ename: "E".to_owned(),
            evalue: "v".to_owned(),
        }]);
        assert_eq!(
            exec(&s).await.map(|r| r.status),
            Ok(ControlStatus::Error {
                ename: "E".to_owned(),
                evalue: "v".to_owned(),
            })
        );
    }
}
