//! Services de l'application (lot 2b-2a) : connexion OAuth, client Colab,
//! catalogue et runtimes en lecture seule, consommation estimée en mémoire,
//! paramètres, diagnostic. Câblage repris de la CLI
//! (`crates/cli/src/main.rs` : `adapters`, `connect_for_doctor`), sans
//! Tauri : chaque commande IPC de [`crate::commands`] délègue ici, et les
//! tests appellent ces fonctions directement sur les faux de
//! `collabview-testkit`.
//!
//! - **Paresse** : le coffre, `AuthService` et le client Colab ne sont
//!   ouverts qu'au premier besoin, une seule fois même sous appels
//!   concurrents (`tokio::sync::OnceCell`) ; un échec n'est pas mémorisé
//!   (le coffre a pu être installé ou déverrouillé entre-temps). La cellule
//!   est remplacée quand `settings_save` change le client OAuth.
//! - **Artefact instrumenté lancé sans doublure** ([`Backend::NoServices`],
//!   ENF-TST-010) : aucun service réseau ni coffre ; les commandes qui en ont
//!   besoin rendent `TEST_BUILD_NO_SERVICES`.
//! - **Hors ligne** (ENF-RES-001) : le catalogue et la liste des runtimes
//!   gardent leur dernière lecture et son heure ; une relecture en échec
//!   rend ces données avec l'erreur (`stale`), jamais des données
//!   inventées.
//! - **Aucune écriture sur Colab** au jalon 2 : seuls `subscription`,
//!   `runtimespecs` et `runtimes.list` sont lus.
//! - Rien n'est journalisé qui contienne l'e-mail, un jeton ou l'URL
//!   d'autorisation (ENF-PRIV-007, ENF-SEC-001).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use collabview_auth::{
    AuthService, AuthSettings, ClientCredentials, LoginError, OAuthEndpoints, ScopeChoice,
};
use collabview_colab::{ClientConfig, ColabClient, ColabEndpoint, HttpFactory, contract};
use collabview_core::auth::{AuthError, AuthState, VaultError, VaultUnavailableCause};
use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{ColabError, RuntimeSpecKey};
use collabview_core::cost::{self, RateSource, RuntimeUsage};
use collabview_core::expiry::{self, ClockSkewCell, ExpirySource, RefreshExpiry};
use collabview_core::ports::{Clock, ColabControl, SecretVault};
use collabview_core::repo::UsageRepo;
use collabview_core::{ErrorKind, SecretString};
use collabview_engine::catalog::{self, Catalog, CatalogError};
use collabview_engine::config::{self, ConfigEdit, ConfigError, LoadedConfig, OAuthScopes};
use collabview_engine::doctor::{self, AuthSnapshot, CheckStatus, DoctorInputs};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, ErrorCode};
use crate::external::SystemOpener;
use crate::notices::{NoticeLevel, Notices};
use crate::pilot_host;
mod data;
mod pilot;
mod privacy;
mod projects;
mod runs;

pub use pilot::{CloseDecision, PilotInit, PilotSink};
pub use privacy::RunCollection;

use crate::views::{
    AuthStateView, AuthStatus, BalanceView, CatalogView, CheckLineView, CheckStatusView,
    ClientImportOutcome, ClientImportOutput, DoctorReport, EstimateView, ExpirySourceView,
    ExpiryView, OAuthScopesView, RateEntry, RateSourceView, RateView, RuntimeListView,
    RuntimeSpecView, RuntimeView, Settings, SettingsSaveInput, UsageSample, UsageSampleSource,
    UsageSummary,
};

/// Solde saisi maximal admis (borne d'entrée, EXF-IPC-001) : bien au-delà
/// des offres Colab connues (06 §3), en deçà de toute valeur absurde.
pub const BALANCE_MAX_CU: f64 = 1_000_000.0;

/// Adaptateurs réels ou doublures : coffre, points d'accès OAuth et Colab.
pub struct Adapters {
    /// Coffre des secrets.
    pub vault: Arc<dyn SecretVault>,
    /// Points d'accès OAuth.
    pub oauth: OAuthEndpoints,
    /// Point d'accès Colab.
    pub colab: ColabEndpoint,
}

/// Échec de la construction des adaptateurs.
#[derive(Debug, Clone)]
pub enum AdapterError {
    /// Coffre du système inutilisable (ENF-AUTH-004) : état
    /// `vault_unavailable`, pas une erreur de commande.
    Vault(VaultUnavailableCause),
    /// Autre échec (point d'accès refusé par la garde réseau…).
    Setup(String),
}

/// Fabrique des adaptateurs, appelée à l'ouverture paresseuse.
pub type AdapterFactory = Box<dyn Fn() -> Result<Adapters, AdapterError> + Send + Sync>;

/// Services disponibles.
pub enum Backend {
    /// Coffre et réseau, réels ou doublures sur 127.0.0.1.
    Live(AdapterFactory),
    /// Artefact instrumenté lancé sans `--test-*` : aucun service réseau ni
    /// coffre (ENF-TST-010, décision du 2026-12-11).
    NoServices,
}

/// Adaptateurs de production : coffre de Windows, Google et Colab. La
/// fabrique n'est appelée que dans `spawn_blocking`
/// ([`AppServices::build_adapters`]) : l'ouverture du coffre est bloquante.
#[cfg(not(feature = "test-fakes"))]
#[must_use]
pub fn backend_for(_fakes: &crate::startup::Fakes) -> Backend {
    Backend::Live(Box::new(|| {
        // Exception limitée à cet appel (revue du lot C) : la fabrique
        // n'est appelée que dans spawn_blocking (AppServices::build_adapters).
        #[expect(
            clippy::disallowed_methods,
            reason = "fabrique appelée seulement dans spawn_blocking (AppServices::build_adapters)"
        )]
        let vault = collabview_auth::KeyringVault::open()
            .map_err(|e| AdapterError::Vault(VaultUnavailableCause::of(&e)))?;
        Ok(Adapters {
            vault: Arc::new(vault),
            oauth: OAuthEndpoints::production(),
            colab: ColabEndpoint::production(),
        })
    }))
}

/// Artefact instrumenté : doublures `--test-*` (déjà vérifiées par
/// [`crate::startup::check_fakes`] : les trois ensemble, sur 127.0.0.1) ;
/// sans elles, aucun service (jamais le vrai Google, Colab ni coffre).
#[cfg(feature = "test-fakes")]
#[must_use]
pub fn backend_for(fakes: &crate::startup::Fakes) -> Backend {
    let (Some(colab), Some(oauth), Some(vault)) = (
        fakes.colab_url.clone(),
        fakes.oauth_url.clone(),
        fakes.vault.clone(),
    ) else {
        return Backend::NoServices;
    };
    Backend::Live(Box::new(move || {
        // Comme `KeyringVault::open` : un magasin absent ou verrouillé est
        // refusé à l'ouverture, qui sera retentée au besoin suivant (panne
        // levée : EXF-UI-004).
        let test_vault = collabview_auth::test_vault::TestVault::from_arg(&vault);
        test_vault
            .availability()
            .map_err(|e| AdapterError::Vault(VaultUnavailableCause::of(&e)))?;
        Ok(Adapters {
            vault: Arc::new(test_vault),
            oauth: OAuthEndpoints::loopback(&oauth)
                .map_err(|e| AdapterError::Setup(e.to_string()))?,
            colab: ColabEndpoint::loopback(&colab)
                .map_err(|e| AdapterError::Setup(e.to_string()))?,
        })
    }))
}

/// Destination de l'événement `auth://state` (08 §4).
pub trait AuthSink: Send + Sync {
    /// Émet l'état de connexion.
    ///
    /// # Errors
    /// Texte de l'échec d'émission.
    fn emit(&self, status: &AuthStatus) -> Result<(), String>;
}

/// Paramètres de construction des services.
pub struct ServicesInit {
    /// Fichier de configuration.
    pub config_path: PathBuf,
    /// Dossier de données (diagnostic).
    pub data_dir: PathBuf,
    /// Dossier de l'utilisateur, masqué en `~` par `doctor` (EXF-DIAG-002).
    pub home: Option<PathBuf>,
    /// Configuration chargée au démarrage, ou son erreur.
    pub config: Result<LoadedConfig, ConfigError>,
    /// Variables d'environnement de surcharge (`std::env::vars` hors tests).
    pub env: fn() -> Vec<(String, String)>,
    /// Services disponibles.
    pub backend: Backend,
    /// Horloge.
    pub clock: Arc<dyn Clock>,
    /// Délais, relances et limiteur du client Colab.
    pub colab_config: ClientConfig,
    /// Délai de chaque ligne de `doctor` ([`doctor::CHECK_TIMEOUT`]).
    pub doctor_timeout: std::time::Duration,
    /// Décalage local en vigueur à un instant (« jour local », 06 §3) :
    /// [`system_local_offset_at`] hors tests.
    pub local_offset_at: LocalOffsetAt,
    /// Renommage de la phase 2 de l'écriture de `config.toml`
    /// (`std::fs::rename` hors tests ; injecté en échec par les tests).
    pub config_rename: ConfigRename,
    /// Modes dégradés (ENF-ERR-003) : coffre indisponible, reconnexion
    /// nécessaire (EXF-UI-004), hors ligne (ENF-RES-001).
    pub notices: Arc<Notices>,
    /// Pilotage des runtimes (jalon 3) : base, identifiant d'installation,
    /// confirmations natives. `None` : services du jalon 2 seuls (tests qui
    /// ne portent pas sur le pilotage) ; l'application le fournit toujours.
    pub pilot: Option<pilot::PilotInit>,
}

/// Décalage horaire local en vigueur à un instant, ou le motif du refus.
pub type LocalOffsetAt = fn(time::OffsetDateTime) -> Result<time::UtcOffset, String>;

/// Renommage du fichier temporaire de configuration sur le fichier.
pub type ConfigRename = Arc<dyn Fn(&Path, &Path) -> std::io::Result<()> + Send + Sync + 'static>;

/// Décalage du système à l'instant `at` (règles du fuseau, heure d'été
/// comprise).
///
/// # Errors
/// Texte de l'erreur de `time` (décalage indéterminable).
pub fn system_local_offset_at(at: time::OffsetDateTime) -> Result<time::UtcOffset, String> {
    time::UtcOffset::local_offset_at(at).map_err(|e| e.to_string())
}

/// Connexion ouverte : service OAuth et client Colab.
struct Session {
    auth: Arc<AuthService>,
    colab: Arc<dyn ColabControl>,
    /// Sessions Jupyter des runtimes (sonde de démarrage, lecture unique
    /// d'EXF-RTM-010), sur le même client HTTP.
    sessions: Arc<dyn collabview_core::ports::RuntimeSessionFactory>,
    skew: Arc<ClockSkewCell>,
}

/// Échec de l'ouverture de la connexion.
enum Unavailable {
    /// Coffre inutilisable : état `vault_unavailable`.
    Vault(VaultUnavailableCause),
    /// Erreur à rendre telle quelle.
    Error(AppError),
}

impl Unavailable {
    fn into_error(self, cid: &str) -> AppError {
        match self {
            Self::Vault(cause) => {
                AppError::new(vault_cause_code(cause), ErrorKind::UserAction, cid)
            }
            Self::Error(e) => e,
        }
    }
}

/// Connexion en cours et résultat de la dernière action de connexion.
#[derive(Default)]
struct LoginSlot {
    /// Incrémenté à chaque connexion commencée ou annulée : une tâche
    /// d'une génération dépassée n'écrit plus rien.
    generation: u64,
    task: Option<LoginTask>,
    /// URL d'autorisation de la connexion en cours (jamais journalisée,
    /// jamais rendue par l'IPC ; `open_external(google_authorize)`).
    authorize_url: Option<String>,
    last_error: Option<AppError>,
    warnings: Vec<ErrorCode>,
}

/// Tâche de fond d'une connexion : signal d'annulation et attente de sa fin.
struct LoginTask {
    cancel: CancellationToken,
    handle: tokio::task::JoinHandle<()>,
}

/// Taille maximale du fichier JSON du client OAuth (quelques centaines
/// d'octets en pratique) : au-delà, refusé sans être lu (EXF-IPC-001).
pub const CLIENT_FILE_MAX_BYTES: u64 = 64 * 1024;

/// Taux effectifs `[rates]` et taux par défaut documentés (EXF-CST-001).
type RateTables = (BTreeMap<String, f64>, BTreeMap<String, f64>);

/// Runtime vu par `runtime_list`.
#[derive(Clone)]
struct Observed {
    key: RuntimeSpecKey,
    first_seen: UtcDateTime,
    last_seen: UtcDateTime,
    /// Présent dans la dernière lecture réussie.
    present: bool,
}

#[derive(Default)]
struct RuntimeBook {
    by_id: BTreeMap<String, Observed>,
    fetched_at: Option<UtcDateTime>,
}

/// Services de l'application.
pub struct AppServices {
    config_path: PathBuf,
    data_dir: PathBuf,
    home: Option<PathBuf>,
    env: fn() -> Vec<(String, String)>,
    config: Mutex<Arc<Result<LoadedConfig, ConfigError>>>,
    /// Fabrique des adaptateurs ; `None` : aucun service
    /// ([`Backend::NoServices`]). Partagée pour être appelée dans
    /// `spawn_blocking` (ENF-CNC-005).
    backend: Option<Arc<AdapterFactory>>,
    clock: Arc<dyn Clock>,
    colab_config: ClientConfig,
    doctor_timeout: std::time::Duration,
    local_offset_at: LocalOffsetAt,
    config_rename: ConfigRename,
    notices: Arc<Notices>,
    /// Soi-même, pour la tâche qui suit l'état de connexion (`auth://state`
    /// sur `reauth_required` et `vault_unavailable`).
    me: Weak<Self>,
    session: Mutex<Arc<OnceCell<Arc<Session>>>>,
    login: Mutex<LoginSlot>,
    /// Sérialise les actions de connexion (`auth_start_login`,
    /// `auth_cancel_login`, `auth_logout`, `auth_import_client_file`) :
    /// deux démarrages concurrents ne laissent jamais une écoute orpheline
    /// dont la fin tardive déferait (révocation) la connexion suivante.
    login_gate: tokio::sync::Mutex<()>,
    /// Sérialise les écritures de `config.toml` (fichier temporaire
    /// unique) et le remplacement de la configuration en mémoire ; tenu
    /// par l'import de la préparation au renommage (deux phases autour du
    /// coffre) : aucune écriture concurrente perdue.
    config_write: tokio::sync::Mutex<()>,
    sink: Mutex<Option<Arc<dyn AuthSink>>>,
    /// Génération du client OAuth : incrémentée quand l'import change de
    /// client. Une lecture Colab commencée sous une génération antérieure
    /// n'écrit rien dans les caches (données d'un autre compte possible).
    client_generation: AtomicU64,
    catalog: Mutex<Option<Catalog>>,
    runtimes: Mutex<RuntimeBook>,
    /// Pilotage des runtimes (jalon 3).
    pilot: pilot::PilotCell,
    /// Données locales : maintenance, récupération, suppression (jalon 4).
    data: data::DataCell,
    /// Reprise des collectes interrompues (ENF-RES-005, 2e revue du
    /// lot C) : faite une fois, au démarrage ou au premier besoin ; toute
    /// collecte l'attend (`privacy::recover_interrupted_collections`).
    collections_recovered: OnceCell<Result<usize, AppError>>,
    /// Abonnements à la sortie des runs (jalon 5, EXF-IPC-006).
    outputs: Arc<crate::output_hub::OutputHub>,
}

/// Verrou de l'état partagé ; empoisonné (panique d'un autre fil) : erreur
/// explicite `APP_STATE_POISONED`, aucune reprise silencieuse (02 §4).
///
/// # Errors
/// `APP_STATE_POISONED`.
pub fn lock_state<'a, T>(m: &'a Mutex<T>, cid: &str) -> Result<MutexGuard<'a, T>, AppError> {
    m.lock().map_err(|_| {
        tracing::error!(
            error_code = ErrorCode::AppStatePoisoned.as_str(),
            request_id = cid,
            "verrou de l'état de l'application empoisonné"
        );
        AppError::new(ErrorCode::AppStatePoisoned, ErrorKind::Fatal, cid)
    })
}

/// Erreur d'un code rendu par une autre crate. Un code hors registre est
/// un défaut (le test `enf_err_002_registry_*` l'interdit) : rendu comme
/// `UNREGISTERED_ERROR`, journalisé en `ERROR`, jamais remplacé par un
/// code voisin.
fn registered(code: &str, kind: ErrorKind, cid: &str) -> AppError {
    match ErrorCode::from_code(code) {
        Some(c) => AppError::new(c, kind, cid),
        None => {
            tracing::error!(
                request_id = cid,
                error_code = code,
                "code d'erreur hors registre"
            );
            AppError::new(ErrorCode::UnregisteredError, ErrorKind::Fatal, cid)
                .with_param("code", code)
        }
    }
}

fn vault_cause_code(cause: VaultUnavailableCause) -> ErrorCode {
    match cause {
        VaultUnavailableCause::Missing => ErrorCode::VaultUnavailable,
        VaultUnavailableCause::Locked => ErrorCode::VaultLocked,
        VaultUnavailableCause::Failed => ErrorCode::VaultError,
    }
}

fn vault_error_code(e: &VaultError) -> ErrorCode {
    match e {
        VaultError::Unavailable => ErrorCode::VaultUnavailable,
        VaultError::Locked => ErrorCode::VaultLocked,
        _ => ErrorCode::VaultError,
    }
}

/// Erreur de connexion OAuth (`collabview-auth`) ; le détail est sans
/// secret (ENF-SEC-001).
#[must_use]
pub fn login_error(e: &LoginError, cid: &str) -> AppError {
    registered(e.code(), e.kind(), cid).with_param("detail", &e.to_string())
}

/// Erreur d'un appel à Colab (04 §4). Le détail est sans jeton ni URL de
/// runtime (ENF-SEC-001) ; le `message` distant est masqué ici
/// (`gaiaID`, EXF-COL-001), et l'interface masque encore tout détail
/// affiché (EXF-UI-007).
#[must_use]
pub fn colab_error(e: &ColabError, cid: &str) -> AppError {
    let code = match e {
        ColabError::RateLimited => ErrorCode::ColabRateLimited,
        ColabError::FailedPrecondition { .. } => ErrorCode::ColabFailedPrecondition,
        ColabError::Unauthorized => ErrorCode::ColabUnauthorized,
        ColabError::Rejected { .. } => ErrorCode::ColabRejected,
        ColabError::PermissionDenied { .. } => ErrorCode::ColabPermissionDenied,
        ColabError::NotFound => ErrorCode::ColabNotFound,
        ColabError::Timeout => ErrorCode::Timeout,
        ColabError::Unavailable { .. } => ErrorCode::ColabUnavailable,
        ColabError::ContractViolation { .. } => ErrorCode::ColabContractViolation,
        ColabError::Auth(a) => match a {
            AuthError::ReauthRequired => ErrorCode::ReauthRequired,
            AuthError::NotConnected => ErrorCode::NotConnected,
            AuthError::NotConfigured => ErrorCode::NotConfigured,
            AuthError::Vault(v) => vault_error_code(v),
            AuthError::Unavailable => ErrorCode::OauthUnavailable,
            AuthError::Rejected(_) => ErrorCode::OauthRejected,
            AuthError::Protocol(_) => ErrorCode::OauthContractViolation,
            AuthError::IllegalTransition(_) => ErrorCode::IllegalTransition,
        },
    };
    let mut err = AppError::new(code, e.kind(), cid).with_param("detail", &e.to_string());
    // Détail brut repliable (EXF-UI-007) : `reason`, `message` distant
    // masqué (`gaiaID`, EXF-COL-001) et statut HTTP, quand Colab les donne.
    let http = |status: Option<u16>| status.map(|h| h.to_string());
    let extra: [(&str, Option<String>); 3] = match e {
        ColabError::FailedPrecondition { reason, message } => [
            ("reason", reason.clone()),
            ("message", message.as_ref().map(|m| m.masked())),
            ("http_status", None),
        ],
        ColabError::Rejected {
            http_status,
            status,
            reason,
            ..
        } => [
            ("reason", reason.clone()),
            ("status", status.clone()),
            ("http_status", http(*http_status)),
        ],
        ColabError::PermissionDenied { reason } => [
            ("reason", reason.clone()),
            ("status", None),
            ("http_status", None),
        ],
        ColabError::Unavailable { http_status } => [
            ("reason", None),
            ("status", None),
            ("http_status", http(*http_status)),
        ],
        _ => [("reason", None), ("status", None), ("http_status", None)],
    };
    for (name, value) in extra {
        if let Some(v) = value {
            err = err.with_param(name, &v);
        }
    }
    err
}

/// Codes d'une lecture de Colab qui signalent l'absence de réseau
/// (ENF-RES-001) : bandeau « hors ligne ».
const OFFLINE_CODES: [ErrorCode; 3] = [
    ErrorCode::ColabUnavailable,
    ErrorCode::Timeout,
    ErrorCode::OauthUnavailable,
];

/// Bandeaux de l'état de connexion (EXF-UI-004, ENF-RES-002).
const AUTH_NOTICE_CODES: [ErrorCode; 4] = [
    ErrorCode::VaultUnavailable,
    ErrorCode::VaultLocked,
    ErrorCode::VaultError,
    ErrorCode::ReauthRequired,
];

/// Le détail ne cite que le nom du fichier, jamais son dossier.
fn config_error(e: &ConfigError, cid: &str) -> AppError {
    registered(e.code(), e.kind(), cid).with_param("detail", &e.public_detail())
}

/// Tâche bloquante (fichiers) interrompue : panique, erreur explicite.
fn join_error(e: &tokio::task::JoinError, cid: &str) -> AppError {
    tracing::error!(request_id = cid, detail = %e, "tâche d'écriture interrompue");
    AppError::new(ErrorCode::AppStatePoisoned, ErrorKind::Fatal, cid)
        .with_param("detail", &e.to_string())
}

fn no_services(cid: &str) -> AppError {
    AppError::new(ErrorCode::TestBuildNoServices, ErrorKind::Fatal, cid)
}

fn client_file_invalid(cid: &str, detail: &str) -> AppError {
    AppError::new(ErrorCode::ClientFileInvalid, ErrorKind::UserAction, cid)
        .with_param("detail", detail)
}

/// Lit le fichier du client (taille bornée) ; aucun message ne reprend son
/// contenu ni son chemin (dossier personnel). **Bloquant** : appelé dans
/// `spawn_blocking` (ENF-CNC-005).
#[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
fn read_client_file(path: &Path, cid: &str) -> Result<ClientCredentials, AppError> {
    use std::io::Read as _;
    let io = |e: std::io::Error| {
        client_file_invalid(cid, &format!("fichier illisible ({:?})", e.kind()))
    };
    let file = std::fs::File::open(path).map_err(io)?;
    let mut bytes = Vec::new();
    file.take(CLIENT_FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() as u64 > CLIENT_FILE_MAX_BYTES {
        return Err(client_file_invalid(
            cid,
            "fichier de plus de 64 Kio : ce n'est pas un fichier de client OAuth",
        ));
    }
    // Le secret lu ne vit plus que dans `creds` (`SecretString`) ; la copie
    // brute est libérée aussitôt, comme `--client-file` de la CLI.
    ClientCredentials::from_google_json(&bytes).map_err(|e| login_error(&e, cid))
}

/// Défait une connexion obtenue après son annulation (`auth_cancel_login`
/// ou remplacement) : révocation puis suppression du jeton.
async fn undo_cancelled_login(auth: &AuthService, cid: &str) {
    match auth.logout().await {
        Ok(report) => tracing::info!(
            request_id = cid,
            op = "login_cancel",
            revoked = report.revoked,
            "connexion annulée pendant l'échange : défaite"
        ),
        Err(e) => tracing::error!(
            request_id = cid,
            op = "login_cancel",
            error_code = e.code(),
            "connexion annulée pendant l'échange : impossible à défaire"
        ),
    }
}

/// Millisecondes depuis l'époque Unix (UTC).
#[must_use]
pub fn epoch_ms(t: UtcDateTime) -> i64 {
    let ms = t.unix_timestamp_nanos() / 1_000_000;
    // Hors de ±292 millions d'années : impossible pour `UtcDateTime`
    // (années −9999 à 9999), donc la conversion réussit toujours.
    i64::try_from(ms).unwrap_or(if ms < 0 { i64::MIN } else { i64::MAX })
}

fn rate_view(rate: Option<(cost::CuRate, RateSource)>) -> Option<RateView> {
    rate.map(|(r, s)| RateView {
        cu_per_hour: r.cu_per_hour(),
        source: source_view(s),
    })
}

fn source_view(s: RateSource) -> RateSourceView {
    match s {
        RateSource::UnverifiedDefault => RateSourceView::UnverifiedDefault,
        RateSource::UserEntered => RateSourceView::UserEntered,
    }
}

fn estimate_view(e: cost::Estimate) -> EstimateView {
    EstimateView {
        known_cu: e.known_cu,
        unknown_rate_runtimes: e.unknown_rate_runtimes,
        minimum: e.minimum,
    }
}

/// Refus de [`local_day_window`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DayWindowError {
    /// Jour mal formé ou inexistant (`INVALID_INPUT`).
    Invalid(String),
    /// Décalage local indéterminable (`LOCAL_OFFSET_UNKNOWN`).
    Offset(String),
}

/// Fenêtre UTC `[début, fin)` du jour local `day` (`AAAA-MM-JJ`) : de
/// minuit local à minuit local du lendemain, chaque borne à son propre
/// décalage (`offset_at`) ; un jour de changement d'heure dure 23 h ou
/// 25 h.
///
/// # Errors
/// [`DayWindowError`].
pub fn local_day_window(
    day: &str,
    offset_at: LocalOffsetAt,
) -> Result<(UtcDateTime, UtcDateTime), DayWindowError> {
    let bad = || DayWindowError::Invalid(format!("jour AAAA-MM-JJ attendu : {day}"));
    let parts: Vec<&str> = day.split('-').collect();
    let [y, m, d] = parts.as_slice() else {
        return Err(bad());
    };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return Err(bad());
    }
    let num = |s: &str| -> Result<u16, DayWindowError> {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse().map_err(|_| bad())
        } else {
            Err(bad())
        }
    };
    let year = i32::from(num(y)?);
    let month =
        time::Month::try_from(u8::try_from(num(m)?).map_err(|_| bad())?).map_err(|_| bad())?;
    let dom = u8::try_from(num(d)?).map_err(|_| bad())?;
    let date = time::Date::from_calendar_date(year, month, dom)
        .map_err(|e| DayWindowError::Invalid(format!("jour AAAA-MM-JJ attendu : {day} : {e}")))?;
    let next = date
        .next_day()
        .ok_or_else(|| DayWindowError::Invalid(format!("jour hors bornes : {day}")))?;
    Ok((
        local_midnight(date, offset_at)?,
        local_midnight(next, offset_at)?,
    ))
}

/// Instant UTC de minuit local le jour `date` : le décalage est celui en
/// vigueur à cet instant (point fixe, atteint en deux tours au plus ;
/// sinon, minuit local n'existe pas : refus explicite).
fn local_midnight(
    date: time::Date,
    offset_at: LocalOffsetAt,
) -> Result<UtcDateTime, DayWindowError> {
    let midnight = time::PrimitiveDateTime::new(date, time::Time::MIDNIGHT);
    let mut offset = offset_at(midnight.assume_utc()).map_err(DayWindowError::Offset)?;
    for _ in 0..2 {
        let at = midnight.assume_offset(offset);
        let actual = offset_at(at).map_err(DayWindowError::Offset)?;
        if actual == offset {
            return Ok(at.to_utc());
        }
        offset = actual;
    }
    Err(DayWindowError::Offset(format!(
        "minuit local du {date} indéterminable (changement d'heure à minuit)"
    )))
}

impl AppServices {
    /// Services, sans rien ouvrir (ouverture paresseuse).
    #[must_use]
    pub fn new(init: ServicesInit) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            config_path: init.config_path,
            data_dir: init.data_dir,
            home: init.home,
            env: init.env,
            config: Mutex::new(Arc::new(init.config)),
            backend: match init.backend {
                Backend::Live(f) => Some(Arc::new(f)),
                Backend::NoServices => None,
            },
            clock: init.clock,
            colab_config: init.colab_config,
            doctor_timeout: init.doctor_timeout,
            local_offset_at: init.local_offset_at,
            config_rename: init.config_rename,
            notices: init.notices,
            me: me.clone(),
            session: Mutex::new(Arc::new(OnceCell::new())),
            login: Mutex::new(LoginSlot::default()),
            login_gate: tokio::sync::Mutex::new(()),
            config_write: tokio::sync::Mutex::new(()),
            sink: Mutex::new(None),
            client_generation: AtomicU64::new(0),
            catalog: Mutex::new(None),
            runtimes: Mutex::new(RuntimeBook::default()),
            pilot: pilot::PilotCell::new(init.pilot),
            data: data::DataCell::default(),
            collections_recovered: OnceCell::new(),
            outputs: Arc::new(crate::output_hub::OutputHub::new()),
        })
    }

    /// Branche l'événement `auth://state` (au `setup` de Tauri).
    ///
    /// # Errors
    /// `APP_STATE_POISONED`.
    pub fn attach_sink(&self, sink: Arc<dyn AuthSink>) -> Result<(), AppError> {
        *lock_state(&self.sink, "setup")? = Some(sink);
        Ok(())
    }

    fn config(&self, cid: &str) -> Result<Arc<Result<LoadedConfig, ConfigError>>, AppError> {
        Ok(Arc::clone(&*lock_state(&self.config, cid)?))
    }

    /// Configuration valide, ou `CONFIG_INVALID`/`CONFIG_IO`.
    fn valid_config(&self, cid: &str) -> Result<LoadedConfig, AppError> {
        match &*self.config(cid)? {
            Ok(c) => Ok(c.clone()),
            Err(e) => Err(config_error(e, cid)),
        }
    }

    /// Connexion ouverte au premier besoin, une seule fois.
    async fn connect(&self, cid: &str) -> Result<Arc<Session>, Unavailable> {
        let cell = Arc::clone(&*lock_state(&self.session, cid).map_err(Unavailable::Error)?);
        let session = cell
            .get_or_try_init(|| self.open_session(cid))
            .await
            .map(Arc::clone)?;
        self.pilot_after_connect(&session);
        Ok(session)
    }

    /// Construit les adaptateurs dans `spawn_blocking` : l'ouverture du
    /// coffre réel (et la lecture du coffre de test, un fichier) est
    /// bloquante (ENF-CNC-005). `None` : aucun service (artefact
    /// instrumenté sans doublures).
    ///
    /// # Errors
    /// Tâche interrompue (`APP_STATE_POISONED`).
    pub(super) async fn build_adapters(
        &self,
        cid: &str,
    ) -> Result<Option<Result<Adapters, AdapterError>>, AppError> {
        let Some(factory) = self.backend.clone() else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || factory())
            .await
            .map(Some)
            .map_err(|e| join_error(&e, cid))
    }

    async fn open_session(&self, cid: &str) -> Result<Arc<Session>, Unavailable> {
        let built = self.build_adapters(cid).await.map_err(Unavailable::Error)?;
        let Some(built) = built else {
            return Err(Unavailable::Error(no_services(cid)));
        };
        let config = self.valid_config(cid).map_err(Unavailable::Error)?;
        let adapters = built.map_err(|e| match e {
            AdapterError::Vault(cause) => {
                tracing::warn!(
                    request_id = cid,
                    op = "services_open",
                    "coffre du système inutilisable"
                );
                Unavailable::Vault(cause)
            }
            AdapterError::Setup(detail) => Unavailable::Error(
                AppError::new(ErrorCode::AuthSetup, ErrorKind::Fatal, cid)
                    .with_param("detail", &detail),
            ),
        })?;
        let scopes = match config.config.oauth.scopes {
            OAuthScopes::Full => ScopeChoice::Full,
            OAuthScopes::Readonly => ScopeChoice::Readonly,
        };
        let settings = AuthSettings::new(adapters.oauth, &config.config.oauth.client_id, scopes);
        let auth = AuthService::start(settings, adapters.vault, Arc::clone(&self.clock))
            .await
            .map_err(|e| Unavailable::Error(login_error(&e, cid)))?;
        let setup = |detail: String| {
            Unavailable::Error(
                AppError::new(ErrorCode::ColabSetup, ErrorKind::Fatal, cid)
                    .with_param("detail", &detail),
            )
        };
        let http =
            HttpFactory::new(&self.colab_config.timeouts).map_err(|e| setup(e.to_string()))?;
        let client = ColabClient::new(
            &http,
            adapters.colab,
            Arc::clone(&auth) as Arc<dyn collabview_core::ports::TokenProvider>,
            Arc::clone(&self.clock),
            self.colab_config,
        )
        .map_err(|e| setup(e.to_string()))?;
        let skew = client.clock_skew_cell();
        self.watch_auth_state(&auth);
        tracing::info!(
            request_id = cid,
            op = "services_open",
            state = auth.state().as_str(),
            "services ouverts"
        );
        let sessions = Arc::new(collabview_colab::JupyterSessionFactory::new(
            &http,
            self.colab_config,
        ));
        Ok(Arc::new(Session {
            auth,
            colab: Arc::new(client),
            sessions,
            skew,
        }))
    }

    async fn session(&self, cid: &str) -> Result<Arc<Session>, AppError> {
        self.connect(cid).await.map_err(|u| u.into_error(cid))
    }

    // --- Connexion (EXF-AUTH-008, 012, 017) ---

    fn status_of(
        &self,
        session: Option<&Session>,
        cause: Option<VaultUnavailableCause>,
        cid: &str,
    ) -> Result<AuthStatus, AppError> {
        let testing = match &*self.config(cid)? {
            Ok(c) => c.config.oauth.testing_project,
            Err(_) => false,
        };
        let slot = lock_state(&self.login, cid)?;
        let (state, email, scopes, expiry) = match session {
            Some(s) => {
                let expiry = expiry::refresh_expiry(
                    s.auth.refresh_token_expires_at(),
                    testing,
                    s.auth.login_at(),
                );
                (
                    s.auth.state(),
                    s.auth.account_email(),
                    s.auth.granted_scopes(),
                    expiry,
                )
            }
            None => (
                AuthState::VaultUnavailable(cause.unwrap_or(VaultUnavailableCause::Failed)),
                None,
                None,
                RefreshExpiry::Unknown,
            ),
        };
        self.sync_auth_notices(state);
        let (view, vault_cause) = match state {
            AuthState::NotConfigured => (AuthStateView::NotConfigured, None),
            AuthState::Disconnected => (AuthStateView::Disconnected, None),
            AuthState::Connected => (AuthStateView::Connected, None),
            AuthState::ReauthRequired => (AuthStateView::ReauthRequired, None),
            AuthState::VaultUnavailable(c) => (
                AuthStateView::VaultUnavailable,
                Some(match c {
                    VaultUnavailableCause::Missing => crate::views::VaultCauseView::Missing,
                    VaultUnavailableCause::Locked => crate::views::VaultCauseView::Locked,
                    VaultUnavailableCause::Failed => crate::views::VaultCauseView::Failed,
                }),
            ),
        };
        let testing_expiry = match expiry {
            RefreshExpiry::Known { at, source } => Some(ExpiryView {
                at: epoch_ms(at),
                source: match source {
                    ExpirySource::TokenResponse => ExpirySourceView::TokenResponse,
                    ExpirySource::TestingDeclared => ExpirySourceView::TestingDeclared,
                },
            }),
            RefreshExpiry::Unknown => None,
        };
        Ok(AuthStatus {
            state: view,
            vault_cause,
            account_email: email,
            scopes,
            testing_expiry,
            expiry_banner: expiry::expiry_banner_due(expiry, self.clock.now()),
            login_pending: slot.task.is_some(),
            login_error: slot.last_error.clone(),
            warnings: slot.warnings.clone(),
        })
    }

    /// Bandeaux de l'état de connexion (EXF-UI-004, ENF-RES-002) : coffre
    /// indisponible (code de sa cause) ou reconnexion nécessaire ; levés
    /// dès que l'état est autre. Un échec d'émission est déjà journalisé
    /// par [`Notices`] ; le mode reste lisible par `notice_list`.
    fn sync_auth_notices(&self, state: AuthState) {
        let active = match state {
            AuthState::VaultUnavailable(cause) => Some(vault_cause_code(cause)),
            AuthState::ReauthRequired => Some(ErrorCode::ReauthRequired),
            AuthState::NotConfigured | AuthState::Disconnected | AuthState::Connected => None,
        };
        for code in AUTH_NOTICE_CODES {
            let result = if active == Some(code) {
                self.notices
                    .raise(NoticeLevel::Error, code, BTreeMap::new())
            } else {
                self.notices.clear(code)
            };
            if let Err(e) = result {
                tracing::warn!(error_code = code.as_str(), detail = %e, "bandeau de connexion non annoncé");
            }
        }
    }

    /// Bandeau « hors ligne » (ENF-RES-001) : levé par une lecture de
    /// Colab réussie, activé par une lecture en échec faute de réseau.
    fn note_colab_read(&self, outcome: Result<(), ErrorCode>) {
        let result = match outcome {
            Ok(()) => self.notices.clear(ErrorCode::ColabUnavailable),
            Err(code) if OFFLINE_CODES.contains(&code) => self.notices.raise(
                NoticeLevel::Warn,
                ErrorCode::ColabUnavailable,
                BTreeMap::new(),
            ),
            Err(_) => return,
        };
        if let Err(e) = result {
            tracing::warn!(detail = %e, "bandeau hors ligne non annoncé");
        }
    }

    /// Suit l'état de la connexion ouverte : un passage en
    /// `reauth_required` ou `vault_unavailable`, décidé pendant un appel
    /// (rafraîchissement refusé, coffre perdu), est émis par `auth://state`
    /// (08 §4) avec son bandeau. La tâche s'arrête avec le service.
    fn watch_auth_state(&self, auth: &Arc<AuthService>) {
        let mut rx = auth.subscribe();
        let me = self.me.clone();
        let weak_auth = Arc::downgrade(auth);
        tokio::spawn(async move {
            while rx.changed().await.is_ok() {
                let state = *rx.borrow_and_update();
                // Garde-fous : chaque changement d'état est transmis au
                // pilotage (aveuglement, arrêt préventif, admission).
                if let (Some(services), Some(auth)) = (me.upgrade(), weak_auth.upgrade()) {
                    services.forward_auth(&auth);
                }
                if !matches!(
                    state,
                    AuthState::ReauthRequired | AuthState::VaultUnavailable(_)
                ) {
                    continue;
                }
                let Some(services) = me.upgrade() else { break };
                tracing::info!(
                    op = "auth_watch",
                    state = state.as_str(),
                    "état de connexion changé"
                );
                services.emit_state("auth_watch");
            }
        });
    }

    /// `auth_status` (08 §4).
    ///
    /// # Errors
    /// `TEST_BUILD_NO_SERVICES`, configuration refusée, échec d'ouverture.
    pub async fn auth_status(&self, cid: &str) -> Result<AuthStatus, AppError> {
        match self.connect(cid).await {
            Ok(s) => self.status_of(Some(&s), None, cid),
            Err(Unavailable::Vault(cause)) => self.status_of(None, Some(cause), cid),
            Err(Unavailable::Error(e)) => Err(e),
        }
    }

    /// `auth_start_login` (08 §4, décision du 2026-12-11) : commence la
    /// connexion et ouvre l'URL d'autorisation dans le navigateur du
    /// système par `opener` ; l'URL ne traverse jamais l'IPC (EXF-IPC-005).
    /// La connexion se termine en tâche de fond ; son résultat arrive par
    /// `auth://state` et `auth_status` (`login_error`, `warnings`). Une
    /// connexion déjà en cours est annulée et remplacée.
    ///
    /// # Errors
    /// Coffre (`VAULT_*`), `NOT_CONFIGURED`, écoute impossible…
    pub async fn auth_start_login(
        self: &Arc<Self>,
        opener: &(dyn SystemOpener + Sync),
        cid: &str,
    ) -> Result<AuthStatus, AppError> {
        let _gate = self.login_gate.lock().await;
        let session = self.session(cid).await?;
        self.abort_login(cid).await?;
        let pending = session
            .auth
            .begin_login()
            .await
            .map_err(|e| login_error(&e, cid))?;
        let url = pending.authorization_url().to_owned();
        let opened = opener.open_url(&url);
        {
            let mut slot = lock_state(&self.login, cid)?;
            slot.generation += 1;
            let generation = slot.generation;
            slot.authorize_url = Some(url);
            slot.last_error = None;
            slot.warnings.clear();
            if let Err(detail) = &opened {
                // Le navigateur ne s'est pas ouvert : la connexion reste en
                // cours, `open_external(google_authorize)` la rouvre.
                tracing::warn!(request_id = cid, detail = %detail, "navigateur du système non ouvert");
                slot.warnings.push(ErrorCode::OpenExternalFailed);
            }
            let this = Arc::clone(self);
            let auth = Arc::clone(&session.auth);
            let cid_task = cid.to_owned();
            let cancel = CancellationToken::new();
            let cancelled = cancel.clone();
            let handle = tokio::spawn(async move {
                // Annulation pendant l'attente : écoute fermée, rien d'écrit.
                let Some(result) = pending.finish_unless(cancelled.cancelled()).await else {
                    return;
                };
                let succeeded = result.is_ok();
                // Annulée (ou remplacée) pendant l'échange : l'échange est
                // allé jusqu'au bout (jamais de jeton à moitié écrit), la
                // connexion obtenue est défaite.
                if (cancelled.is_cancelled() || !this.login_finished(generation, result, &cid_task))
                    && succeeded
                {
                    undo_cancelled_login(&auth, &cid_task).await;
                }
            });
            slot.task = Some(LoginTask { cancel, handle });
        }
        tracing::info!(
            request_id = cid,
            op = "login_start",
            "connexion commencée dans le navigateur du système"
        );
        self.status_of(Some(&session), None, cid)
    }

    /// Enregistre le résultat d'une connexion ; `false` si elle a été
    /// annulée ou remplacée entre-temps (rien d'écrit).
    fn login_finished(
        &self,
        generation: u64,
        result: Result<collabview_auth::LoginOutcome, LoginError>,
        cid: &str,
    ) -> bool {
        let applied = match lock_state(&self.login, cid) {
            Err(_) => false,
            Ok(mut slot) if slot.generation == generation => {
                slot.task = None;
                slot.authorize_url = None;
                match result {
                    Ok(outcome) => {
                        tracing::info!(
                            request_id = cid,
                            op = "login_done",
                            warnings = outcome.warnings.len(),
                            "connexion terminée"
                        );
                        slot.warnings = outcome
                            .warnings
                            .iter()
                            .filter_map(|w| ErrorCode::from_code(w.code()))
                            .collect();
                        if slot.warnings.len() != outcome.warnings.len() {
                            tracing::error!(
                                request_id = cid,
                                "avertissement de connexion hors registre"
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            request_id = cid,
                            op = "login_done",
                            error_code = e.code(),
                            "connexion en échec"
                        );
                        slot.last_error = Some(login_error(&e, cid));
                    }
                }
                true
            }
            // Connexion annulée ou remplacée entre-temps : rien à écrire.
            Ok(_) => false,
        };
        if applied {
            self.emit_state(cid);
        }
        applied
    }

    /// Émet `auth://state` (sans attendre : l'état est en mémoire).
    fn emit_state(&self, cid: &str) {
        let sink = match lock_state(&self.sink, cid) {
            Ok(s) => s.clone(),
            Err(_) => return,
        };
        let Some(sink) = sink else { return };
        let session = match lock_state(&self.session, cid) {
            Ok(cell) => cell.get().cloned(),
            Err(_) => return,
        };
        let status = match self.status_of(session.as_deref(), None, cid) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(
                    request_id = cid,
                    error_code = e.code.as_str(),
                    "état de connexion illisible pour auth://state"
                );
                return;
            }
        };
        if let Err(e) = sink.emit(&status) {
            tracing::warn!(request_id = cid, detail = %e, "événement auth://state non émis");
        }
    }

    /// Annule la connexion en cours et attend la fin de sa tâche : à la
    /// sortie, l'écoute est fermée et l'état est définitif (déconnecté si
    /// l'annulation est arrivée pendant l'échange du code).
    async fn abort_login(&self, cid: &str) -> Result<bool, AppError> {
        let task = {
            let mut slot = lock_state(&self.login, cid)?;
            slot.generation += 1;
            slot.authorize_url = None;
            slot.task.take()
        };
        let Some(task) = task else {
            return Ok(false);
        };
        task.cancel.cancel();
        if let Err(e) = task.handle.await {
            tracing::error!(request_id = cid, detail = %e, "tâche de connexion interrompue");
            return Err(
                AppError::new(ErrorCode::AppStatePoisoned, ErrorKind::Fatal, cid)
                    .with_param("detail", &e.to_string()),
            );
        }
        tracing::info!(
            request_id = cid,
            op = "login_cancel",
            "connexion en cours annulée"
        );
        Ok(true)
    }

    /// URL d'autorisation de la connexion en cours, pour
    /// `open_external(google_authorize)` (EXF-IPC-005).
    ///
    /// # Errors
    /// `APP_STATE_POISONED`.
    pub fn authorize_url(&self, cid: &str) -> Result<Option<String>, AppError> {
        Ok(lock_state(&self.login, cid)?.authorize_url.clone())
    }

    /// `auth_cancel_login` (08 §4) : annule la connexion en cours (sans
    /// effet s'il n'y en a pas).
    ///
    /// # Errors
    /// Comme [`Self::auth_status`].
    pub async fn auth_cancel_login(&self, cid: &str) -> Result<AuthStatus, AppError> {
        let _gate = self.login_gate.lock().await;
        if self.abort_login(cid).await? {
            let mut slot = lock_state(&self.login, cid)?;
            slot.last_error = None;
            slot.warnings.clear();
        }
        self.auth_status(cid).await
    }

    /// `auth_logout` (08 §4, EXF-AUTH-013) : annule une connexion en
    /// cours, révoque puis supprime le jeton ; un échec de révocation est
    /// rendu en avertissement `REVOKE_FAILED` (lien `google_permissions`).
    ///
    /// # Errors
    /// Coffre, configuration, `TEST_BUILD_NO_SERVICES`.
    pub async fn auth_logout(&self, cid: &str) -> Result<AuthStatus, AppError> {
        let _gate = self.login_gate.lock().await;
        let session = self.session(cid).await?;
        self.abort_login(cid).await?;
        let report = session
            .auth
            .logout()
            .await
            .map_err(|e| login_error(&e, cid))?;
        {
            let mut slot = lock_state(&self.login, cid)?;
            slot.last_error = None;
            // EXF-AUTH-013 : jeton supprimé localement, révocation en échec.
            slot.warnings = if report.failure.is_some() {
                vec![ErrorCode::RevokeFailed]
            } else {
                Vec::new()
            };
        }
        let status = self.status_of(Some(&session), None, cid)?;
        self.emit_state(cid);
        Ok(status)
    }

    // --- Lecture seule de Colab (EXF-RTM-001, ENF-RES-001) ---

    fn rates(&self, cid: &str) -> Result<RateTables, AppError> {
        let config = self.valid_config(cid)?;
        let defaults = config::default_config().map_err(|e| config_error(&e, cid))?;
        Ok((config.config.rates, defaults.rates))
    }

    fn catalog_view(c: &Catalog, stale: Option<AppError>) -> CatalogView {
        CatalogView {
            subscription: c.tier.api_value().to_owned(),
            specs: c
                .specs
                .iter()
                .map(|s| RuntimeSpecView {
                    variant: s.key.variant.api_value().to_owned(),
                    accelerator: s.key.accelerator.clone(),
                    shape: s.key.shape.api_value().to_owned(),
                    eligible: s.eligible,
                    rate: rate_view(s.rate),
                })
                .collect(),
            fetched_at: epoch_ms(c.fetched_at),
            stale,
        }
    }

    /// `catalog_get { refresh }` (EXF-RTM-001, EXF-CST-001, ENF-RES-001).
    ///
    /// # Errors
    /// Erreur Colab sans catalogue en mémoire ; connexion ; configuration.
    pub async fn catalog_get(&self, refresh: bool, cid: &str) -> Result<CatalogView, AppError> {
        if !refresh && let Some(c) = &*lock_state(&self.catalog, cid)? {
            return Ok(Self::catalog_view(c, None));
        }
        let (rates, defaults) = self.rates(cid)?;
        let generation = self.client_generation.load(Ordering::SeqCst);
        let fetched = match self.connect(cid).await {
            Ok(s) => {
                catalog::fetch_catalog(s.colab.as_ref(), &rates, &defaults, self.clock.as_ref())
                    .await
                    .map_err(|e| match e {
                        CatalogError::Colab(c) => colab_error(&c, cid),
                        CatalogError::Rate { .. } => {
                            AppError::new(ErrorCode::ConfigInvalid, ErrorKind::UserAction, cid)
                                .with_param("detail", &e.to_string())
                        }
                    })
            }
            Err(u) => Err(u.into_error(cid)),
        };
        self.note_colab_read(fetched.as_ref().map(|_| ()).map_err(|e| e.code));
        let mut cache = lock_state(&self.catalog, cid)?;
        self.same_client(generation, "catalog_get", cid)?;
        match fetched {
            Ok(c) => {
                let view = Self::catalog_view(&c, None);
                *cache = Some(c);
                Ok(view)
            }
            Err(e) => match &*cache {
                Some(old) => {
                    tracing::warn!(
                        request_id = cid,
                        error_code = e.code.as_str(),
                        "catalogue non relu : dernière lecture rendue"
                    );
                    Ok(Self::catalog_view(old, Some(e)))
                }
                None => Err(e),
            },
        }
    }

    fn runtime_views(
        &self,
        book: &RuntimeBook,
        now: UtcDateTime,
        cid: &str,
    ) -> Result<Vec<RuntimeView>, AppError> {
        let (rates, defaults) = self.rates(cid)?;
        book.by_id
            .iter()
            .filter(|(_, o)| o.present)
            .map(|(id, o)| {
                let rate = cost::rate_for(&rates, &defaults, &o.key.accelerator).map_err(|e| {
                    AppError::new(ErrorCode::ConfigInvalid, ErrorKind::UserAction, cid)
                        .with_param("detail", &e.to_string())
                })?;
                let elapsed = cost::overlap(o.first_seen, now, o.first_seen, now);
                Ok(RuntimeView {
                    id: id.clone(),
                    variant: o.key.variant.api_value().to_owned(),
                    accelerator: o.key.accelerator.clone(),
                    shape: o.key.shape.api_value().to_owned(),
                    first_seen_at: epoch_ms(o.first_seen),
                    rate: rate_view(rate),
                    estimated_cu: rate.map(|(r, _)| cost::estimated_cu(r, elapsed)),
                    // Jalon 2 : aucun runtime créé par l'application, tous
                    // comptés depuis leur première observation (06 §3).
                    minimum: true,
                    pilot: None,
                })
            })
            .collect()
    }

    /// `runtime_list` (lecture seule, ENF-RES-001). Chaque runtime lu est
    /// noté avec l'heure de sa première observation (base du coût minimum,
    /// 06 §3), en mémoire seulement au jalon 2.
    ///
    /// # Errors
    /// Erreur Colab sans liste en mémoire ; connexion ; configuration.
    pub async fn runtime_list(&self, cid: &str) -> Result<RuntimeListView, AppError> {
        let generation = self.client_generation.load(Ordering::SeqCst);
        let listed = match self.connect(cid).await {
            Ok(s) => s
                .colab
                .list_runtimes()
                .await
                .map_err(|e| colab_error(&e, cid)),
            Err(u) => Err(u.into_error(cid)),
        };
        self.note_colab_read(listed.as_ref().map(|_| ()).map_err(|e| e.code));
        let now = self.clock.now();
        let mut book = lock_state(&self.runtimes, cid)?;
        self.same_client(generation, "runtime_list", cid)?;
        let stale = match listed {
            Ok(list) => {
                let ids: BTreeSet<String> = list
                    .iter()
                    .map(|r| r.name.id().as_str().to_owned())
                    .collect();
                for o in book.by_id.values_mut() {
                    o.present = false;
                }
                for r in &list {
                    let id = r.name.id().as_str().to_owned();
                    let entry = book.by_id.entry(id).or_insert_with(|| Observed {
                        key: r.spec.clone(),
                        first_seen: now,
                        last_seen: now,
                        present: true,
                    });
                    entry.last_seen = now;
                    entry.present = true;
                }
                book.fetched_at = Some(now);
                tracing::info!(
                    request_id = cid,
                    op = "runtime_list",
                    runtimes = ids.len(),
                    "runtimes lus"
                );
                None
            }
            Err(e) if book.fetched_at.is_some() => {
                tracing::warn!(
                    request_id = cid,
                    error_code = e.code.as_str(),
                    "runtimes non relus : dernière lecture rendue"
                );
                Some(e)
            }
            Err(e) => return Err(e),
        };
        let fetched_at = book.fetched_at.unwrap_or(now);
        // Hors ligne : la durée court jusqu'à la dernière lecture, pas au-delà
        // (le runtime a pu s'arrêter entre-temps).
        let horizon = if stale.is_some() { fetched_at } else { now };
        let mut items = self.runtime_views(&book, horizon, cid)?;
        drop(book);
        let (pilot, pilot_error) = self.attach_pilot(&mut items, cid)?;
        let total = u32::try_from(items.len()).unwrap_or(u32::MAX);
        Ok(RuntimeListView {
            items,
            next_cursor: None,
            total,
            fetched_at: epoch_ms(fetched_at),
            stale,
            pilot,
            pilot_error,
        })
    }

    // --- Consommation estimée (EXF-CST-001, 003 ; en mémoire, EXF-CST-005 au J4) ---

    fn usages(
        &self,
        now: UtcDateTime,
        cid: &str,
    ) -> Result<(Vec<RuntimeUsage>, BTreeSet<RateSourceView>), AppError> {
        let (rates, defaults) = self.rates(cid)?;
        let book = lock_state(&self.runtimes, cid)?;
        let mut sources = BTreeSet::new();
        let mut out = Vec::with_capacity(book.by_id.len());
        for o in book.by_id.values() {
            let rate = cost::rate_for(&rates, &defaults, &o.key.accelerator).map_err(|e| {
                AppError::new(ErrorCode::ConfigInvalid, ErrorKind::UserAction, cid)
                    .with_param("detail", &e.to_string())
            })?;
            if let Some((_, s)) = rate {
                sources.insert(source_view(s));
            }
            out.push(RuntimeUsage {
                rate: rate.map(|(r, _)| r),
                start: o.first_seen,
                end: if o.present { now } else { o.last_seen },
                minimum: true,
            });
        }
        Ok((out, sources))
    }

    /// `usage_summary { day }` : consommation estimée du jour local `day`
    /// (bornes à leur propre décalage, [`local_day_window`]) et solde estimé
    /// depuis la dernière saisie. Jour futur : consommation nulle.
    ///
    /// # Errors
    /// `INVALID_INPUT` (jour), `LOCAL_OFFSET_UNKNOWN`, configuration.
    pub async fn usage_summary(&self, day: &str, cid: &str) -> Result<UsageSummary, AppError> {
        let (from, to) = local_day_window(day, self.local_offset_at).map_err(|e| match e {
            DayWindowError::Invalid(d) => AppError::invalid_input(cid, &d),
            DayWindowError::Offset(d) => {
                tracing::error!(request_id = cid, detail = %d, "décalage horaire local illisible");
                AppError::new(ErrorCode::LocalOffsetUnknown, ErrorKind::Fatal, cid)
                    .with_param("detail", &d)
            }
        })?;
        let now = self.clock.now();
        let (usages, sources) = self.usages(now, cid)?;
        let consumed = if from >= now {
            cost::Estimate::default()
        } else {
            cost::estimate(&usages, from, to.min(now))
        };
        let daily_cap_cu = self.valid_config(cid)?.config.guards.daily_cap_cu;
        let latest = self.latest_balance(cid).await?;
        let balance = latest.map(|(entered, at)| {
            let b = cost::estimated_balance(entered, at, &usages, now);
            BalanceView {
                entered_cu: b.entered_cu,
                entered_at: epoch_ms(b.entered_at),
                consumed: estimate_view(b.consumed),
                remaining_cu: b.remaining_cu,
            }
        });
        Ok(UsageSummary {
            day: day.to_owned(),
            consumed: estimate_view(consumed),
            rate_sources: sources.into_iter().collect(),
            daily_cap_cu,
            balance,
        })
    }

    /// Dernière saisie du solde (`usage_sample` `manual`, EXF-CST-005) ;
    /// `None` : aucune saisie, ou services sans base (tests du jalon 2
    /// seulement, `ServicesInit::pilot` absent : il n'existe alors aucune
    /// saisie, par construction).
    ///
    /// # Errors
    /// Erreurs de la base.
    async fn latest_balance(&self, cid: &str) -> Result<Option<(f64, UtcDateTime)>, AppError> {
        if self.pilot_dirs().is_none() {
            return Ok(None);
        }
        let store = self.store(cid).await?;
        let page = collabview_core::repo::PageRequest::new(1, None)
            .map_err(|e| pilot_host::store_error(&e, cid))?;
        let latest = UsageRepo::list(&*store, page)
            .await
            .map_err(|e| pilot_host::store_error(&e, cid))?;
        latest
            .items
            .into_iter()
            .next()
            .map(|s| match s.balance_cu {
                Some(b) => Ok((b, s.taken_at)),
                // Une saisie manuelle porte toujours un solde (03 §4) : une
                // ligne sans solde est une donnée invalide, jamais ignorée.
                None => Err(
                    AppError::new(ErrorCode::DbInvalidValue, ErrorKind::Fatal, cid)
                        .with_param("detail", "usage_sample.balance_cu absent"),
                ),
            })
            .transpose()
    }

    /// `usage_record_balance { balance_cu }` : saisie manuelle du solde,
    /// historisée dans `usage_sample` (`manual`, EXF-CST-005, jalon 4).
    ///
    /// # Errors
    /// `INVALID_INPUT` hors de `[0, BALANCE_MAX_CU]` ou non fini ;
    /// `PILOT_UNAVAILABLE` sans base ; erreurs de la base.
    pub async fn usage_record_balance(
        &self,
        balance_cu: f64,
        cid: &str,
    ) -> Result<UsageSample, AppError> {
        if !balance_cu.is_finite() || !(0.0..=BALANCE_MAX_CU).contains(&balance_cu) {
            return Err(AppError::invalid_input(
                cid,
                "balance_cu : nombre fini entre 0 et 1000000 attendu",
            ));
        }
        let store = self.store(cid).await?;
        let sample = UsageRepo::add_manual(&*store, balance_cu)
            .await
            .map_err(|e| pilot_host::store_error(&e, cid))?;
        tracing::info!(
            request_id = cid,
            op = "usage_record_balance",
            "solde saisi (usage_sample manual)"
        );
        Ok(UsageSample {
            balance_cu,
            recorded_at: epoch_ms(sample.taken_at),
            source: UsageSampleSource::Manual,
        })
    }

    // --- Paramètres (EXF-CFG-005, EXF-AUTH-008, 012) ---

    fn settings_view(c: &LoadedConfig, cid: &str) -> Result<Settings, AppError> {
        let defaults = config::default_config().map_err(|e| config_error(&e, cid))?;
        let rates = c
            .config
            .rates
            .keys()
            .map(|acc| {
                let (rate, source) = cost::rate_for(&c.config.rates, &defaults.rates, acc)
                    .map_err(|e| {
                        AppError::new(ErrorCode::ConfigInvalid, ErrorKind::UserAction, cid)
                            .with_param("detail", &e.to_string())
                    })?
                    .ok_or_else(|| {
                        AppError::new(ErrorCode::ConfigInvalid, ErrorKind::UserAction, cid)
                            .with_param("detail", acc)
                    })?;
                Ok(RateEntry {
                    accelerator: acc.clone(),
                    cu_per_hour: rate.cu_per_hour(),
                    source: source_view(source),
                })
            })
            .collect::<Result<Vec<_>, AppError>>()?;
        Ok(Settings {
            client_id: c.config.oauth.client_id.clone(),
            scopes: match c.config.oauth.scopes {
                OAuthScopes::Full => OAuthScopesView::Full,
                OAuthScopes::Readonly => OAuthScopesView::Readonly,
            },
            testing_project: c.config.oauth.testing_project,
            rates,
            daily_cap_cu: c.config.guards.daily_cap_cu,
            session_cap_cu: c.config.guards.session_cap_cu,
            idle_timeout_min: c.config.guards.idle_timeout_min,
            env_overrides: c
                .sources()
                .iter()
                .filter(|(_, s)| **s == config::ValueSource::Env)
                .map(|(k, _)| k.clone())
                .collect(),
        })
    }

    /// Phase 1 de l'écriture de `config.toml` (validation, fichier
    /// temporaire vidé sur disque), hors du fil asynchrone.
    async fn prepare_config(
        &self,
        edits: Vec<ConfigEdit>,
        cid: &str,
    ) -> Result<config::PreparedSave, AppError> {
        let path = self.config_path.clone();
        let env = (self.env)();
        tokio::task::spawn_blocking(move || config::prepare_edits(&path, &edits, env))
            .await
            .map_err(|e| join_error(&e, cid))?
            .map_err(|e| config_error(&e, cid))
    }

    /// Phase 2 (renommage, hors du fil asynchrone) puis remplacement de la
    /// configuration en mémoire ; rend l'ancienne et la nouvelle.
    async fn commit_config(
        &self,
        prepared: config::PreparedSave,
        cid: &str,
    ) -> Result<(Arc<Result<LoadedConfig, ConfigError>>, LoadedConfig), AppError> {
        let rename = Arc::clone(&self.config_rename);
        let saved =
            tokio::task::spawn_blocking(move || prepared.commit_with(|from, to| rename(from, to)))
                .await
                .map_err(|e| join_error(&e, cid))?
                .map_err(|e| config_error(&e, cid))?;
        let old = std::mem::replace(
            &mut *lock_state(&self.config, cid)?,
            Arc::new(Ok(saved.clone())),
        );
        Ok((old, saved))
    }

    /// `settings_get` (08 §4).
    ///
    /// # Errors
    /// `CONFIG_INVALID`/`CONFIG_IO` si la configuration est refusée.
    pub fn settings_get(&self, cid: &str) -> Result<Settings, AppError> {
        Self::settings_view(&self.valid_config(cid)?, cid)
    }

    /// `settings_save` (EXF-CFG-005) : écriture atomique, commentaires
    /// conservés ; la configuration relue remplace celle en mémoire.
    /// Jalon 2 : `testing_project` seulement. Le client OAuth ne change que
    /// par [`Self::auth_import_client_file`] (geste natif, ENF-SEC-008).
    ///
    /// # Errors
    /// `INVALID_INPUT` (rien à modifier) ; `CONFIG_INVALID`/`CONFIG_IO`.
    pub async fn settings_save(
        &self,
        input: &SettingsSaveInput,
        cid: &str,
    ) -> Result<Settings, AppError> {
        let Some(testing) = input.testing_project else {
            return Err(AppError::invalid_input(cid, "aucune modification demandée"));
        };
        let _write = self.config_write.lock().await;
        let prepared = self
            .prepare_config(vec![ConfigEdit::TestingProject(testing)], cid)
            .await?;
        let (_, saved) = self.commit_config(prepared, cid).await?;
        Self::settings_view(&saved, cid)
    }

    /// Ouvre les services (coffre, client OAuth) sans rien faire d'autre :
    /// vérification préalable avant d'ouvrir le sélecteur de fichier natif.
    ///
    /// # Errors
    /// `TEST_BUILD_NO_SERVICES`, coffre (`VAULT_*`), configuration.
    pub async fn ensure_services(&self, cid: &str) -> Result<(), AppError> {
        self.session(cid).await.map(|_| ())
    }

    /// `auth_import_client_file` (EXF-AUTH-008, étape 6) : `path` est le
    /// fichier choisi dans le sélecteur **natif** (`None` : sélection
    /// annulée, ce n'est pas une erreur). Rust lit le fichier JSON du client
    /// « Desktop » ; le secret va au coffre, le `client_id` dans
    /// `config.toml` (écriture atomique, EXF-CFG-005). Le secret ne traverse
    /// jamais l'IPC (EXF-IPC-002). Seul chemin de changement du client OAuth
    /// (ENF-SEC-008) : un nouveau client annule une connexion en cours et
    /// ferme la connexion ouverte, dont le jeton (émis pour l'ancien client)
    /// est révoqué puis supprimé du coffre (`REVOKE_FAILED` en
    /// avertissement si la révocation échoue).
    ///
    /// # Errors
    /// `CLIENT_FILE_INVALID` (sans écho du contenu) ; coffre (`VAULT_*`) :
    /// configuration inchangée ; `CONFIG_*`.
    pub async fn auth_import_client_file(
        &self,
        path: Option<&Path>,
        cid: &str,
    ) -> Result<ClientImportOutput, AppError> {
        let Some(path) = path else {
            tracing::info!(
                request_id = cid,
                op = "client_import",
                "sélection du fichier annulée"
            );
            return Ok(ClientImportOutput {
                outcome: ClientImportOutcome::Cancelled,
                status: self.auth_status(cid).await?,
            });
        };
        let owned = path.to_path_buf();
        let request_id = cid.to_owned();
        let creds = tokio::task::spawn_blocking(move || read_client_file(&owned, &request_id))
            .await
            .map_err(|e| join_error(&e, cid))??;
        let edit = ConfigEdit::ClientId(creds.client_id.clone());
        edit.validate().map_err(|e| {
            let rule = match &e {
                ConfigError::InvalidValue { rule, .. } => *rule,
                _ => "valeur refusée",
            };
            client_file_invalid(cid, &format!("client_id du fichier refusé : {rule}"))
        })?;
        let _gate = self.login_gate.lock().await;
        let session = self.session(cid).await?;
        let write = self.config_write.lock().await;
        // Deux phases autour du coffre : configuration validée et fichier
        // temporaire écrit d'abord (un refus ne touche pas le coffre) ;
        // secret au coffre ; renommage enfin. Renommage en échec : l'ancien
        // secret est remis, la configuration n'a pas bougé.
        let prepared = self.prepare_config(vec![edit], cid).await?;
        let previous = session
            .auth
            .swap_client_secret(creds.client_secret)
            .await
            .map_err(|e| login_error(&e, cid))?;
        let (old, saved) = match self.commit_config(prepared, cid).await {
            Ok(done) => done,
            Err(e) => {
                return Err(self
                    .restore_after_failed_import(&session, previous, e, cid)
                    .await);
            }
        };
        drop(write);
        let changed = match &*old {
            Ok(old) => old.config.oauth.client_id != saved.config.oauth.client_id,
            Err(_) => true,
        };
        if changed {
            self.abort_login(cid).await?;
            // Le jeton au coffre appartient à l'ancien client : inutilisable
            // avec le nouveau, il est révoqué puis supprimé (EXF-AUTH-013).
            // La révocation ne touche que le couple ancien client + compte
            // (CONNAISSANCES), jamais le nouveau client.
            let logout = session.auth.logout().await;
            *lock_state(&self.session, cid)? = Arc::new(OnceCell::new());
            // Un nouveau client peut être un autre compte : rien de
            // l'ancien n'est plus servi, même hors ligne (au contraire de
            // `auth_logout`, qui garde le même client).
            self.client_generation.fetch_add(1, Ordering::SeqCst);
            *lock_state(&self.catalog, cid)? = None;
            *lock_state(&self.runtimes, cid)? = RuntimeBook::default();
            let report = logout.map_err(|e| login_error(&e, cid))?;
            let mut slot = lock_state(&self.login, cid)?;
            slot.last_error = None;
            slot.warnings = if report.failure.is_some() {
                vec![ErrorCode::RevokeFailed]
            } else {
                Vec::new()
            };
        }
        tracing::info!(
            request_id = cid,
            op = "client_import",
            client_changed = changed,
            "client OAuth importé"
        );
        let status = self.auth_status(cid).await?;
        self.emit_state(cid);
        Ok(ClientImportOutput {
            outcome: ClientImportOutcome::Imported,
            status,
        })
    }

    /// Refuse le résultat d'une lecture Colab commencée avant un changement
    /// de client (appelé sous le verrou du cache visé).
    fn same_client(&self, generation: u64, op: &str, cid: &str) -> Result<(), AppError> {
        if self.client_generation.load(Ordering::SeqCst) == generation {
            return Ok(());
        }
        tracing::warn!(
            request_id = cid,
            op,
            "client OAuth changé pendant la lecture : résultat écarté"
        );
        Err(
            AppError::new(ErrorCode::NotConnected, ErrorKind::UserAction, cid)
                .with_param("detail", "client OAuth changé pendant la lecture"),
        )
    }

    /// Renommage de l'import en échec : remet l'ancien secret au coffre et
    /// rend l'erreur ; si la restauration échoue aussi, l'erreur le dit
    /// (coffre et configuration désaccordés) et un ERROR est journalisé,
    /// sans secret.
    async fn restore_after_failed_import(
        &self,
        session: &Session,
        previous: Option<SecretString>,
        error: AppError,
        cid: &str,
    ) -> AppError {
        match session.auth.restore_client_secret(previous).await {
            Ok(()) => {
                tracing::warn!(
                    request_id = cid,
                    op = "client_import",
                    code = error.code.as_str(),
                    "configuration non enregistrée : ancien secret du client remis au coffre"
                );
                error
            }
            Err(restore) => {
                let restore_code = login_error(&restore, cid).code;
                tracing::error!(
                    request_id = cid,
                    op = "client_import",
                    code = error.code.as_str(),
                    restore_code = restore_code.as_str(),
                    "configuration non enregistrée et ancien secret du client non restauré au coffre"
                );
                let detail = error.params.get("detail").cloned().unwrap_or_default();
                error.with_param(
                    "detail",
                    &format!(
                        "{detail} ; ancien secret du client non restauré au coffre ({}) : \
                         réimporter le fichier du client",
                        restore_code.as_str()
                    ),
                )
            }
        }
    }

    // --- Diagnostic (EXF-DIAG-001) ---

    async fn doctor_connect(
        &self,
        client_id_configured: bool,
        cid: &str,
    ) -> Result<doctor::Connection, String> {
        match self.connect(cid).await {
            Ok(s) => Ok(doctor::Connection {
                auth: AuthSnapshot {
                    state: s.auth.state(),
                    client_id_configured,
                },
                colab: Some(Arc::clone(&s.colab)),
                skew: Arc::clone(&s.skew),
            }),
            Err(Unavailable::Vault(cause)) => Ok(doctor::Connection {
                auth: AuthSnapshot {
                    state: AuthState::VaultUnavailable(cause),
                    client_id_configured,
                },
                colab: None,
                skew: Arc::new(ClockSkewCell::new()),
            }),
            Err(Unavailable::Error(e)) => Err(format!(
                "{} : {}",
                e.code.as_str(),
                e.params.get("detail").map_or("", String::as_str)
            )),
        }
    }

    /// `doctor_run` (EXF-DIAG-001) : même diagnostic que la CLI, avec la
    /// version de la webview (`webview` : version, ou cause de l'échec de
    /// sa lecture).
    ///
    /// # Errors
    /// `APP_STATE_POISONED`.
    pub async fn doctor_run(
        &self,
        webview: Result<&str, &str>,
        cid: &str,
    ) -> Result<DoctorReport, AppError> {
        let config = self.config(cid)?;
        let connect: Option<doctor::ConnectFuture<'_>> = match &*config {
            Ok(c) => {
                let configured = !c.config.oauth.client_id.is_empty();
                Some(Box::pin(self.doctor_connect(configured, cid)))
            }
            Err(_) => None,
        };
        let report = doctor::run(DoctorInputs {
            version: env!("CARGO_PKG_VERSION"),
            webview: Some(webview),
            config: config.as_ref().as_ref(),
            data_dir: &self.data_dir,
            home: self.home.as_deref(),
            connect,
            data_dir_probe: doctor::probe_data_dir,
            contract_revision: contract::CONTRACT_REVISION,
            timeout: self.doctor_timeout,
            database: self.doctor_database_line().await,
        })
        .await;
        Ok(DoctorReport {
            exit_code: report.exit_code(),
            checks: report
                .checks
                .into_iter()
                .map(|c| CheckLineView {
                    id: c.id.to_owned(),
                    status: match c.status {
                        CheckStatus::Ok => CheckStatusView::Ok,
                        CheckStatus::Info => CheckStatusView::Info,
                        CheckStatus::Warn => CheckStatusView::Warn,
                        CheckStatus::Error => CheckStatusView::Error,
                        CheckStatus::NotApplicable => CheckStatusView::NotApplicable,
                    },
                    detail: c.detail,
                })
                .collect(),
        })
    }

    /// Fichier de configuration (diagnostic des tests).
    #[must_use]
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }
}
