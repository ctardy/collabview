//! Faux Colab : API REST et serveur Jupyter des runtimes, sur
//! `127.0.0.1` (port éphémère). Spécification : 04 §8.
//!
//! Formes de réponse reproduites d'après les constats réels
//! (`colab-dashboard/CONNAISSANCES.md`, `validation/jalon-0-resultats.md`) :
//! - `runtimespecs` : `eligible` **absent** pour un type non éligible ;
//! - `runtimes.list` sans runtime : `{}` ;
//! - création : opération non terminée (`done` absent), métadonnées
//!   `CreateRuntimeMetadata {runtime: runtimes/<id>}`, réponse finale = le
//!   `Runtime` complet avec `connectionInfo` ;
//! - chaque `get`/`list` rend un **nouveau** jeton du proxy (~1 h) ;
//! - refus `NO_RUNTIMES` : opération terminée, `error.code = 9`,
//!   `ErrorInfo.reason = "NO_RUNTIMES"`, message qui contient un identifiant
//!   de compte (factice ici) ;
//! - Jupyter : racine de `contents` = `/` ; `chunk: 1` écrase, les morceaux
//!   suivants s'ajoutent ; `Range` → 206 ; 404 fichier absent = page HTML ;
//!   jeton du proxy absent, invalide ou expiré = 404 **corps vide**.
//!
//! Points non relevés au jalon 0, donc non reproduits (aucune invention) :
//! le `@type` de `Operation.response`, l'en-tête `Content-Range` des 206,
//! le corps des réponses `PUT contents`. Les cas non observés
//! (`Range` au-delà de la fin : 416 ; `DELETE` : 204) suivent le
//! comportement standard de Jupyter Server (tornado).
//!
//! Toute requête non conforme au contrat épinglé (ENF-COL-010) ou au
//! contrat Jupyter observé (ENF-COL-012) est consignée et reçoit un 400 ;
//! le faux Colab fait échouer le test à sa libération si un écart n'a pas
//! été relevé par [`FakeColab::take_violations`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use collabview_core::clock::UtcDateTime;
use collabview_core::ports::Clock;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::clock::SimClock;
use crate::contract::pinned;
use crate::exec::{ExecHandler, ExecOutcome, ExecRequest, RuntimeFiles, SharedExecHandler};
use crate::jupyter_contract::{JupyterRoute, observed};
use crate::ws::{Incoming as WsIn, ServerWs};

/// Jeton OAuth accepté par défaut.
pub const DEFAULT_ACCESS_TOKEN: &str = "jeton-oauth-factice-1";

/// Préfixe des jetons d'accès du faux OAuth (`oauth.rs`).
pub const FAKE_OAUTH_ACCESS_PREFIX: &str = "ya29.fake-access-";

/// Identifiant de compte factice inclus dans le message `NO_RUNTIMES`
/// (le vrai message en contient un, CONNAISSANCES).
pub const FAKE_ACCOUNT_ID: &str = "4815162342";

/// Préfixe des chemins du serveur Jupyter d'un runtime : `/rt/<id>`.
const RUNTIME_PREFIX: &str = "/rt/";

/// Durée de vie d'un jeton du proxy (~1 h, CONNAISSANCES).
const PROXY_TOKEN_LIFETIME: Duration = Duration::from_secs(3600);

/// Opération reconnue par le faux Colab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Route {
    /// `GET /v1beta/subscription`.
    Subscription,
    /// `GET /v1beta/runtimespecs`.
    RuntimeSpecs,
    /// `POST /v1beta/runtimes`.
    CreateRuntime,
    /// `GET /v1/operations/{id}:wait`.
    WaitOperation,
    /// `GET /v1/operations/{id}`.
    GetOperation,
    /// `GET /v1beta/runtimes/{id}`.
    GetRuntime,
    /// `GET /v1beta/runtimes`.
    ListRuntimes,
    /// `DELETE /v1beta/runtimes/{id}`.
    DeleteRuntime,
    /// `GET {url}/api/status`.
    JupyterStatus,
    /// `GET {url}/api/contents/{chemin}`.
    ContentsGet,
    /// `PUT {url}/api/contents/{chemin}`.
    ContentsPut,
    /// `DELETE {url}/api/contents/{chemin}`.
    ContentsDelete,
    /// `GET {url}/files/{chemin}`.
    FilesGet,
    /// `POST {url}/api/kernels` (jalon 5, lot A).
    KernelsCreate,
    /// `GET {url}/api/kernels/{id}` : jamais appelé par le client ; servi
    /// pour reproduire le 500 constaté juste après une fermeture de
    /// WebSocket (04 §3.1).
    KernelGet,
    /// Poignée de main `GET {url}/api/kernels/{id}/channels` (WebSocket).
    KernelChannels,
}

impl Route {
    fn is_rest(self) -> bool {
        !matches!(
            self,
            Self::JupyterStatus
                | Self::ContentsGet
                | Self::ContentsPut
                | Self::ContentsDelete
                | Self::FilesGet
                | Self::KernelsCreate
                | Self::KernelGet
                | Self::KernelChannels
        )
    }

    fn from_contract_id(id: &str) -> Option<Self> {
        Some(match id {
            "colaboratory.getSubscription" => Self::Subscription,
            "colaboratory.runtimespecs.list" => Self::RuntimeSpecs,
            "colaboratory.runtimes.create" => Self::CreateRuntime,
            "colaboratory.operations.wait" => Self::WaitOperation,
            "colaboratory.operations.get" => Self::GetOperation,
            "colaboratory.runtimes.get" => Self::GetRuntime,
            "colaboratory.runtimes.list" => Self::ListRuntimes,
            "colaboratory.runtimes.delete" => Self::DeleteRuntime,
            _ => return None,
        })
    }

    fn from_jupyter(r: JupyterRoute) -> Self {
        match r {
            JupyterRoute::Status => Self::JupyterStatus,
            JupyterRoute::ContentsGet => Self::ContentsGet,
            JupyterRoute::ContentsPut => Self::ContentsPut,
            JupyterRoute::ContentsDelete => Self::ContentsDelete,
            JupyterRoute::FilesGet => Self::FilesGet,
            JupyterRoute::KernelsCreate => Self::KernelsCreate,
            JupyterRoute::KernelGet => Self::KernelGet,
            JupyterRoute::KernelChannels => Self::KernelChannels,
        }
    }
}

/// Délai pendant lequel `GET /api/kernels/{id}` répond 500 après la
/// fermeture d'une WebSocket du noyau (constaté : 500 juste après, 200
/// cinq secondes après une réussite, CONNAISSANCES), à l'heure simulée.
pub const KERNEL_GET_500_AFTER_CLOSE: Duration = Duration::from_secs(5);

/// Message reçu par la WebSocket du faux noyau.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelMessage {
    /// Runtime.
    pub runtime_id: String,
    /// Noyau.
    pub kernel_id: String,
    /// Numéro de la connexion WebSocket (1, 2, … dans l'ordre d'ouverture).
    pub connection: u64,
    /// `header.msg_type` (`kernel_info_request`, `execute_request`).
    pub msg_type: String,
    /// `content.code` d'un `execute_request`.
    pub code: Option<String>,
}

/// Panne scriptée, appliquée à la prochaine requête d'une route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Réponse d'erreur : corps d'erreur Google pour l'API REST
    /// (`{"error": {code, message, status}}`), corps vide pour un runtime.
    Status {
        /// Statut HTTP.
        http: u16,
        /// `error.status` Google (ex. `RESOURCE_EXHAUSTED`).
        status: &'static str,
        /// En-tête `Retry-After`, s'il faut l'envoyer.
        retry_after: Option<String>,
    },
    /// Erreur Google avec un `ErrorInfo` dans `details`.
    WithReason {
        /// Statut HTTP (ex. 400, 403).
        http: u16,
        /// `error.status` Google (ex. `FAILED_PRECONDITION`).
        status: &'static str,
        /// `ErrorInfo.reason`.
        reason: &'static str,
    },
    /// Attente avant de traiter normalement la requête (« faux Colab lent »).
    Delay(Duration),
    /// Connexion fermée sans réponse, requête non traitée.
    CloseConnection,
    /// Requête traitée (effets appliqués), puis connexion fermée : la
    /// réponse est perdue après réception.
    ResponseLost,
    /// Réponse 200 avec ce corps brut (réponse non conforme au contrat).
    RawBody(String),
    /// Runtime : 404 corps vide, comme un jeton du proxy refusé.
    ProxyNotFound,
    /// WebSocket du noyau (`KernelChannels`) : poignée de main acceptée,
    /// puis connexion coupée à la réception de `kernel_info_request`, sans
    /// réponse (coupure **avant** l'envoi d'`execute_request`, constatée
    /// juste après `POST /api/kernels`, 04 §3.1).
    WsCutBeforeKernelInfoReply,
    /// Requête traitée, réponse envoyée avec son `Content-Length` complet
    /// mais seulement les `keep` premiers octets du corps, puis connexion
    /// fermée : coupure au milieu d'un flux (04 §8).
    TruncatedBody {
        /// Octets du corps envoyés avant la coupure.
        keep: usize,
    },
    /// Réponse 206 avec ce corps exact, sans `Content-Range` (en-tête non
    /// relevé à travers le proxy) : ex. un corps plus long que la plage.
    Raw206(Vec<u8>),
}

/// Refus programmé de la prochaine création.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Opération terminée par `FAILED_PRECONDITION` (code 9),
    /// `ErrorInfo.reason = "NO_RUNTIMES"`, comme constaté (CONNAISSANCES).
    NoRuntimes,
}

/// Requête reçue et conforme.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// Route.
    pub route: Route,
    /// Chemin (avec le préfixe `/rt/<id>` pour un runtime).
    pub path: String,
    /// Paramètres de requête décodés.
    pub query: Vec<(String, String)>,
    /// En-têtes (noms en minuscules).
    pub headers: Vec<(String, String)>,
    /// Corps brut.
    pub body: Vec<u8>,
}

impl Recorded {
    /// Valeur d'un paramètre de requête.
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Valeur d'un en-tête (nom en minuscules).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Corps JSON.
    #[must_use]
    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

#[derive(Debug)]
struct FakeRuntime {
    spec: Value,
    version: Option<String>,
    tokens: Vec<(String, UtcDateTime)>,
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    /// Noyaux : identifiant → heure (simulée) de la dernière fermeture
    /// d'une WebSocket.
    kernels: BTreeMap<String, Option<UtcDateTime>>,
}

impl RuntimeFiles for FakeRuntime {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.files.get(path).cloned()
    }

    fn write(&mut self, path: &str, content: &[u8]) {
        let segs: Vec<&str> = path.split('/').collect();
        let mut parent = String::new();
        for seg in segs.iter().take(segs.len().saturating_sub(1)) {
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(seg);
            self.dirs.insert(parent.clone());
        }
        self.files.insert(path.to_owned(), content.to_vec());
    }

    fn remove(&mut self, path: &str) -> bool {
        self.files.remove(path).is_some()
    }
}

#[derive(Debug, Clone)]
enum OpOutcome {
    Runtime,
    Error {
        code: i64,
        message: String,
        reason: Option<&'static str>,
    },
}

#[derive(Debug)]
struct FakeOp {
    runtime_id: String,
    polls_left: u32,
    outcome: OpOutcome,
    request_body: Value,
}

#[derive(Debug)]
struct State {
    clock: SimClock,
    access_tokens: BTreeSet<String>,
    tier: String,
    specs: Vec<Value>,
    runtimes: BTreeMap<String, FakeRuntime>,
    ops: BTreeMap<String, FakeOp>,
    request_ids: BTreeMap<String, String>,
    next_op: u64,
    next_token: u64,
    creation_polls: u32,
    refusal: Option<Refusal>,
    faults: BTreeMap<Route, VecDeque<Option<Fault>>>,
    latency: Option<Duration>,
    advance_on: Option<(Route, SimClock, Duration)>,
    /// Avance de l'horloge du faux Colab sur l'horloge simulée, en
    /// secondes (en-tête `Date`, ENF-RES-009).
    date_offset_s: i64,
    /// Accepte les jetons d'accès du faux OAuth (`ya29.fake-access-…`).
    accept_fake_oauth: bool,
    /// En-tête `Date` des réponses.
    date_header: DateHeader,
    /// Durée des jetons courts émis.
    proxy_token_lifetime: Duration,
    log: Vec<Recorded>,
    violations: Vec<String>,
    in_flight_rest: usize,
    max_in_flight_rest: usize,
    port: u16,
    /// `nextPageToken` ajouté à la réponse de `runtimes.list` : champ
    /// absent du contrat épinglé (pagination non prévue), pour vérifier
    /// le refus explicite du client.
    list_next_page_token: Option<String>,
    /// Exécution simulée des extraits de contrôle (jalon 5, lot A0).
    exec_handler: Option<SharedExecHandler>,
    /// Compteur des noyaux créés (identifiants de forme UUID).
    next_kernel: u64,
    /// Compteur des connexions WebSocket acceptées.
    next_ws_conn: u64,
    /// Messages reçus par les WebSocket des noyaux.
    kernel_messages: Vec<KernelMessage>,
}

type Shared = Arc<Mutex<State>>;

fn lock(s: &Shared) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Les 11 types relevés au jalon 0 (EXF-VAL-002) ; `eligible` absent pour H100.
fn observed_specs() -> Vec<Value> {
    let spec = |variant: &str, acc: &str, shape: &str, eligible: bool| {
        let mut v = json!({"key": {"variant": variant, "accelerator": acc, "shape": shape}});
        if eligible {
            v["eligible"] = json!(true);
        }
        v
    };
    vec![
        spec("VARIANT_CPU", "NONE", "SHAPE_HIGHMEM", true),
        spec("VARIANT_CPU", "NONE", "SHAPE_STANDARD", true),
        spec("VARIANT_GPU", "T4", "SHAPE_STANDARD", true),
        spec("VARIANT_GPU", "T4", "SHAPE_HIGHMEM", true),
        spec("VARIANT_GPU", "L4", "SHAPE_STANDARD", true),
        spec("VARIANT_GPU", "A100", "SHAPE_STANDARD", true),
        spec("VARIANT_GPU", "A100", "SHAPE_HIGHMEM", true),
        spec("VARIANT_GPU", "G4", "SHAPE_STANDARD", true),
        spec("VARIANT_GPU", "H100", "SHAPE_STANDARD", false),
        spec("VARIANT_TPU", "V5E1", "SHAPE_STANDARD", true),
        spec("VARIANT_TPU", "V6E1", "SHAPE_STANDARD", true),
    ]
}

/// Pause après une erreur d'`accept`.
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_millis(50);

/// Faux Colab démarré. Le serveur s'arrête à la libération.
#[derive(Debug)]
pub struct FakeColab {
    addr: SocketAddr,
    state: Shared,
    task: JoinHandle<()>,
}

impl FakeColab {
    /// Démarre le faux Colab sur `127.0.0.1`, port éphémère, avec
    /// l'horloge simulée `clock`. Abonnement Pro, les 11 types relevés au
    /// jalon 0, aucun runtime, jeton OAuth [`DEFAULT_ACCESS_TOKEN`] accepté.
    ///
    /// # Panics
    /// Si le port local ne peut pas être ouvert (environnement de test cassé).
    pub async fn start(clock: SimClock) -> Self {
        let listener = match TcpListener::bind(("127.0.0.1", 0)).await {
            Ok(l) => l,
            Err(e) => panic!("faux Colab : écoute impossible sur 127.0.0.1 : {e}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => panic!("faux Colab : adresse locale illisible : {e}"),
        };
        let state = Arc::new(Mutex::new(State {
            clock,
            access_tokens: BTreeSet::from([DEFAULT_ACCESS_TOKEN.to_owned()]),
            tier: "SUBSCRIPTION_TIER_PRO".to_owned(),
            specs: observed_specs(),
            runtimes: BTreeMap::new(),
            ops: BTreeMap::new(),
            request_ids: BTreeMap::new(),
            next_op: 1,
            next_token: 1,
            creation_polls: 1,
            refusal: None,
            faults: BTreeMap::new(),
            latency: None,
            advance_on: None,
            date_offset_s: 0,
            accept_fake_oauth: false,
            date_header: DateHeader::Clock,
            proxy_token_lifetime: PROXY_TOKEN_LIFETIME,
            log: Vec::new(),
            violations: Vec::new(),
            in_flight_rest: 0,
            max_in_flight_rest: 0,
            port: addr.port(),
            list_next_page_token: None,
            exec_handler: None,
            next_kernel: 1,
            next_ws_conn: 1,
            kernel_messages: Vec::new(),
        }));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let stream = match listener.accept().await {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        // Erreur d'acceptation (ex. descripteurs épuisés) :
                        // signalée, puis courte pause bornée, jamais de
                        // boucle à vide.
                        tracing::error!(error = %e, "faux Colab : accept a échoué");
                        tokio::time::sleep(ACCEPT_ERROR_PAUSE).await;
                        continue;
                    }
                };
                let st = shared.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |req| {
                        let st = st.clone();
                        async move {
                            match handle(st.clone(), req).await {
                                Ok(r) => Ok(to_wire(with_date(&st, r)).await),
                                Err(e) => Err(e),
                            }
                        }
                    });
                    // Une connexion fermée par une panne scriptée est voulue.
                    // En-tête `Date` posé par `with_date` seulement (hyper ne
                    // l'ajoute pas : `omit_date_header` doit l'omettre).
                    // `with_upgrades` : WebSocket du faux noyau (lot A).
                    if let Err(e) = http1::Builder::new()
                        .auto_date_header(false)
                        .serve_connection(TokioIo::new(stream), service)
                        .with_upgrades()
                        .await
                    {
                        drop(e);
                    }
                });
            }
        });
        Self { addr, state, task }
    }

    /// Avance `clock` de `by` à chaque requête reçue sur `route` (horloge
    /// injectée du client : échéances simulées, ENF-COL-004).
    pub fn advance_clock_on(&self, route: Route, clock: SimClock, by: Duration) {
        lock(&self.state).advance_on = Some((route, clock, by));
    }

    /// `http://127.0.0.1:<port>` : base de l'API REST du faux Colab.
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// `connectionInfo.url` d'un runtime du faux Colab.
    #[must_use]
    pub fn runtime_url(&self, runtime_id: &str) -> String {
        format!("http://{}{RUNTIME_PREFIX}{runtime_id}", self.addr)
    }

    /// Accepte un jeton OAuth supplémentaire.
    pub fn accept_access_token(&self, token: &str) {
        lock(&self.state).access_tokens.insert(token.to_owned());
    }

    /// Accepte tout jeton d'accès émis par le faux OAuth
    /// (`ya29.fake-access-…`) : session complète faux OAuth + faux Colab.
    pub fn accept_fake_oauth_tokens(&self) {
        lock(&self.state).accept_fake_oauth = true;
    }

    /// Décale l'horloge du faux Colab de `offset_s` secondes par rapport à
    /// l'horloge simulée : l'en-tête `Date` de chaque réponse vaut l'heure
    /// simulée plus ce décalage (ENF-RES-009).
    pub fn set_server_clock_offset(&self, offset_s: i64) {
        lock(&self.state).date_offset_s = offset_s;
    }

    /// En-tête `Date` des réponses suivantes ([`DateHeader::Clock`] par
    /// défaut).
    pub fn set_date_header(&self, h: DateHeader) {
        lock(&self.state).date_header = h;
    }

    /// Réponses suivantes sans en-tête `Date`.
    pub fn omit_date_header(&self) {
        self.set_date_header(DateHeader::Omit);
    }

    /// Durée des jetons courts émis ensuite (1 h par défaut) ; zéro : jeton
    /// déjà expiré à l'émission.
    pub fn set_proxy_token_lifetime(&self, d: Duration) {
        lock(&self.state).proxy_token_lifetime = d;
    }

    /// Refuse désormais un jeton OAuth (401).
    pub fn revoke_access_token(&self, token: &str) {
        lock(&self.state).access_tokens.remove(token);
    }

    /// Niveau d'abonnement rendu (valeur brute).
    pub fn set_tier(&self, tier: &str) {
        tier.clone_into(&mut lock(&self.state).tier);
    }

    /// Types de runtime rendus (objets `RuntimeSpec` bruts).
    pub fn set_specs(&self, specs: Vec<Value>) {
        lock(&self.state).specs = specs;
    }

    /// Nombre d'interrogations (`:wait` ou `get`) avant la fin d'une création.
    pub fn set_creation_polls(&self, polls: u32) {
        lock(&self.state).creation_polls = polls;
    }

    /// Refuse la prochaine création.
    pub fn refuse_next_creation(&self, refusal: Refusal) {
        lock(&self.state).refusal = Some(refusal);
    }

    /// Ajoute un runtime déjà attribué (CPU standard), avec les dossiers
    /// `content` et `tmp` sous la racine.
    pub fn add_runtime(&self, runtime_id: &str) {
        self.add_runtime_of(runtime_id, "VARIANT_CPU", "NONE", "SHAPE_STANDARD");
    }

    /// Comme [`Self::add_runtime`], avec ce type (`variant`, `accelerator`,
    /// `shape` du contrat).
    pub fn add_runtime_of(&self, runtime_id: &str, variant: &str, accelerator: &str, shape: &str) {
        let mut s = lock(&self.state);
        s.runtimes.insert(
            runtime_id.to_owned(),
            new_runtime(
                json!({"variant": variant, "accelerator": accelerator, "shape": shape}),
                None,
            ),
        );
    }

    /// Retire un runtime, comme supprimé hors de l'application (notebook
    /// fermé ailleurs).
    ///
    /// # Panics
    /// Si le runtime n'existe pas.
    pub fn remove_runtime(&self, runtime_id: &str) {
        let removed = lock(&self.state).runtimes.remove(runtime_id);
        assert!(
            removed.is_some(),
            "faux Colab : runtime {runtime_id} inconnu"
        );
    }

    /// Ajoute `nextPageToken` aux réponses de `runtimes.list` (absent du
    /// contrat épinglé : une liste paginée serait incomplète).
    pub fn set_list_next_page_token(&self, token: Option<&str>) {
        lock(&self.state).list_next_page_token = token.map(str::to_owned);
    }

    /// Émet un jeton du proxy pour un runtime (comme un `get`) et le rend.
    ///
    /// # Panics
    /// Si le runtime n'existe pas.
    #[must_use]
    pub fn issue_proxy_token(&self, runtime_id: &str) -> String {
        let mut s = lock(&self.state);
        match issue_token(&mut s, runtime_id) {
            Some((t, _)) => t,
            None => panic!("faux Colab : runtime {runtime_id} inconnu"),
        }
    }

    /// Fait expirer tous les jetons du proxy d'un runtime.
    pub fn expire_proxy_tokens(&self, runtime_id: &str) {
        let mut s = lock(&self.state);
        if let Some(rt) = s.runtimes.get_mut(runtime_id) {
            rt.tokens.clear();
        }
    }

    /// Programme `fault` pour les `times` prochaines requêtes de `route`.
    pub fn inject(&self, route: Route, fault: Fault, times: usize) {
        self.inject_after(route, 0, fault, times);
    }

    /// Laisse passer `skip` requêtes de `route`, puis programme `fault`
    /// pour les `times` suivantes.
    pub fn inject_after(&self, route: Route, skip: usize, fault: Fault, times: usize) {
        let mut s = lock(&self.state);
        let q = s.faults.entry(route).or_default();
        for _ in 0..skip {
            q.push_back(None);
        }
        for _ in 0..times {
            q.push_back(Some(fault.clone()));
        }
    }

    /// Latence ajoutée à chaque requête REST (mesure de la concurrence).
    pub fn set_rest_latency(&self, latency: Option<Duration>) {
        lock(&self.state).latency = latency;
    }

    /// Requêtes conformes reçues, dans l'ordre.
    #[must_use]
    pub fn requests(&self) -> Vec<Recorded> {
        lock(&self.state).log.clone()
    }

    /// Oublie les requêtes reçues (bancs à gros corps : ENF-PERF-008).
    pub fn clear_requests(&self) {
        lock(&self.state).log.clear();
    }

    /// Requêtes conformes reçues pour une route.
    #[must_use]
    pub fn requests_for(&self, route: Route) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|r| r.route == route)
            .collect()
    }

    /// Nombre maximal de requêtes REST traitées en même temps.
    #[must_use]
    pub fn max_in_flight_rest(&self) -> usize {
        lock(&self.state).max_in_flight_rest
    }

    /// Contenu d'un fichier d'un runtime.
    #[must_use]
    pub fn runtime_file(&self, runtime_id: &str, path: &str) -> Option<Vec<u8>> {
        lock(&self.state)
            .runtimes
            .get(runtime_id)
            .and_then(|r| r.files.get(path).cloned())
    }

    /// Écrit un fichier sur un runtime (parents créés).
    pub fn put_runtime_file(&self, runtime_id: &str, path: &str, content: &[u8]) {
        let mut s = lock(&self.state);
        if let Some(rt) = s.runtimes.get_mut(runtime_id) {
            let mut parent = String::new();
            for seg in path
                .split('/')
                .take(path.split('/').count().saturating_sub(1))
            {
                if !parent.is_empty() {
                    parent.push('/');
                }
                parent.push_str(seg);
                rt.dirs.insert(parent.clone());
            }
            rt.files.insert(path.to_owned(), content.to_vec());
        }
    }

    /// Branche l'exécution simulée des extraits de contrôle (jalon 5,
    /// lot A0) : chaque `execute_request` reçu par le faux noyau passera
    /// par `handler` ([`FakeColab::run_exec`]).
    pub fn set_exec_handler(&self, handler: Arc<dyn ExecHandler>) {
        lock(&self.state).exec_handler = Some(SharedExecHandler(handler));
    }

    /// Exécute `code` sur `runtime_id` par le gestionnaire branché, sur les
    /// fichiers de ce runtime : point d'appel du faux noyau (lot A).
    /// `None` : aucun gestionnaire branché, ou runtime inconnu ; le faux
    /// noyau le refuse alors explicitement (jamais une réponse simulée).
    #[must_use]
    pub fn run_exec(&self, runtime_id: &str, kernel_id: &str, code: &str) -> Option<ExecOutcome> {
        let mut s = lock(&self.state);
        let handler = s.exec_handler.clone()?;
        let rt = s.runtimes.get_mut(runtime_id)?;
        let req = ExecRequest {
            runtime_id,
            kernel_id,
            code,
        };
        Some(handler.0.execute(&req, rt))
    }

    /// Messages reçus par les WebSocket des faux noyaux, dans l'ordre.
    #[must_use]
    pub fn kernel_messages(&self) -> Vec<KernelMessage> {
        lock(&self.state).kernel_messages.clone()
    }

    /// `execute_request` reçus, dans l'ordre.
    #[must_use]
    pub fn execute_requests(&self) -> Vec<KernelMessage> {
        self.kernel_messages()
            .into_iter()
            .filter(|m| m.msg_type == "execute_request")
            .collect()
    }

    /// Noyaux existants d'un runtime.
    #[must_use]
    pub fn kernels(&self, runtime_id: &str) -> Vec<String> {
        lock(&self.state)
            .runtimes
            .get(runtime_id)
            .map(|r| r.kernels.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Supprime un noyau (comme un redémarrage du serveur Jupyter) : la
    /// poignée de main suivante sur lui répond 404 (corps HTML).
    pub fn remove_kernel(&self, runtime_id: &str, kernel_id: &str) {
        if let Some(rt) = lock(&self.state).runtimes.get_mut(runtime_id) {
            rt.kernels.remove(kernel_id);
        }
    }

    /// Le runtime existe-t-il encore ?
    #[must_use]
    pub fn has_runtime(&self, runtime_id: &str) -> bool {
        lock(&self.state).runtimes.contains_key(runtime_id)
    }

    /// Relève les écarts de contrat consignés (et les efface).
    #[must_use]
    pub fn take_violations(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.state).violations)
    }
}

impl Drop for FakeColab {
    fn drop(&mut self) {
        self.task.abort();
        let violations = std::mem::take(&mut lock(&self.state).violations);
        if !violations.is_empty() && !std::thread::panicking() {
            panic!(
                "faux Colab : {} requête(s) non conforme(s) au contrat :\n{}",
                violations.len(),
                violations.join("\n")
            );
        }
    }
}

fn new_runtime(spec: Value, version: Option<String>) -> FakeRuntime {
    FakeRuntime {
        spec,
        version,
        tokens: Vec::new(),
        files: BTreeMap::new(),
        dirs: BTreeSet::from([String::new(), "content".to_owned(), "tmp".to_owned()]),
        kernels: BTreeMap::new(),
    }
}

/// En-tête `Date` des réponses du faux Colab (ENF-RES-009).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DateHeader {
    /// Heure du faux Colab (horloge simulée plus le décalage programmé).
    Clock,
    /// Aucun en-tête `Date`.
    Omit,
    /// Valeur brute (ex. illisible, ou date extrême au format HTTP).
    Raw(String),
}

/// Pose l'en-tête `Date` selon [`DateHeader`].
fn with_date(state: &Shared, mut resp: Resp) -> Resp {
    let value = {
        let s = lock(state);
        match &s.date_header {
            DateHeader::Omit => return resp,
            DateHeader::Raw(raw) => raw.clone(),
            DateHeader::Clock => {
                let secs = server_now(&s).unix_timestamp();
                let secs = u64::try_from(secs)
                    .unwrap_or_else(|_| panic!("faux Colab : date antérieure à 1970 ({secs})"));
                httpdate::fmt_http_date(std::time::UNIX_EPOCH + Duration::from_secs(secs))
            }
        }
    };
    let value = HeaderValue::from_str(&value)
        .unwrap_or_else(|e| panic!("faux Colab : en-tête Date non représentable : {e}"));
    resp.headers_mut().insert(hyper::header::DATE, value);
    resp
}

/// Heure du faux Colab : horloge simulée plus le décalage programmé
/// (`set_server_clock_offset`, ENF-RES-009).
fn server_now(s: &State) -> UtcDateTime {
    s.clock.now() + time::Duration::seconds(s.date_offset_s)
}

fn issue_token(s: &mut State, runtime_id: &str) -> Option<(String, UtcDateTime)> {
    let n = s.next_token;
    let expire = server_now(s) + s.proxy_token_lifetime;
    let rt = s.runtimes.get_mut(runtime_id)?;
    let token = format!("jeton-proxy-factice-{runtime_id}-{n}");
    rt.tokens.push((token.clone(), expire));
    s.next_token += 1;
    Some((token, expire))
}

fn format_time(t: UtcDateTime) -> String {
    t.format(&Rfc3339)
        .unwrap_or_else(|e| panic!("faux Colab : date non formatable : {e}"))
}

fn runtime_json(s: &mut State, runtime_id: &str) -> Option<Value> {
    let (token, expire) = issue_token(s, runtime_id)?;
    let port = s.port;
    let rt = s.runtimes.get(runtime_id)?;
    let mut v = json!({
        "name": format!("runtimes/{runtime_id}"),
        "runtimeSpec": rt.spec,
        "connectionInfo": {
            "url": format!("http://127.0.0.1:{port}{RUNTIME_PREFIX}{runtime_id}"),
            "token": token,
            "expireTime": format_time(expire),
        }
    });
    if let Some(version) = &rt.version {
        v["version"] = json!(version);
    }
    Some(v)
}

type Resp = Response<Full<Bytes>>;

/// Erreur de service : hyper ferme la connexion (panne scriptée).
#[derive(Debug)]
struct Closed;

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connexion fermée par le faux Colab")
    }
}

impl std::error::Error for Closed {}

fn response(status: u16, content_type: Option<&'static str>, body: Vec<u8>) -> Resp {
    let mut r = Response::new(Full::new(Bytes::from(body)));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if let Some(ct) = content_type {
        r.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(ct));
    }
    r
}

fn json_response(status: u16, v: &Value) -> Resp {
    response(
        status,
        Some("application/json; charset=UTF-8"),
        v.to_string().into_bytes(),
    )
}

/// Corps d'erreur des API Google (AIP-193) : `{"error": {code, message, status, details?}}`.
fn google_error(http: u16, status: &str, message: &str, reason: Option<&str>) -> Resp {
    let mut err = json!({"code": http, "message": message, "status": status});
    if let Some(r) = reason {
        err["details"] = json!([{
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            "reason": r,
            "domain": "colaboratory.googleapis.com",
        }]);
    }
    json_response(http, &json!({ "error": err }))
}

const JUPYTER_404_HTML: &str = "<!DOCTYPE HTML>\n<html><head><title>404: Not Found</title></head><body>404: Not Found</body></html>";

fn html_404() -> Resp {
    response(
        404,
        Some("text/html; charset=UTF-8"),
        JUPYTER_404_HTML.as_bytes().to_vec(),
    )
}

fn decode_percent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (
                b.get(i + 1).and_then(|c| hex(*c)),
                b.get(i + 2).and_then(|c| hex(*c)),
            )
        {
            out.push(u8::try_from(h * 16 + l).unwrap_or(b'?'));
            i += 3;
        } else if b[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(q: Option<&str>) -> Vec<(String, String)> {
    q.unwrap_or_default()
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode_percent(k), decode_percent(v))
        })
        .collect()
}

/// Décrément du compteur de requêtes REST en vol, même en cas d'abandon.
struct InFlight(Shared);

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut s = lock(&self.0);
        s.in_flight_rest = s.in_flight_rest.saturating_sub(1);
    }
}

async fn handle(state: Shared, mut req: Request<Incoming>) -> Result<Resp, Closed> {
    // Promotion WebSocket (faux noyau) : à prendre avant de défaire la requête.
    let on_upgrade = req
        .headers()
        .get(hyper::header::UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
        .then(|| hyper::upgrade::on(&mut req));
    let (parts, body) = req.into_parts();
    let Ok(body) = body.collect().await.map(|b| b.to_bytes().to_vec()) else {
        return Err(Closed);
    };
    let method = parts.method.as_str().to_owned();
    let path = parts.uri.path().to_owned();
    let query = parse_query(parts.uri.query());
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_owned(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };

    // Validation contre le contrat épinglé ou observé.
    let (route, runtime) = if let Some(rest) = path.strip_prefix(RUNTIME_PREFIX) {
        let (id, sub) = rest.split_once('/').map_or((rest, ""), |(a, b)| (a, b));
        let sub = format!("/{sub}");
        match observed().check(&method, &sub, &query, header("range").as_deref(), &body) {
            Ok(r) => (
                Route::from_jupyter(r),
                Some((id.to_owned(), decode_percent(&sub))),
            ),
            Err(v) => {
                let detail = v.join(" ; ");
                lock(&state).violations.push(detail.clone());
                return Ok(response(400, Some("text/plain"), detail.into_bytes()));
            }
        }
    } else {
        match pinned().check(&method, &path, &query, &body) {
            Ok(spec) => match Route::from_contract_id(&spec.id) {
                Some(r) => {
                    if !body.is_empty()
                        && !header("content-type")
                            .is_some_and(|c| c.starts_with("application/json"))
                    {
                        let detail =
                            format!("{} : corps sans Content-Type application/json", spec.id);
                        lock(&state).violations.push(detail.clone());
                        return Ok(response(400, Some("text/plain"), detail.into_bytes()));
                    }
                    (r, None)
                }
                None => {
                    let detail = format!(
                        "{} : méthode du contrat non servie par le faux Colab",
                        spec.id
                    );
                    lock(&state).violations.push(detail.clone());
                    return Ok(response(501, Some("text/plain"), detail.into_bytes()));
                }
            },
            Err(v) => {
                let detail = v.join(" ; ");
                lock(&state).violations.push(detail.clone());
                return Ok(response(400, Some("text/plain"), detail.into_bytes()));
            }
        }
    };

    let (fault, latency, _in_flight) = {
        let mut s = lock(&state);
        s.log.push(Recorded {
            route,
            path: path.clone(),
            query: query.clone(),
            headers: headers.clone(),
            body: body.clone(),
        });
        if let Some((r, clock, by)) = &s.advance_on
            && *r == route
        {
            clock.advance(*by);
        }
        let fault = s
            .faults
            .get_mut(&route)
            .and_then(VecDeque::pop_front)
            .flatten();
        let guard = if route.is_rest() {
            s.in_flight_rest += 1;
            s.max_in_flight_rest = s.max_in_flight_rest.max(s.in_flight_rest);
            Some(InFlight(state.clone()))
        } else {
            None
        };
        (fault, if route.is_rest() { s.latency } else { None }, guard)
    };
    if let Some(l) = latency {
        tokio::time::sleep(l).await;
    }
    let mut lose_response = false;
    let mut cut_before_info = false;
    let mut truncate: Option<usize> = None;
    match fault {
        Some(Fault::WsCutBeforeKernelInfoReply) => cut_before_info = true,
        Some(Fault::TruncatedBody { keep }) => truncate = Some(keep),
        Some(Fault::Raw206(b)) => {
            return Ok(response(206, Some("application/octet-stream"), b));
        }
        Some(Fault::Delay(d)) => tokio::time::sleep(d).await,
        Some(Fault::CloseConnection) => return Err(Closed),
        Some(Fault::ResponseLost) => lose_response = true,
        Some(Fault::Status {
            http,
            status,
            retry_after,
        }) => {
            let mut r = if route.is_rest() {
                google_error(http, status, "erreur scriptée du faux Colab", None)
            } else {
                response(http, None, Vec::new())
            };
            if let Some(ra) = retry_after
                && let Ok(v) = HeaderValue::from_str(&ra)
            {
                r.headers_mut().insert("retry-after", v);
            }
            return Ok(r);
        }
        Some(Fault::WithReason {
            http,
            status,
            reason,
        }) => {
            // Message avec identifiant de compte, comme le vrai `NO_RUNTIMES`.
            return Ok(google_error(
                http,
                status,
                &format!("erreur scriptée du faux Colab (gaiaID={FAKE_ACCOUNT_ID})"),
                Some(reason),
            ));
        }
        Some(Fault::RawBody(b)) => {
            return Ok(response(
                200,
                Some("application/json; charset=UTF-8"),
                b.into_bytes(),
            ));
        }
        Some(Fault::ProxyNotFound) => return Ok(response(404, None, Vec::new())),
        None => {}
    }

    let resp = match runtime {
        Some((id, sub)) if route == Route::KernelChannels => {
            let ws = WsHandshake {
                runtime_id: &id,
                sub: &sub,
                headers: &headers,
                query: &query,
                cut_before_info,
            };
            kernel_channels(&state, &ws, on_upgrade)
        }
        Some((id, sub)) if matches!(route, Route::KernelsCreate | Route::KernelGet) => {
            let token = header(&observed().token_header.to_ascii_lowercase());
            kernels_rest(&state, route, &id, &sub, token.as_deref())
        }
        Some((id, sub)) => {
            let token = header(&observed().token_header.to_ascii_lowercase());
            jupyter(
                &state,
                route,
                &id,
                &sub,
                token.as_deref(),
                header("range").as_deref(),
                &body,
            )
        }
        None => {
            let bearer = header("authorization");
            let ok = bearer
                .as_deref()
                .and_then(|b| b.strip_prefix("Bearer "))
                .is_some_and(|t| {
                    let s = lock(&state);
                    s.access_tokens.contains(t)
                        || (s.accept_fake_oauth && t.starts_with(FAKE_OAUTH_ACCESS_PREFIX))
                });
            if ok {
                rest(&state, route, &path, &query, &body)
            } else {
                google_error(
                    401,
                    "UNAUTHENTICATED",
                    "Request had invalid authentication credentials.",
                    None,
                )
            }
        }
    };
    if lose_response {
        return Err(Closed);
    }
    let mut resp = resp;
    if let Some(keep) = truncate {
        resp.extensions_mut().insert(Truncate(keep));
    }
    Ok(resp)
}

/// Marque d'une réponse à tronquer sur le fil ([`Fault::TruncatedBody`]).
#[derive(Debug, Clone, Copy)]
struct Truncate(usize);

/// Corps envoyé sur le fil : complet, ou tronqué (taille annoncée complète,
/// puis erreur après `data` : hyper coupe la connexion au milieu du flux).
enum WireBody {
    Full(Full<Bytes>),
    Truncated { data: Option<Bytes>, declared: u64 },
}

impl hyper::body::Body for WireBody {
    type Data = Bytes;
    type Error = Closed;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Closed>>> {
        match self.get_mut() {
            Self::Full(f) => std::pin::Pin::new(f)
                .poll_frame(cx)
                .map(|o| o.map(|r| r.map_err(|e| match e {}))),
            Self::Truncated { data, .. } => std::task::Poll::Ready(Some(
                data.take().map(hyper::body::Frame::data).ok_or(Closed),
            )),
        }
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        match self {
            Self::Full(f) => f.size_hint(),
            Self::Truncated { declared, .. } => hyper::body::SizeHint::with_exact(*declared),
        }
    }
}

/// Réponse prête pour le fil (tronquée si marquée).
async fn to_wire(resp: Resp) -> Response<WireBody> {
    let (parts, body) = resp.into_parts();
    let Some(Truncate(keep)) = parts.extensions.get::<Truncate>().copied() else {
        return Response::from_parts(parts, WireBody::Full(body));
    };
    let full = match body.collect().await {
        Ok(b) => b.to_bytes(),
        Err(e) => match e {},
    };
    let declared = u64::try_from(full.len()).unwrap_or(u64::MAX);
    let data = Some(full.slice(..keep.min(full.len())));
    Response::from_parts(parts, WireBody::Truncated { data, declared })
}

fn last_segment(path: &str) -> String {
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

fn op_json(s: &mut State, op_id: &str) -> Value {
    let Some(op) = s.ops.get(op_id) else {
        return Value::Null;
    };
    let mut v = json!({
        "name": format!("operations/{op_id}"),
        "metadata": {
            "@type": "type.googleapis.com/google.colab.v1beta.CreateRuntimeMetadata",
            "runtime": format!("runtimes/{}", op.runtime_id),
        }
    });
    if op.polls_left > 0 {
        return v;
    }
    v["done"] = json!(true);
    match op.outcome.clone() {
        OpOutcome::Error {
            code,
            message,
            reason,
            ..
        } => {
            let mut err = json!({"code": code, "message": message});
            if let Some(r) = reason {
                err["details"] = json!([{
                    "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                    "reason": r,
                    "domain": "colaboratory.googleapis.com",
                }]);
            }
            v["error"] = err;
        }
        OpOutcome::Runtime => {
            let rid = op.runtime_id.clone();
            if !s.runtimes.contains_key(&rid) {
                let spec = op
                    .request_body
                    .get("runtimeSpec")
                    .cloned()
                    .unwrap_or(Value::Null);
                let version = op
                    .request_body
                    .get("version")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                s.runtimes.insert(rid.clone(), new_runtime(spec, version));
            }
            if let Some(rt) = runtime_json(s, &rid) {
                v["response"] = rt;
            }
        }
    }
    v
}

fn rest(state: &Shared, route: Route, path: &str, query: &[(String, String)], body: &[u8]) -> Resp {
    let mut s = lock(state);
    let param = |n: &str| query.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
    match route {
        Route::Subscription => json_response(200, &json!({"name": "subscription", "tier": s.tier})),
        Route::RuntimeSpecs => json_response(200, &json!({"runtimeSpecs": s.specs})),
        Route::CreateRuntime => {
            if let Some(rid) = param("requestId")
                && let Some(op_id) = s.request_ids.get(&rid).cloned()
            {
                let v = op_json(&mut s, &op_id);
                return json_response(200, &v);
            }
            let op_id = s.next_op.to_string();
            s.next_op += 1;
            let runtime_id = param("runtimeId").unwrap_or_else(|| format!("aleatoire-{op_id}"));
            let request_body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let exists = s.runtimes.contains_key(&runtime_id)
                || s.ops
                    .values()
                    .any(|o| o.runtime_id == runtime_id && matches!(o.outcome, OpOutcome::Runtime));
            let (outcome, polls) = if exists {
                (
                    OpOutcome::Error {
                        code: 6,
                        message: format!("Runtime runtimes/{runtime_id} already exists."),
                        reason: None,
                    },
                    0,
                )
            } else if let Some(Refusal::NoRuntimes) = s.refusal.take() {
                (
                    OpOutcome::Error {
                        code: 9,
                        message: format!(
                            "assign quota exhausted (gaiaID={FAKE_ACCOUNT_ID}) no backends available"
                        ),
                        reason: Some("NO_RUNTIMES"),
                    },
                    0,
                )
            } else {
                (OpOutcome::Runtime, s.creation_polls)
            };
            s.ops.insert(
                op_id.clone(),
                FakeOp {
                    runtime_id,
                    polls_left: polls,
                    outcome,
                    request_body,
                },
            );
            if let Some(rid) = param("requestId") {
                s.request_ids.insert(rid, op_id.clone());
            }
            let v = op_json(&mut s, &op_id);
            json_response(200, &v)
        }
        Route::WaitOperation | Route::GetOperation => {
            let seg = last_segment(path);
            let op_id = seg.trim_end_matches(":wait").to_owned();
            match s.ops.get_mut(&op_id) {
                Some(op) => {
                    op.polls_left = op.polls_left.saturating_sub(1);
                    let v = op_json(&mut s, &op_id);
                    json_response(200, &v)
                }
                None => google_error(404, "NOT_FOUND", "Operation not found.", None),
            }
        }
        Route::GetRuntime => match runtime_json(&mut s, &last_segment(path)) {
            Some(v) => json_response(200, &v),
            None => google_error(404, "NOT_FOUND", "Runtime not found.", None),
        },
        Route::ListRuntimes => {
            let ids: Vec<String> = s.runtimes.keys().cloned().collect();
            let mut body = if ids.is_empty() {
                // Constat réel : `{}` sans `"runtimes": []`.
                json!({})
            } else {
                let list: Vec<Value> = ids
                    .iter()
                    .filter_map(|id| runtime_json(&mut s, id))
                    .collect();
                json!({"runtimes": list})
            };
            if let Some(t) = &s.list_next_page_token {
                body["nextPageToken"] = json!(t);
            }
            json_response(200, &body)
        }
        Route::DeleteRuntime => {
            let id = last_segment(path);
            if s.runtimes.remove(&id).is_some() || param("allowMissing").as_deref() == Some("true")
            {
                json_response(200, &json!({}))
            } else {
                google_error(404, "NOT_FOUND", "Runtime not found.", None)
            }
        }
        _ => response(500, None, Vec::new()),
    }
}

/// Chemin `contents`/`files` relatif à la racine `/` (sans `/` initial).
fn rel_path(sub: &str, prefix: &str) -> String {
    sub.strip_prefix(prefix)
        .unwrap_or_default()
        .trim_matches('/')
        .to_owned()
}

fn parent_of(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(p, _)| p.to_owned())
        .unwrap_or_default()
}

fn name_of(path: &str) -> String {
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

fn jupyter(
    state: &Shared,
    route: Route,
    id: &str,
    sub: &str,
    token: Option<&str>,
    range: Option<&str>,
    body: &[u8],
) -> Resp {
    let mut s = lock(state);
    let now = server_now(&s);
    let Some(rt) = s.runtimes.get_mut(id) else {
        return response(404, None, Vec::new());
    };
    let valid = token.is_some_and(|t| rt.tokens.iter().any(|(k, exp)| k == t && *exp > now));
    if !valid {
        // Constat réel : jeton du proxy absent ou invalide → 404 corps vide.
        return response(404, None, Vec::new());
    }
    match route {
        Route::JupyterStatus => json_response(
            200,
            &json!({"started": format_time(now), "last_activity": format_time(now), "connections": 0, "kernels": 0}),
        ),
        Route::ContentsGet => {
            let p = rel_path(sub, "/api/contents");
            if rt.dirs.contains(&p) {
                let prefix = if p.is_empty() {
                    String::new()
                } else {
                    format!("{p}/")
                };
                let direct = |x: &&String| {
                    x.strip_prefix(prefix.as_str())
                        .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
                };
                let mut content: Vec<Value> = rt
                    .dirs
                    .iter()
                    .filter(direct)
                    .map(|d| json!({"name": name_of(d), "path": d, "type": "directory", "size": null}))
                    .collect();
                content.extend(rt.files.iter().filter(|(k, _)| direct(k)).map(|(k, v)| {
                    json!({"name": name_of(k), "path": k, "type": "file", "size": v.len()})
                }));
                json_response(
                    200,
                    &json!({"name": name_of(&p), "path": p, "type": "directory", "format": "json", "content": content}),
                )
            } else if let Some(f) = rt.files.get(&p) {
                json_response(
                    200,
                    &json!({"name": name_of(&p), "path": p, "type": "file", "size": f.len(), "content": null, "format": null}),
                )
            } else {
                html_404()
            }
        }
        Route::ContentsPut => {
            let p = rel_path(sub, "/api/contents");
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            if !rt.dirs.contains(&parent_of(&p)) {
                drop(s);
                let detail = format!(
                    "PUT contents {p} : dossier parent absent (04 §3 : parent préexistant)"
                );
                lock(state).violations.push(detail.clone());
                return response(400, Some("text/plain"), detail.into_bytes());
            }
            let existed = rt.files.contains_key(&p) || rt.dirs.contains(&p);
            if v["type"] == "directory" {
                rt.dirs.insert(p.clone());
            } else {
                let raw = v["content"].as_str().unwrap_or_default();
                let data = if v["format"] == "base64" {
                    match base64::engine::general_purpose::STANDARD.decode(raw) {
                        Ok(d) => d,
                        Err(_) => {
                            return response(400, Some("text/plain"), b"base64 invalide".to_vec());
                        }
                    }
                } else {
                    raw.as_bytes().to_vec()
                };
                match v.get("chunk").and_then(Value::as_i64) {
                    // Constat réel : chunk 1 écrase ; les suivants s'ajoutent.
                    Some(n) if n != 1 => rt.files.entry(p.clone()).or_default().extend(data),
                    _ => {
                        rt.files.insert(p.clone(), data);
                    }
                }
            }
            let ty = if v["type"] == "directory" {
                "directory"
            } else {
                "file"
            };
            json_response(
                if existed { 200 } else { 201 },
                &json!({"name": name_of(&p), "path": p, "type": ty}),
            )
        }
        Route::ContentsDelete => {
            let p = rel_path(sub, "/api/contents");
            if rt.files.remove(&p).is_some() || rt.dirs.remove(&p) {
                response(204, None, Vec::new())
            } else {
                html_404()
            }
        }
        Route::FilesGet => {
            let p = rel_path(sub, "/files");
            let Some(f) = rt.files.get(&p) else {
                return html_404();
            };
            let len = f.len() as u64;
            match range
                .and_then(|r| r.strip_prefix("bytes="))
                .and_then(|r| r.split_once('-'))
            {
                None => response(200, Some("application/octet-stream"), f.clone()),
                Some((a, b)) => {
                    let start: u64 = a.parse().unwrap_or(u64::MAX);
                    if start >= len {
                        return response(416, None, Vec::new());
                    }
                    let end = b.parse::<u64>().map_or(len - 1, |e| e.min(len - 1));
                    let (s0, e0) = (
                        usize::try_from(start).unwrap_or(usize::MAX),
                        usize::try_from(end).unwrap_or(usize::MAX),
                    );
                    response(206, Some("application/octet-stream"), f[s0..=e0].to_vec())
                }
            }
        }
        _ => response(500, None, Vec::new()),
    }
}

fn token_ok(rt: &FakeRuntime, token: Option<&str>, now: UtcDateTime) -> bool {
    token.is_some_and(|t| rt.tokens.iter().any(|(k, exp)| k == t && *exp > now))
}

/// Identifiant de noyau de forme UUID (comme Jupyter).
fn kernel_uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

/// `POST /api/kernels` et `GET /api/kernels/{id}` (standard Jupyter ;
/// 500 juste après la fermeture d'une WebSocket, constaté le 2026-12-11).
fn kernels_rest(state: &Shared, route: Route, id: &str, sub: &str, token: Option<&str>) -> Resp {
    let mut s = lock(state);
    let now = server_now(&s);
    let n = s.next_kernel;
    let Some(rt) = s.runtimes.get_mut(id) else {
        return response(404, None, Vec::new());
    };
    if !token_ok(rt, token, now) {
        return response(404, None, Vec::new());
    }
    match route {
        Route::KernelsCreate => {
            let kid = kernel_uuid(n);
            rt.kernels.insert(kid.clone(), None);
            s.next_kernel += 1;
            json_response(
                201,
                &json!({"id": kid, "name": "python3", "last_activity": format_time(now), "execution_state": "starting", "connections": 0}),
            )
        }
        Route::KernelGet => {
            let kid = sub.trim_start_matches("/api/kernels/");
            match rt.kernels.get(kid) {
                None => html_404(),
                Some(Some(closed)) if now < *closed + KERNEL_GET_500_AFTER_CLOSE => {
                    response(500, None, Vec::new())
                }
                Some(_) => json_response(
                    200,
                    &json!({"id": kid, "name": "python3", "last_activity": format_time(now), "execution_state": "idle", "connections": 0}),
                ),
            }
        }
        _ => response(500, None, Vec::new()),
    }
}

/// Poignée de main reçue sur `/api/kernels/{id}/channels`.
struct WsHandshake<'a> {
    runtime_id: &'a str,
    sub: &'a str,
    headers: &'a [(String, String)],
    query: &'a [(String, String)],
    cut_before_info: bool,
}

/// Poignée de main de la WebSocket du faux noyau. Contrôles d'EXF-COL-007
/// (écart = violation) : aucun sous-protocole, jeton du proxy en en-tête
/// **et** en paramètre, version 13, clé présente. Jeton refusé : 404 corps
/// vide ; noyau inconnu : 404 HTML de Jupyter.
fn kernel_channels(
    state: &Shared,
    ws: &WsHandshake<'_>,
    on_upgrade: Option<hyper::upgrade::OnUpgrade>,
) -> Resp {
    let h = |n: &str| {
        ws.headers
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.as_str())
    };
    let header_token = h(&observed().token_header.to_ascii_lowercase());
    let param_token = ws
        .query
        .iter()
        .find(|(k, _)| k == "colab-runtime-proxy-token")
        .map(|(_, v)| v.as_str());
    let mut problems = Vec::new();
    if h("sec-websocket-protocol").is_some() {
        problems.push("poignée de main avec un sous-protocole (refusé par le proxy, 04 §3.1)");
    }
    if header_token.is_none() {
        problems
            .push("jeton du proxy absent de l'en-tête (en-tête et paramètre exigés, EXF-COL-007)");
    }
    if header_token != param_token {
        problems.push("jeton du proxy différent entre l'en-tête et le paramètre");
    }
    if h("sec-websocket-version") != Some("13") {
        problems.push("Sec-WebSocket-Version 13 attendu");
    }
    if !h("connection").is_some_and(|c| c.to_ascii_lowercase().contains("upgrade")) {
        problems.push("Connection: Upgrade attendu");
    }
    let key = h("sec-websocket-key");
    if key.is_none() {
        problems.push("Sec-WebSocket-Key absent");
    }
    let (Some(key), Some(on_upgrade), true) = (key, on_upgrade, problems.is_empty()) else {
        if problems.is_empty() {
            problems.push("Upgrade: websocket attendu");
        }
        let detail = format!("WebSocket du noyau : {}", problems.join(" ; "));
        lock(state).violations.push(detail.clone());
        return response(400, Some("text/plain"), detail.into_bytes());
    };
    let kid = ws
        .sub
        .strip_prefix("/api/kernels/")
        .and_then(|r| r.strip_suffix("/channels"))
        .unwrap_or_default()
        .to_owned();
    let mut s = lock(state);
    let now = server_now(&s);
    let conn = s.next_ws_conn;
    let Some(rt) = s.runtimes.get_mut(ws.runtime_id) else {
        return response(404, None, Vec::new());
    };
    if !token_ok(rt, header_token, now) {
        return response(404, None, Vec::new());
    }
    if !rt.kernels.contains_key(&kid) {
        return html_404();
    }
    s.next_ws_conn += 1;
    drop(s);
    let accept = crate::ws::accept_key(key);
    let st = state.clone();
    let runtime_id = ws.runtime_id.to_owned();
    let cut = ws.cut_before_info;
    tokio::spawn(async move {
        match on_upgrade.await {
            Ok(up) => kernel_session(st, runtime_id, kid, conn, cut, TokioIo::new(up)).await,
            Err(e) => tracing::debug!(error = %e, "faux noyau : promotion WebSocket abandonnée"),
        }
    });
    let mut r = response(101, None, Vec::new());
    let hs = r.headers_mut();
    hs.insert(
        hyper::header::UPGRADE,
        HeaderValue::from_static("websocket"),
    );
    hs.insert(
        hyper::header::CONNECTION,
        HeaderValue::from_static("Upgrade"),
    );
    if let Ok(v) = HeaderValue::from_str(&accept) {
        hs.insert(hyper::header::SEC_WEBSOCKET_ACCEPT, v);
    }
    r
}

/// Écarts d'un message du client au protocole de messages Jupyter.
fn message_problems(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for k in [
        "msg_id", "msg_type", "session", "username", "date", "version",
    ] {
        if !v
            .pointer(&format!("/header/{k}"))
            .is_some_and(Value::is_string)
        {
            out.push(format!("header.{k} absent ou non textuel"));
        }
    }
    for k in ["parent_header", "metadata", "content"] {
        if !v.get(k).is_some_and(Value::is_object) {
            out.push(format!("{k} absent ou non objet"));
        }
    }
    if v.get("channel").and_then(Value::as_str) != Some("shell") {
        out.push("channel « shell » attendu".to_owned());
    }
    if v.pointer("/header/msg_type").and_then(Value::as_str) == Some("execute_request")
        && !v.pointer("/content/code").is_some_and(Value::is_string)
    {
        out.push("execute_request sans content.code".to_owned());
    }
    out
}

/// Message du faux noyau, en réponse à `parent`.
fn kernel_reply(
    seq: &mut u64,
    date: &str,
    parent: &Value,
    channel: &str,
    msg_type: &str,
    content: &Value,
) -> String {
    *seq += 1;
    let msg_id = format!("faux-noyau-{seq}");
    json!({
        "header": {"msg_id": msg_id, "msg_type": msg_type, "username": "faux-noyau", "session": "faux-session", "date": date, "version": "5.3"},
        "msg_id": msg_id,
        "msg_type": msg_type,
        "parent_header": parent,
        "metadata": {},
        "content": content,
        "buffers": [],
        "channel": channel,
    })
    .to_string()
}

/// Session WebSocket du faux noyau : `kernel_info_reply`, puis chaque
/// `execute_request` passe par l'[`ExecHandler`] branché. Fermeture
/// (normale ou coupée) : `GET /api/kernels/{id}` répond 500 pendant
/// [`KERNEL_GET_500_AFTER_CLOSE`].
async fn kernel_session<S>(
    state: Shared,
    runtime_id: String,
    kernel_id: String,
    conn: u64,
    cut_before_info: bool,
    io: S,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut ws = ServerWs::new(io);
    let violation = |d: String| {
        lock(&state)
            .violations
            .push(format!("WebSocket du noyau : {d}"))
    };
    let date = format_time(server_now(&lock(&state)));
    let mut seq = 0_u64;
    let mut info_done = false;
    loop {
        let text = match ws.recv().await {
            Ok(WsIn::Text(t)) => t,
            Ok(WsIn::Close) => {
                if let Err(e) = ws.send_close().await {
                    tracing::debug!(error = %e, "faux noyau : fermeture non renvoyée");
                }
                break;
            }
            Ok(WsIn::Eof) => break,
            Err(v) => {
                violation(v);
                break;
            }
        };
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                violation(format!("message JSON illisible : {e}"));
                break;
            }
        };
        let problems = message_problems(&v);
        if !problems.is_empty() {
            violation(problems.join(" ; "));
            break;
        }
        let msg_type = v
            .pointer("/header/msg_type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let code = v
            .pointer("/content/code")
            .and_then(Value::as_str)
            .map(str::to_owned);
        lock(&state).kernel_messages.push(KernelMessage {
            runtime_id: runtime_id.clone(),
            kernel_id: kernel_id.clone(),
            connection: conn,
            msg_type: msg_type.clone(),
            code: code.clone(),
        });
        let parent = v.get("header").cloned().unwrap_or(Value::Null);
        let mut out: Vec<String> = Vec::new();
        let mut reply = |channel: &str, t: &str, content: Value| {
            out.push(kernel_reply(&mut seq, &date, &parent, channel, t, &content));
        };
        match msg_type.as_str() {
            "kernel_info_request" => {
                if cut_before_info {
                    // Coupure avant l'envoi d'`execute_request` (panne
                    // scriptée) : aucune réponse, aucune fermeture propre.
                    break;
                }
                reply("iopub", "status", json!({"execution_state": "busy"}));
                reply(
                    "shell",
                    "kernel_info_reply",
                    json!({"status": "ok", "protocol_version": "5.3", "implementation": "ipython", "language_info": {"name": "python"}}),
                );
                reply("iopub", "status", json!({"execution_state": "idle"}));
                info_done = true;
            }
            "execute_request" => {
                if !info_done {
                    violation(
                        "execute_request sans kernel_info_reply préalable sur la même connexion (EXF-COL-007)"
                            .to_owned(),
                    );
                    break;
                }
                let outcome = {
                    let mut s = lock(&state);
                    let handler = s.exec_handler.clone();
                    handler.and_then(|h| {
                        s.runtimes.get_mut(&runtime_id).map(|rt| {
                            h.0.execute(
                                &ExecRequest {
                                    runtime_id: &runtime_id,
                                    kernel_id: &kernel_id,
                                    code: code.as_deref().unwrap_or_default(),
                                },
                                rt,
                            )
                        })
                    })
                };
                match outcome {
                    None => {
                        violation(
                            "execute_request sans gestionnaire d'exécution branché".to_owned(),
                        );
                        break;
                    }
                    Some(ExecOutcome::Replied { output }) => {
                        reply("iopub", "status", json!({"execution_state": "busy"}));
                        if !output.is_empty() {
                            reply("iopub", "stream", json!({"name": "stdout", "text": output}));
                        }
                        reply(
                            "shell",
                            "execute_reply",
                            json!({"status": "ok", "execution_count": 1}),
                        );
                        reply("iopub", "status", json!({"execution_state": "idle"}));
                    }
                    Some(ExecOutcome::RepliedOutputAfterReply { output }) => {
                        reply("iopub", "status", json!({"execution_state": "busy"}));
                        reply(
                            "shell",
                            "execute_reply",
                            json!({"status": "ok", "execution_count": 1}),
                        );
                        reply("iopub", "stream", json!({"name": "stdout", "text": output}));
                        reply("iopub", "status", json!({"execution_state": "idle"}));
                    }
                    Some(ExecOutcome::Raised { ename, evalue }) => {
                        reply("iopub", "status", json!({"execution_state": "busy"}));
                        reply(
                            "iopub",
                            "error",
                            json!({"ename": ename, "evalue": evalue, "traceback": []}),
                        );
                        reply(
                            "shell",
                            "execute_reply",
                            json!({"status": "error", "ename": ename, "evalue": evalue, "traceback": [], "execution_count": 1}),
                        );
                        reply("iopub", "status", json!({"execution_state": "idle"}));
                    }
                    // Coupure après l'envoi : connexion fermée sans réponse.
                    Some(ExecOutcome::LostAfterSend) => break,
                    // Aucune réponse, connexion gardée jusqu'à sa fermeture
                    // par le client (délai expiré après l'envoi).
                    Some(ExecOutcome::Hung) => {
                        while let Ok(WsIn::Text(_)) = ws.recv().await {}
                        break;
                    }
                    Some(o @ (ExecOutcome::LostBeforeSend | ExecOutcome::KernelNotFound)) => {
                        violation(format!(
                            "issue {o:?} impossible après réception d'execute_request (programmer une panne de KernelChannels)"
                        ));
                        break;
                    }
                }
            }
            other => {
                violation(format!("message « {other} » non attendu"));
                break;
            }
        }
        let mut sent = true;
        for m in &out {
            if ws.send_text(m).await.is_err() {
                sent = false;
                break;
            }
        }
        if !sent {
            break;
        }
    }
    let mut s = lock(&state);
    let now = server_now(&s);
    if let Some(k) = s
        .runtimes
        .get_mut(&runtime_id)
        .and_then(|rt| rt.kernels.get_mut(&kernel_id))
    {
        *k = Some(now);
    }
}

/// Instant de départ conventionnel des horloges simulées des tests.
#[must_use]
pub fn test_epoch() -> UtcDateTime {
    UtcDateTime::from_unix_timestamp(1_796_976_000)
        .unwrap_or_else(|e| panic!("date de test invalide : {e}"))
}
