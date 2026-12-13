//! Pilotage des runtimes dans les services (jalon 3) : composition et
//! commandes `runtime_create`, `runtime_stop`, `runtime_stop_all`,
//! `guard_cancel_countdown`, `guard_raise_cap` (08 §4), et fermeture de
//! l'application (ENF-CNC-002, ENF-CNC-003, EXF-RTM-030, EXF-RTM-031).
//!
//! Composition (02 §3, 06 §5) :
//! 1. la base (`collabview-store`) est ouverte une fois, au démarrage ; un
//!    échec est **définitif** pour ce lancement (base corrompue, trop
//!    récente, illisible) : bandeau rouge, et toute commande du pilotage rend
//!    l'erreur de la base. Une base en lecture seule est ouverte en lecture
//!    seule explicite (03 §4, ENF-RES-005) : bandeau rouge, et chaque
//!    écriture rend `DB_READ_ONLY` (le pilotage refuse alors toute action
//!    distante sans trace, sauf l'arrêt d'urgence et la fermeture, 06 §2) ;
//! 2. l'identifiant d'installation est lu ou créé (EXF-DAT-008) ;
//! 3. dès qu'une connexion est ouverte (coffre disponible), le pilotage
//!    relit la base (`Pilot::load`), démarre sous un superviseur, puis la
//!    réconciliation et les garde-fous tournent (06 §4, §5). Une connexion
//!    impossible (coffre verrouillé…) n'est pas définitive : le pilotage
//!    démarre à la première connexion ouverte ;
//! 4. à la fermeture : choix de l'utilisateur si un runtime `app` est actif,
//!    `StopAll(app_exit)` dans le budget de 20 s, puis `record_exit`
//!    (EXF-RTM-031) et arrêt du superviseur.
//!
//! Rien n'est écrit hors des dossiers injectés : la base est dans
//! [`PilotInit::data_dir`], l'identifiant dans [`PilotInit::config_dir`].

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use collabview_auth::AuthService;
use collabview_core::ErrorKind;
use collabview_core::RuntimeId;
use collabview_core::auth::AuthState;
use collabview_core::colab::{RuntimeSpecKey, Shape, Variant};
use collabview_core::expiry;
use collabview_core::ports::{Clock, ColabControl, UserConfirm};
use collabview_core::repo::StoreError;
use collabview_core::runtime::Origin;
use collabview_core::state::RuntimeState;
use collabview_engine::config::OAuthScopes;
use collabview_engine::pilot::{
    self as engine_pilot, BlindCause, Pilot, PilotPorts, PilotSettings, PilotSnapshot,
    RuntimeStatus, UnknownRun,
};
use collabview_engine::supervisor::Supervisor;
use collabview_store::Storage;
use tokio::sync::OnceCell;

use super::{AppServices, Session, epoch_ms, estimate_view, lock_state};
use crate::error::{AppError, ErrorCode};
use crate::notices::NoticeLevel;
use crate::pilot_host::{
    self, DialogLang, DialogPresenter, DialogText, EXIT_STOP_BUDGET, ExitChoice, SharedLang,
    SwitchColab,
};
use crate::pilot_views::{
    ClosureCostView, GuardAlert, PilotStatusView, StopAllView, StopOutcomeView, StopReport,
};
use crate::views::{RateSourceView, RateView, RuntimeView};

/// Paramètres du pilotage fournis par la racine de composition.
pub struct PilotInit {
    /// Dossier de configuration : fichier `installation-id` (EXF-DAT-008).
    pub config_dir: PathBuf,
    /// Dossier de données : `collabview.sqlite3`, `outputs.sqlite3`.
    pub data_dir: PathBuf,
    /// Confirmations natives (ENF-SEC-008).
    pub confirm: Arc<dyn UserConfirm>,
    /// Boîtes natives de la fermeture (ENF-CNC-002, EXF-RTM-030).
    pub presenter: Arc<dyn DialogPresenter>,
    /// Langue des boîtes natives et des textes de bandeau construits en
    /// Rust.
    pub lang: SharedLang,
}

/// Destination des événements `runtime://state` et `guard://alert`.
pub trait PilotSink: Send + Sync {
    /// Émet l'état d'un runtime.
    ///
    /// # Errors
    /// Texte de l'échec d'émission.
    fn runtime(&self, view: &RuntimeView) -> Result<(), String>;
    /// Émet une alerte de garde-fou.
    ///
    /// # Errors
    /// Texte de l'échec d'émission.
    fn alert(&self, alert: &GuardAlert) -> Result<(), String>;
}

/// Attente maximale des dernières références à la base à la sortie.
const STORE_CLOSE_WAIT: Duration = Duration::from_secs(2);

/// Base ouverte et identifiant d'installation.
struct Base {
    /// `None` une fois fermée, à la sortie (après `record_exit`).
    store: Mutex<Option<Arc<Storage>>>,
    installation: collabview_core::InstallationId,
    /// Ouverte en lecture seule explicite (ENF-RES-005).
    read_only: bool,
    /// Identifiant d'installation renouvelé alors que des données
    /// existaient (EXF-DAT-008).
    installation_reset: bool,
    /// Ouverture de `outputs.sqlite3` (EXF-DAT-026, EXF-DAT-027).
    outputs: collabview_store::OutputsOpening,
    /// Runs passés `output_lost` à l'ouverture.
    runs_marked_output_lost: u64,
}

impl Base {
    /// Base ouverte ; `DB_CLOSED` après sa fermeture à la sortie.
    fn storage(&self, cid: &str) -> Result<Arc<Storage>, AppError> {
        lock_state(&self.store, cid)?
            .clone()
            .ok_or_else(|| pilot_host::store_error(&StoreError::Closed, cid))
    }
}

/// Échec de la fermeture de la base : l'erreur, et si le store est resté
/// (ou a été remis) à sa place.
struct CloseFailure {
    error: AppError,
    store_kept: bool,
}

/// Store retiré de sa place le temps d'attendre ses dernières références.
/// Rendu à sa place à la destruction s'il n'a pas été pris en propre
/// ([`Self::try_own`]) : refus, annulation de l'attente ou panique ne
/// laissent jamais une base vide (`DB_CLOSED`).
struct Withdrawn<'a> {
    slot: &'a Mutex<Option<Arc<Storage>>>,
    store: Option<Arc<Storage>>,
    op: &'static str,
}

impl Withdrawn<'_> {
    /// Le store en propre s'il n'est plus tenu ailleurs.
    fn try_own(&mut self) -> Option<Storage> {
        let shared = self.store.take()?;
        match Arc::try_unwrap(shared) {
            Ok(owned) => Some(owned),
            Err(shared) => {
                self.store = Some(shared);
                None
            }
        }
    }

    /// Références encore tenues (journal).
    fn holders(&self) -> usize {
        self.store.as_ref().map_or(0, Arc::strong_count)
    }
}

impl Drop for Withdrawn<'_> {
    fn drop(&mut self) {
        if let Some(store) = self.store.take() {
            // Section critique sans panique possible.
            *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(store);
            tracing::warn!(
                op = self.op,
                "fermeture de la base non aboutie : base remise en place"
            );
        }
    }
}

/// Relance du pilotage arrêté par `release_base`, à la destruction, sauf
/// si la base a été libérée ([`Self::disarm`]).
struct PilotRestart<'a> {
    svc: &'a AppServices,
    op: &'static str,
    armed: bool,
}

impl PilotRestart<'_> {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for PilotRestart<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.svc.restart_pilot(self.op);
        }
    }
}

/// Pilotage démarré.
struct Host {
    pilot: Pilot,
    sup: tokio::sync::Mutex<Option<Supervisor>>,
    colab: Arc<SwitchColab>,
    /// Client de la connexion en cours (comparé à chaque connexion).
    current: Mutex<Arc<dyn ColabControl>>,
}

/// État du pilotage dans les services.
/// Cellule de la base : ouverte une fois, ou son erreur d'ouverture.
type BaseCell = Arc<OnceCell<Result<Arc<Base>, AppError>>>;

pub(super) struct PilotCell {
    init: Option<PilotInit>,
    /// Base ouverte une fois par lancement ; remplacée par une cellule vide
    /// seulement par la récupération d'une base corrompue (ENF-RES-006) ou
    /// la suppression des données (EXF-DAT-024), base fermée.
    base: Mutex<BaseCell>,
    /// Démarrage sérialisé.
    gate: tokio::sync::Mutex<()>,
    host: Mutex<Option<Arc<Host>>>,
    sink: Mutex<Option<Arc<dyn PilotSink>>>,
    /// Dernières vues émises, par runtime (`runtime://state`).
    emitted: Mutex<BTreeMap<String, RuntimeView>>,
    /// Nombre d'avis du pilotage déjà traités, et dernier `GuardEvent`
    /// annoncé (`guard://alert`).
    seen: Mutex<(usize, Option<collabview_core::guard::GuardEvent>)>,
    /// Fermeture engagée : les demandes suivantes sont ignorées, et
    /// aucune création n'est admise (choix en cours compris).
    exiting: std::sync::atomic::AtomicBool,
    /// Sortie décidée (arrêter ou laisser tourner) : le pilotage n'est
    /// plus jamais démarré ni relancé ; ses commandes rendent
    /// `PILOT_STOPPED` (décision du 2026-12-12).
    exited: std::sync::atomic::AtomicBool,
    /// Admission des créations (décision A du 2026-12-12, EXF-DAT-024) :
    /// fermée par la suppression des données ; créations en cours comptées.
    admission: Mutex<Admission>,
}

/// Admission des créations face à la suppression des données.
#[derive(Debug, Default)]
struct Admission {
    /// Suppressions des données engagées (après leur confirmation) : tant
    /// qu'il y en a une, aucune création n'est admise. Chacune la rend si
    /// elle est refusée ou échoue avant de supprimer quoi que ce soit (un
    /// compte, pas un drapeau : deux suppressions concurrentes ne se
    /// rouvrent pas l'une l'autre).
    closed_by: usize,
    /// Créations admises ici et pas encore terminées (`Admit` du pilotage
    /// fait ou à venir, `Commit` pas encore rendu) : comptées comme
    /// runtimes actifs par la suppression.
    in_flight: usize,
}

/// Création admise : retirée du compte des créations en cours quand
/// `runtime_create` se termine, quelle qu'en soit l'issue.
struct CreationTicket<'a>(&'a Mutex<Admission>);

impl Drop for CreationTicket<'_> {
    fn drop(&mut self) {
        // Section critique sans panique possible : l'état reste cohérent
        // même si un autre fil a paniqué en tenant le verrou.
        let mut a = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        a.in_flight = a.in_flight.saturating_sub(1);
    }
}

impl PilotCell {
    pub(super) fn new(init: Option<PilotInit>) -> Self {
        Self {
            init,
            base: Mutex::new(Arc::new(OnceCell::new())),
            gate: tokio::sync::Mutex::new(()),
            host: Mutex::new(None),
            sink: Mutex::new(None),
            emitted: Mutex::new(BTreeMap::new()),
            seen: Mutex::new((0, None)),
            exiting: std::sync::atomic::AtomicBool::new(false),
            exited: std::sync::atomic::AtomicBool::new(false),
            admission: Mutex::new(Admission::default()),
        }
    }

    /// Cellule de la base courante.
    fn base_cell(&self) -> Arc<OnceCell<Result<Arc<Base>, AppError>>> {
        Arc::clone(&self.base.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn host(&self) -> Option<Arc<Host>> {
        self.host
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Décision de la fermeture (ENF-CNC-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
    /// Fermer l'application.
    Exit,
    /// Garder la fenêtre ouverte (annulation).
    Keep,
}

fn unavailable(detail: &str, cid: &str) -> AppError {
    AppError::new(ErrorCode::PilotUnavailable, ErrorKind::Fatal, cid).with_param("detail", detail)
}

/// Réécrit la corrélation d'une erreur mémorisée pour l'appel courant.
fn for_call(mut e: AppError, cid: &str) -> AppError {
    cid.clone_into(&mut e.correlation_id);
    e
}

fn spec_key(
    input: &crate::pilot_views::SpecKeyInput,
    cid: &str,
) -> Result<RuntimeSpecKey, AppError> {
    // Valeurs brutes de l'API, y compris inconnues (EXF-COL-004) : le
    // pilotage vérifie ensuite que le type figure dans `runtimespecs`. Ici,
    // seules la longueur et les caractères sont bornés (EXF-IPC-001).
    for (field, value) in [
        ("variant", &input.variant),
        ("accelerator", &input.accelerator),
        ("shape", &input.shape),
    ] {
        if value.is_empty()
            || value.len() > 64
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(AppError::invalid_input(
                cid,
                &format!("spec_key.{field} : 1 à 64 caractères [A-Za-z0-9_-] attendus"),
            ));
        }
    }
    Ok(RuntimeSpecKey {
        variant: Variant::from_api_value(&input.variant),
        accelerator: input.accelerator.clone(),
        shape: Shape::from_api_value(&input.shape),
    })
}

fn runtime_id(raw: &str, cid: &str) -> Result<RuntimeId, AppError> {
    RuntimeId::parse(raw).map_err(|e| AppError::invalid_input(cid, &e.to_string()))
}

/// Runtime d'origine `app` encore facturé (ou en cours de création).
fn active_app(r: &RuntimeStatus) -> bool {
    r.record.origin == Origin::App
        && matches!(
            r.record.state,
            RuntimeState::Requested
                | RuntimeState::Starting
                | RuntimeState::Ready
                | RuntimeState::Busy
                | RuntimeState::Unreachable
                | RuntimeState::Stopping
        )
}

fn active(r: &RuntimeStatus) -> bool {
    matches!(
        r.record.state,
        RuntimeState::Requested
            | RuntimeState::Starting
            | RuntimeState::Ready
            | RuntimeState::Busy
            | RuntimeState::Unreachable
            | RuntimeState::Stopping
    )
}

impl AppServices {
    /// Branche `runtime://state` et `guard://alert` (au `setup` de Tauri).
    ///
    /// # Errors
    /// `APP_STATE_POISONED`.
    pub fn attach_pilot_sink(&self, sink: Arc<dyn PilotSink>) -> Result<(), AppError> {
        *lock_state(&self.pilot.sink, "setup")? = Some(sink);
        Ok(())
    }

    /// Ouvre la base et l'identifiant d'installation, une fois. Un échec
    /// est mémorisé (définitif pour ce lancement) et annoncé.
    async fn pilot_base(&self, cid: &str) -> Result<Arc<Base>, AppError> {
        let Some(init) = &self.pilot.init else {
            return Err(unavailable("pilotage non configuré", cid));
        };
        // Données supprimées (EXF-DAT-024) : jamais de base recréée.
        if self.data_wiped() {
            return Err(pilot_host::store_error(&StoreError::Closed, cid));
        }
        let cell = self.pilot.base_cell();
        let result = cell
            .get_or_init(|| async {
                let r = open_base(init, Arc::clone(&self.clock), cid).await;
                match &r {
                    Ok(base) => {
                        if base.read_only {
                            self.set_notice(
                                NoticeLevel::Error,
                                ErrorCode::DbReadOnly,
                                Some(BTreeMap::new()),
                            );
                        }
                        if base.installation_reset {
                            self.set_notice(
                                NoticeLevel::Warn,
                                ErrorCode::InstallationIdReset,
                                Some(BTreeMap::new()),
                            );
                        }
                        // Sorties perdues (EXF-DAT-026) ou recréées après
                        // corruption (EXF-DAT-027) : bandeau, sans écran
                        // bloquant.
                        let cause = match &base.outputs {
                            collabview_store::OutputsOpening::Existing => None,
                            collabview_store::OutputsOpening::Created => {
                                (base.runs_marked_output_lost > 0).then_some("missing")
                            }
                            collabview_store::OutputsOpening::RecreatedAfterCorruption {
                                ..
                            } => Some("corrupt"),
                        };
                        if let Some(cause) = cause {
                            super::data::output_lost_notice(
                                self,
                                cause,
                                base.runs_marked_output_lost,
                            );
                        }
                    }
                    Err(e) => {
                        tracing::error!(
                            request_id = cid,
                            op = "pilot_open",
                            error_code = e.code.as_str(),
                            "pilotage indisponible : base ou identifiant d'installation"
                        );
                        self.set_notice(NoticeLevel::Error, e.code, Some(e.params.clone()));
                    }
                }
                r
            })
            .await;
        result.clone().map_err(|e| for_call(e, cid))
    }

    /// Base ouverte (projets et prompts, jalon 4) : la même que celle du
    /// pilotage, ouverte une fois ; sans connexion à Google.
    ///
    /// # Errors
    /// Erreur d'ouverture mémorisée, `DB_CLOSED` après la sortie.
    pub(super) async fn store(&self, cid: &str) -> Result<Arc<Storage>, AppError> {
        self.pilot_base(cid).await?.storage(cid)
    }

    /// Identifiant de cette installation (EXF-DAT-008) : runtimes admis
    /// pour un run (07 §4.2, n° 8).
    ///
    /// # Errors
    /// Base ou identifiant indisponibles.
    pub(super) async fn installation_id(
        &self,
        cid: &str,
    ) -> Result<collabview_core::InstallationId, AppError> {
        Ok(self.pilot_base(cid).await?.installation.clone())
    }

    /// Port des confirmations natives (ENF-SEC-008).
    ///
    /// # Errors
    /// `PILOT_UNAVAILABLE` si l'application n'en fournit pas (tests du
    /// jalon 2 seulement).
    pub(super) fn confirm_port(&self, cid: &str) -> Result<Arc<dyn UserConfirm>, AppError> {
        self.pilot
            .init
            .as_ref()
            .map(|i| Arc::clone(&i.confirm))
            .ok_or_else(|| unavailable("confirmations natives non configurées", cid))
    }

    /// Ouvre la base au démarrage, puis démarre le pilotage si une
    /// connexion peut être ouverte (sinon : à la première connexion).
    pub async fn start_pilot(&self, cid: &str) {
        match self.ensure_pilot(cid).await {
            Ok(_) => {}
            Err(e) => tracing::warn!(
                request_id = cid,
                op = "pilot_start",
                error_code = e.code.as_str(),
                "pilotage non démarré"
            ),
        }
    }

    /// Pilotage démarré, ou démarré maintenant.
    async fn ensure_pilot(&self, cid: &str) -> Result<Arc<Host>, AppError> {
        if self.pilot.exited.load(std::sync::atomic::Ordering::SeqCst) {
            tracing::warn!(
                request_id = cid,
                op = "pilot",
                "sortie en cours : pilotage arrêté"
            );
            return Err(AppError::new(
                ErrorCode::PilotStopped,
                ErrorKind::Fatal,
                cid,
            ));
        }
        if let Some(h) = self.pilot.host() {
            return Ok(h);
        }
        let base = self.pilot_base(cid).await?;
        let _gate = self.pilot.gate.lock().await;
        if let Some(h) = self.pilot.host() {
            return Ok(h);
        }
        let Some(init) = &self.pilot.init else {
            return Err(unavailable("pilotage non configuré", cid));
        };
        let session = self.session(cid).await?;
        let config = self.valid_config(cid)?;
        let now = self.clock.now();
        let offset = (self.local_offset_at)(time::OffsetDateTime::from(now)).map_err(|d| {
            tracing::error!(request_id = cid, detail = %d, "décalage horaire local illisible");
            AppError::new(ErrorCode::LocalOffsetUnknown, ErrorKind::Fatal, cid)
                .with_param("detail", &d)
        })?;
        let settings =
            PilotSettings::from_config(&config.config, base.installation.clone(), offset);
        let store = base.storage(cid)?;
        let colab = Arc::new(SwitchColab::new(Arc::clone(&session.colab)));
        let ports = PilotPorts {
            colab: Arc::clone(&colab) as Arc<dyn ColabControl>,
            sessions: Arc::clone(&session.sessions),
            skew: Arc::clone(&session.skew),
            confirm: Arc::clone(&init.confirm),
            clock: Arc::clone(&self.clock),
            runtimes: store.clone(),
            guard_events: store.clone(),
            writes: store.clone(),
            app_state: store.clone(),
        };
        // Lecture seule (ENF-RES-005) : relecture sans écriture, pilotage en
        // mode dégradé explicite (06 §2, décision du 2026-12-12).
        let loaded = if base.read_only {
            Pilot::load_read_only(
                &ports,
                &settings,
                StoreError::ReadOnly {
                    file: collabview_store::MAIN_FILE,
                },
            )
            .await
        } else {
            Pilot::load(&ports, &settings).await
        };
        let start = loaded.map_err(|e| pilot_host::pilot_error(&e, cid))?;
        let mut sup = Supervisor::new();
        let pilot = Pilot::start(&mut sup, ports, settings, start);
        let status = self.pilot_auth(&session.auth, cid)?;
        pilot
            .set_auth(status)
            .map_err(|e| pilot_host::pilot_error(&e, cid))?;
        pilot.spawn_reconciler(&mut sup);
        pilot.spawn_cost_guard(&mut sup);
        let host = Arc::new(Host {
            pilot,
            sup: tokio::sync::Mutex::new(Some(sup)),
            colab,
            current: Mutex::new(Arc::clone(&session.colab)),
        });
        *self
            .pilot
            .host
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&host));
        self.watch_pilot(&host);
        tracing::info!(
            request_id = cid,
            op = "pilot_start",
            installation = base.installation.as_str(),
            "pilotage démarré"
        );
        Ok(host)
    }

    /// Après chaque ouverture de connexion : le pilotage prend le client de
    /// la connexion courante, ou démarre s'il ne tournait pas.
    pub(super) fn pilot_after_connect(&self, session: &Arc<Session>) {
        if self.pilot.init.is_none() {
            return;
        }
        if let Some(host) = self.pilot.host() {
            let mut current = host.current.lock().unwrap_or_else(PoisonError::into_inner);
            if !Arc::ptr_eq(&current, &session.colab) {
                *current = Arc::clone(&session.colab);
                host.colab.set(Arc::clone(&session.colab));
                drop(current);
                tracing::info!(op = "pilot_session", "pilotage : nouvelle connexion");
                self.forward_auth(&session.auth);
            }
            return;
        }
        if self.pilot.gate.try_lock().is_err() {
            return; // démarrage en cours
        }
        let Some(me) = self.me.upgrade() else { return };
        tokio::spawn(async move { me.start_pilot("pilot_after_connect").await });
    }

    /// État de connexion vu par les garde-fous.
    fn pilot_auth(
        &self,
        auth: &AuthService,
        cid: &str,
    ) -> Result<engine_pilot::AuthStatus, AppError> {
        let config = self.valid_config(cid)?;
        Ok(match auth.state() {
            AuthState::Connected => engine_pilot::AuthStatus::Connected {
                full: config.config.oauth.scopes == OAuthScopes::Full,
                expiry: expiry::refresh_expiry(
                    auth.refresh_token_expires_at(),
                    config.config.oauth.testing_project,
                    auth.login_at(),
                ),
            },
            AuthState::ReauthRequired => engine_pilot::AuthStatus::ReauthRequired,
            AuthState::NotConfigured | AuthState::Disconnected | AuthState::VaultUnavailable(_) => {
                engine_pilot::AuthStatus::Disconnected
            }
        })
    }

    /// Transmet l'état de connexion au pilotage (garde-fous aveugles,
    /// arrêt préventif, admission des créations).
    pub(super) fn forward_auth(&self, auth: &AuthService) {
        let Some(host) = self.pilot.host() else {
            return;
        };
        match self.pilot_auth(auth, "auth_watch") {
            Ok(status) => {
                if let Err(e) = host.pilot.set_auth(status) {
                    tracing::error!(op = "auth_watch", error = %e, "état de connexion non transmis au pilotage");
                }
            }
            Err(e) => tracing::error!(
                op = "auth_watch",
                error_code = e.code.as_str(),
                "état de connexion non transmis au pilotage"
            ),
        }
    }

    /// Suit l'instantané du pilotage : événements et bandeaux.
    fn watch_pilot(&self, host: &Arc<Host>) {
        let mut rx = host.pilot.subscribe();
        let me = self.me.clone();
        tokio::spawn(async move {
            loop {
                let snap = rx.borrow_and_update().clone();
                let Some(services) = me.upgrade() else { break };
                services.on_snapshot(&snap);
                drop(services);
                if rx.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    /// Active, remplace ou lève un bandeau.
    fn set_notice(
        &self,
        level: NoticeLevel,
        code: ErrorCode,
        params: Option<BTreeMap<String, String>>,
    ) {
        let result = match params {
            None => self.notices.clear(code),
            Some(p) => {
                let same = self
                    .notices
                    .snapshot()
                    .iter()
                    .any(|n| n.code == code && n.params == p);
                if same {
                    Ok(())
                } else {
                    self.notices
                        .clear(code)
                        .and_then(|()| self.notices.raise(level, code, p))
                }
            }
        };
        if let Err(e) = result {
            tracing::warn!(error_code = code.as_str(), detail = %e, "bandeau non annoncé");
        }
    }

    fn on_snapshot(&self, snap: &PilotSnapshot) {
        let lang = self
            .pilot
            .init
            .as_ref()
            .map_or(DialogLang::En, |i| i.lang.get());
        let one = |k: &str, v: String| Some(BTreeMap::from([(k.to_owned(), v)]));
        self.set_notice(
            NoticeLevel::Error,
            ErrorCode::StoreWriteFailed,
            snap.store_error.clone().and_then(|d| one("detail", d)),
        );
        let blind = snap.guards_blind.as_ref().map(|c| match c {
            BlindCause::NotConnected => pilot_host::translate(lang, "error.NOT_CONNECTED", &[])
                .unwrap_or_else(|e| {
                    tracing::error!(detail = %e, "traduction absente");
                    "NOT_CONNECTED".to_owned()
                }),
            BlindCause::ColabUnreachable(d) => d.clone(),
        });
        self.set_notice(
            NoticeLevel::Error,
            ErrorCode::GuardsBlind,
            blind.and_then(|c| one("cause", c)),
        );
        self.set_notice(
            NoticeLevel::Warn,
            ErrorCode::DailyCapReached,
            snap.daily_cap_reached.then(BTreeMap::new),
        );
        let unknown = snap
            .runtimes
            .iter()
            .filter(|r| active_app(r) && r.unknown_rate)
            .count();
        self.set_notice(
            NoticeLevel::Warn,
            ErrorCode::UnknownRateActive,
            (unknown > 0).then(|| BTreeMap::from([("count".to_owned(), unknown.to_string())])),
        );
        // Run inconnu en cours sur un runtime reclassé (EXF-RTM-010) :
        // arrêt à l'inactivité suspendu, arrêt proposé avec confirmation.
        let unknown_run: Vec<&str> = snap
            .runtimes
            .iter()
            .filter(|r| active(r) && r.unknown_run == UnknownRun::Running)
            .map(|r| r.record.id.as_str())
            .collect();
        self.set_notice(
            NoticeLevel::Warn,
            ErrorCode::UnknownRunActive,
            (!unknown_run.is_empty())
                .then(|| BTreeMap::from([("runtime_id".to_owned(), unknown_run.join(", "))])),
        );
        // Lecture des runs en échec sur un runtime dont l'arrêt à
        // l'inactivité reste suspendu (06 §5, décision du 2026-12-12) :
        // retiré quand le runtime n'est plus actif ou qu'une lecture réussit.
        let scan_failed: Vec<&str> = snap
            .runtimes
            .iter()
            .filter(|r| active(r) && r.unknown_run.signals_scan_failure(r.record.state))
            .map(|r| r.record.id.as_str())
            .collect();
        self.set_notice(
            NoticeLevel::Warn,
            ErrorCode::UnknownRunScanFailed,
            (!scan_failed.is_empty())
                .then(|| BTreeMap::from([("runtime_id".to_owned(), scan_failed.join(", "))])),
        );
        let discovered: Vec<&str> = snap
            .runtimes
            .iter()
            .filter(|r| r.record.origin == Origin::Discovered && active(r))
            .map(|r| r.record.id.as_str())
            .collect();
        self.set_notice(
            NoticeLevel::Warn,
            ErrorCode::RuntimeDiscovered,
            (!discovered.is_empty())
                .then(|| BTreeMap::from([("runtime_id".to_owned(), discovered.join(", "))])),
        );
        // Quota de l'API dépassé (ENF-RES-011) : heure de la prochaine
        // tentative de la réconciliation.
        self.set_notice(
            NoticeLevel::Warn,
            ErrorCode::ColabRateLimited,
            snap.rate_limited_until.map(pilot_host::rate_limited_params),
        );
        // Jupyter injoignable après les relances (ENF-RES-012, 03 §3.2).
        let unreachable: Vec<&str> = snap
            .runtimes
            .iter()
            .filter(|r| r.record.state == RuntimeState::Unreachable)
            .map(|r| r.record.id.as_str())
            .collect();
        self.set_notice(
            NoticeLevel::Warn,
            ErrorCode::RuntimeUnreachable,
            (!unreachable.is_empty())
                .then(|| BTreeMap::from([("runtime_id".to_owned(), unreachable.join(", "))])),
        );
        let closures = pilot_host::closure_costs(&snap.notices);
        if !closures.is_empty() {
            self.set_notice(
                NoticeLevel::Warn,
                ErrorCode::ClosureCost,
                Some(BTreeMap::from([(
                    "count".to_owned(),
                    closures.len().to_string(),
                )])),
            );
        }
        self.emit_pilot_events(snap, &closures);
    }

    fn emit_pilot_events(
        &self,
        snap: &PilotSnapshot,
        closures: &BTreeMap<String, ClosureCostView>,
    ) {
        let sink = self
            .pilot
            .sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(sink) = sink else { return };
        let views = match self.pilot_runtime_views(snap, closures, "pilot_watch") {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(
                    error_code = e.code.as_str(),
                    "vues des runtimes incalculables"
                );
                return;
            }
        };
        {
            let mut emitted = self
                .pilot
                .emitted
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for v in views {
                if emitted.get(&v.id) == Some(&v) {
                    continue;
                }
                if let Err(e) = sink.runtime(&v) {
                    tracing::warn!(detail = %e, "runtime://state non émis");
                }
                emitted.insert(v.id.clone(), v);
            }
        }
        let mut seen = self
            .pilot
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let start = match &seen.1 {
            None => 0,
            Some(last) => snap
                .events
                .iter()
                .rposition(|e| e == last)
                .map_or(0, |i| i + 1),
        };
        for e in &snap.events[start..] {
            let countdown_s = if e.kind == collabview_core::guard::GuardEventKind::CountdownStarted
            {
                e.runtime_id
                    .as_ref()
                    .and_then(|id| snap.runtime(id))
                    .and_then(|r| r.countdown)
                    .map(|c| c.remaining.as_secs())
            } else {
                None
            };
            if let Err(err) = sink.alert(&pilot_host::guard_alert(e, countdown_s)) {
                tracing::warn!(detail = %err, "guard://alert non émis");
            }
        }
        if let Some(last) = snap.events.last() {
            seen.1 = Some(last.clone());
        }
        seen.0 = snap.notices.len();
    }

    /// Vue IPC d'un runtime du pilotage (enregistrement seul).
    fn record_view(
        &self,
        r: &RuntimeStatus,
        closure: Option<&ClosureCostView>,
        defaults: &BTreeMap<String, f64>,
    ) -> RuntimeView {
        let rec = &r.record;
        let rate = rec.rate.map(|c| RateView {
            cu_per_hour: c.cu_per_hour(),
            // EXF-CST-001 : égal au défaut documenté → « défaut non vérifié ».
            source: if defaults
                .get(&rec.key.accelerator)
                .is_some_and(|d| (*d - c.cu_per_hour()).abs() < f64::EPSILON)
            {
                RateSourceView::UnverifiedDefault
            } else {
                RateSourceView::UserEntered
            },
        });
        RuntimeView {
            id: rec.id.as_str().to_owned(),
            variant: rec.key.variant.api_value().to_owned(),
            accelerator: rec.key.accelerator.clone(),
            shape: rec.key.shape.api_value().to_owned(),
            first_seen_at: epoch_ms(rec.first_seen_at),
            rate,
            estimated_cu: r.session_cu,
            minimum: rec.origin == Origin::Discovered,
            pilot: Some(pilot_host::runtime_pilot_view(r, closure)),
        }
    }

    fn pilot_runtime_views(
        &self,
        snap: &PilotSnapshot,
        closures: &BTreeMap<String, ClosureCostView>,
        cid: &str,
    ) -> Result<Vec<RuntimeView>, AppError> {
        let (_, defaults) = self.rates(cid)?;
        Ok(snap
            .runtimes
            .iter()
            .map(|r| self.record_view(r, closures.get(r.record.id.as_str()), &defaults))
            .collect())
    }

    /// Complète `runtime_list` avec le pilotage : état de chaque runtime
    /// lu chez Colab, et runtimes actifs du pilotage absents de la lecture
    /// (création en cours, liste en échec).
    pub(super) fn attach_pilot(
        &self,
        items: &mut Vec<RuntimeView>,
        cid: &str,
    ) -> Result<(Option<PilotStatusView>, Option<AppError>), AppError> {
        if self.pilot.init.is_none() {
            return Ok((None, None));
        }
        let Some(host) = self.pilot.host() else {
            let error = match self.pilot.base_cell().get() {
                Some(Err(e)) => for_call(e.clone(), cid),
                _ => unavailable("connexion jamais ouverte", cid),
            };
            return Ok((None, Some(error)));
        };
        let snap = host.pilot.snapshot();
        let closures = pilot_host::closure_costs(&snap.notices);
        let (_, defaults) = self.rates(cid)?;
        for item in items.iter_mut() {
            if let Some(r) = snap
                .runtimes
                .iter()
                .find(|r| r.record.id.as_str() == item.id)
            {
                item.pilot = Some(pilot_host::runtime_pilot_view(
                    r,
                    closures.get(r.record.id.as_str()),
                ));
                if r.record.origin == Origin::App {
                    // Coût depuis la demande (06 §3), pas depuis la première
                    // observation.
                    item.estimated_cu = r.session_cu;
                    item.minimum = false;
                }
            }
        }
        for r in &snap.runtimes {
            if (active(r) || closures.contains_key(r.record.id.as_str()))
                && !items.iter().any(|i| i.id == r.record.id.as_str())
            {
                items.push(self.record_view(r, closures.get(r.record.id.as_str()), &defaults));
            }
        }
        let lang = self
            .pilot
            .init
            .as_ref()
            .map_or(DialogLang::En, |i| i.lang.get());
        Ok((
            Some(PilotStatusView {
                verifying: !snap.first_reconcile_done,
                daily: estimate_view(snap.daily),
                daily_cap_reached: snap.daily_cap_reached,
                guards_blind: snap.guards_blind.as_ref().map(|c| match c {
                    BlindCause::NotConnected => {
                        pilot_host::translate(lang, "error.NOT_CONNECTED", &[])
                            .unwrap_or_else(|_| "NOT_CONNECTED".to_owned())
                    }
                    BlindCause::ColabUnreachable(d) => d.clone(),
                }),
                store_error: snap.store_error.clone(),
            }),
            None,
        ))
    }

    /// Vue d'un runtime du pilotage par identifiant.
    fn view_of(&self, host: &Host, id: &RuntimeId, cid: &str) -> Result<RuntimeView, AppError> {
        let snap = host.pilot.snapshot();
        let closures = pilot_host::closure_costs(&snap.notices);
        let (_, defaults) = self.rates(cid)?;
        let r = snap.runtime(id).ok_or_else(|| {
            AppError::new(ErrorCode::RuntimeUnknown, ErrorKind::UserAction, cid)
                .with_param("detail", id.as_str())
        })?;
        Ok(self.record_view(r, closures.get(id.as_str()), &defaults))
    }

    /// `runtime_create { spec_key }` (06 §2) : confirmations natives
    /// ouvertes par Rust (ENF-SEC-008), enregistrement `requested` avant le
    /// `POST` (EXF-RTM-002).
    ///
    /// # Errors
    /// `INVALID_INPUT`, refus du pilotage, confirmation refusée, Colab,
    /// base.
    pub async fn runtime_create(
        &self,
        input: &crate::pilot_views::SpecKeyInput,
        cid: &str,
    ) -> Result<RuntimeView, AppError> {
        let key = spec_key(input, cid)?;
        // Fermeture engagée (choix affiché ou sortie en cours) : une
        // création ne serait jamais supprimée (06 §2).
        if self.pilot.exiting.load(std::sync::atomic::Ordering::SeqCst) {
            tracing::warn!(
                request_id = cid,
                op = "runtime_create",
                "création refusée : fermeture en cours"
            );
            return Err(AppError::new(
                ErrorCode::PilotStopped,
                ErrorKind::Fatal,
                cid,
            ));
        }
        // Suppression des données engagée ou faite (décision A du
        // 2026-12-12) : refus avant toute confirmation ; sinon la création
        // est comptée jusqu'à sa fin par la suppression.
        let _ticket = self.admit_creation(cid)?;
        let host = self.ensure_pilot(cid).await?;
        let outcome = host
            .pilot
            .create_with_outcome(key)
            .await
            .map_err(|e| pilot_host::pilot_error(&e, cid))?;
        tracing::info!(
            request_id = cid,
            op = "runtime_create",
            runtime_id = outcome.id().as_str(),
            reused = matches!(outcome, engine_pilot::CreateOutcome::Reused(_)),
            "création demandée"
        );
        self.view_of(&host, outcome.id(), cid)
    }

    /// `runtime_stop { runtime_id }` : confirmation native pour un runtime
    /// `discovered` (EXF-RTM-008).
    ///
    /// # Errors
    /// `INVALID_INPUT`, runtime inconnu ou terminé, confirmation refusée,
    /// base.
    pub async fn runtime_stop(&self, raw_id: &str, cid: &str) -> Result<RuntimeView, AppError> {
        let id = runtime_id(raw_id, cid)?;
        let host = self.ensure_pilot(cid).await?;
        host.pilot
            .stop(&id)
            .await
            .map_err(|e| pilot_host::pilot_error(&e, cid))?;
        self.view_of(&host, &id, cid)
    }

    /// `runtime_stop_all { include_discovered }` (EXF-CST-014) : arrêt
    /// d'urgence des runtimes `app` sans confirmation, puis, si demandé, des
    /// `discovered`, chacun après sa confirmation native (EXF-RTM-008).
    /// L'arrêt d'urgence ne dépend pas d'une connexion ouverte à l'instant :
    /// il part sur le pilotage déjà démarré.
    ///
    /// # Errors
    /// Pilotage indisponible ou arrêté.
    pub async fn runtime_stop_all(
        &self,
        include_discovered: bool,
        cid: &str,
    ) -> Result<StopAllView, AppError> {
        // Sortie décidée : la fermeture arrête elle-même ce qui doit l'être.
        let host = self.ensure_pilot(cid).await?;
        let report = host
            .pilot
            .emergency_stop()
            .await
            .map_err(|e| pilot_host::pilot_error(&e, cid))?;
        let mut view = pilot_host::stop_all_view(&report, cid);
        if let Some(e) = &report.store_error {
            tracing::error!(
                request_id = cid,
                op = "runtime_stop_all",
                error = %e,
                "arrêt d'urgence : écriture en base refusée, suppressions parties quand même"
            );
        }
        if include_discovered {
            let discovered = std::mem::take(&mut view.discovered);
            for raw in discovered {
                let id = runtime_id(&raw, cid)?;
                let report = match host.pilot.stop(&id).await {
                    Ok(()) => StopReport {
                        runtime_id: raw,
                        outcome: StopOutcomeView::Stopping,
                        error: None,
                    },
                    Err(e) => {
                        let error = pilot_host::pilot_error(&e, cid);
                        if error.code != ErrorCode::NotConfirmed {
                            view.discovered.push(raw.clone());
                        }
                        StopReport {
                            runtime_id: raw,
                            outcome: StopOutcomeView::Failed,
                            error: Some(error),
                        }
                    }
                };
                view.results.push(report);
            }
        }
        Ok(view)
    }

    /// `ui_set_lang { lang }` (ENF-I18N-001) : langue choisie dans
    /// l'interface, suivie par les boîtes natives.
    ///
    /// # Errors
    /// Pilotage non configuré (`PILOT_UNAVAILABLE`).
    pub fn ui_set_lang(&self, lang: DialogLang, cid: &str) -> Result<(), AppError> {
        let Some(init) = &self.pilot.init else {
            return Err(unavailable("pilotage non configuré", cid));
        };
        init.lang.set(lang);
        tracing::info!(
            request_id = cid,
            op = "ui_set_lang",
            lang = lang.code(),
            "langue des boîtes natives"
        );
        Ok(())
    }

    /// `guard_cancel_countdown { runtime_id }` (EXF-CST-010).
    ///
    /// # Errors
    /// Aucun compte à rebours annulable, runtime inconnu, base.
    pub async fn guard_cancel_countdown(
        &self,
        raw_id: &str,
        cid: &str,
    ) -> Result<RuntimeView, AppError> {
        let id = runtime_id(raw_id, cid)?;
        let host = self.ensure_pilot(cid).await?;
        host.pilot
            .cancel_countdown(&id)
            .await
            .map_err(|e| pilot_host::pilot_error(&e, cid))?;
        self.view_of(&host, &id, cid)
    }

    /// `guard_raise_cap { runtime_id, new_cap_cu }` (EXF-CST-012) :
    /// confirmation native, plafond enregistré.
    ///
    /// # Errors
    /// `INVALID_INPUT` (plafond non fini ou pas au-dessus du courant),
    /// confirmation refusée, base.
    pub async fn guard_raise_cap(
        &self,
        raw_id: &str,
        new_cap_cu: f64,
        cid: &str,
    ) -> Result<RuntimeView, AppError> {
        let id = runtime_id(raw_id, cid)?;
        if !new_cap_cu.is_finite() || new_cap_cu <= 0.0 {
            return Err(AppError::invalid_input(
                cid,
                "plafond fini et positif attendu",
            ));
        }
        let host = self.ensure_pilot(cid).await?;
        host.pilot
            .raise_session_cap(&id, new_cap_cu)
            .await
            .map_err(|e| pilot_host::pilot_error(&e, cid))?;
        self.view_of(&host, &id, cid)
    }

    /// Demande de fermeture (ENF-CNC-002, ENF-CNC-003, EXF-RTM-030,
    /// EXF-RTM-031). Une seule fermeture est menée ; une demande pendant
    /// qu'elle se déroule est ignorée (`Keep`).
    pub async fn close_request(&self) -> CloseDecision {
        use std::sync::atomic::Ordering;
        if self.pilot.exiting.swap(true, Ordering::SeqCst) {
            return CloseDecision::Keep;
        }
        let decision = self.close_flow().await;
        if decision == CloseDecision::Keep {
            self.pilot.exiting.store(false, Ordering::SeqCst);
        }
        decision
    }

    async fn close_flow(&self) -> CloseDecision {
        let cid = "app_exit";
        let Some(host) = self.pilot.host() else {
            self.pilot
                .exited
                .store(true, std::sync::atomic::Ordering::SeqCst);
            // Sans pilotage (pas de connexion), l'état des runtimes est
            // inconnu : aucun choix possible, avertissement journalisé.
            tracing::warn!(
                op = "app_exit",
                "fermeture sans pilotage démarré : des runtimes ont pu rester actifs sur Colab"
            );
            self.close_store().await;
            return CloseDecision::Exit;
        };
        let Some(init) = &self.pilot.init else {
            return CloseDecision::Exit;
        };
        let snap = host.pilot.snapshot();
        let active: Vec<&RuntimeStatus> = snap.runtimes.iter().filter(|r| active_app(r)).collect();
        if !active.is_empty() {
            let choice = match exit_text(init.lang.get(), active.len()) {
                Ok(text) => init.presenter.choose_exit(text).await,
                Err(e) => Err(e),
            };
            match choice {
                Ok(ExitChoice::Cancel) => {
                    tracing::info!(op = "app_exit", "fermeture annulée par l'utilisateur");
                    return CloseDecision::Keep;
                }
                Ok(ExitChoice::Stop) => {
                    self.pilot
                        .exited
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    tracing::info!(
                        op = "app_exit",
                        runtimes = active.len(),
                        "fermeture : arrêt des runtimes"
                    );
                    match host.pilot.stop_all_for_exit(EXIT_STOP_BUDGET).await {
                        Ok(report) => {
                            let view = pilot_host::stop_all_view(&report, cid);
                            let failed = view
                                .results
                                .iter()
                                .filter(|r| {
                                    matches!(
                                        r.outcome,
                                        StopOutcomeView::Failed | StopOutcomeView::TimedOut
                                    )
                                })
                                .count();
                            tracing::info!(
                                op = "app_exit",
                                results = view.results.len(),
                                failed,
                                store_error = view.store_error.is_some(),
                                "fermeture : rapport d'arrêt"
                            );
                        }
                        Err(e) => {
                            tracing::error!(op = "app_exit", error = %e, "fermeture : arrêt des runtimes impossible")
                        }
                    }
                }
                Ok(ExitChoice::LeaveRunning) => {
                    self.pilot
                        .exited
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    tracing::warn!(
                        op = "app_exit",
                        runtimes = active.len(),
                        "fermeture : runtimes laissés actifs"
                    );
                    match leave_text(init.lang.get(), &active) {
                        Ok(text) => {
                            if let Err(e) = init.presenter.inform(text).await {
                                tracing::error!(op = "app_exit", detail = %e, "rappel du coût horaire non affiché");
                            }
                        }
                        Err(e) => {
                            tracing::error!(op = "app_exit", detail = %e, "rappel du coût horaire introuvable")
                        }
                    }
                }
                Err(e) => {
                    // Aucun choix par défaut silencieux (ENF-CNC-002) : la
                    // fenêtre reste ouverte.
                    tracing::error!(op = "app_exit", detail = %e, "boîte de fermeture indisponible : fermeture annulée");
                    return CloseDecision::Keep;
                }
            }
        }
        self.pilot
            .exited
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Err(e) = host.pilot.record_exit().await {
            tracing::error!(op = "app_exit", error = %e, "heure de fermeture non enregistrée : coût de la fermeture inconnu au prochain démarrage");
        }
        if let Some(sup) = host.sup.lock().await.take() {
            let report = sup
                .shutdown(collabview_engine::supervisor::SHUTDOWN_GRACE)
                .await;
            if !report.is_clean() {
                tracing::error!(op = "app_exit", report = ?report, "arrêt des tâches de fond incomplet");
            }
        }
        drop(host);
        self.close_store().await;
        CloseDecision::Exit
    }

    /// Fermeture explicite de la base à la sortie, après `record_exit`
    /// (point de contrôle WAL). Le pilotage est retiré d'abord ; les
    /// références encore tenues (commande en vol) sont attendues, bornées
    /// par [`STORE_CLOSE_WAIT`]. Échec : `ERROR`, jamais ignoré en silence.
    async fn close_store(&self) {
        if let Err(e) = self.close_store_for("app_exit").await {
            tracing::error!(
                op = "app_exit",
                error_code = e.code.as_str(),
                "fermeture de la base en échec"
            );
        }
    }

    /// Ferme la base ouverte : pilotage retiré, références attendues
    /// ([`STORE_CLOSE_WAIT`]), fermeture explicite. Base jamais ouverte :
    /// rien à faire.
    ///
    /// # Errors
    /// `DB_LOCKED` si la base est encore tenue ; erreur de fermeture.
    async fn close_store_for(&self, op: &'static str) -> Result<(), AppError> {
        self.close_store_inner(op).await.map_err(|f| f.error)
    }

    /// [`Self::close_store_for`], en disant si la base est restée en place.
    /// Le store est retiré de sa place le temps d'attendre ses dernières
    /// références (aucune nouvelle prise pendant l'attente), mais il y est
    /// **remis** si la fermeture n'aboutit pas : base encore tenue
    /// (`DB_LOCKED`), ou attente annulée ([`Withdrawn`]). Seul un échec de
    /// la fermeture elle-même (store consommé) le laisse hors de sa place.
    async fn close_store_inner(&self, op: &'static str) -> Result<(), CloseFailure> {
        if let Ok(mut h) = lock_state(&self.pilot.host, op) {
            h.take();
        }
        let cell = self.pilot.base_cell();
        let Some(Ok(base)) = cell.get() else {
            return Ok(());
        };
        let taken = match lock_state(&base.store, op) {
            Ok(mut s) => s.take(),
            Err(e) => {
                return Err(CloseFailure {
                    error: e,
                    store_kept: true,
                });
            }
        };
        let Some(store) = taken else {
            return Ok(());
        };
        let mut withdrawn = Withdrawn {
            slot: &base.store,
            store: Some(store),
            op,
        };
        let deadline = tokio::time::Instant::now() + STORE_CLOSE_WAIT;
        let storage = loop {
            if let Some(s) = withdrawn.try_own() {
                break s;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::error!(
                    op,
                    holders = withdrawn.holders(),
                    "base encore tenue : fermeture explicite impossible, base remise en place"
                );
                drop(withdrawn);
                return Err(CloseFailure {
                    error: pilot_host::store_error(&StoreError::Locked, op),
                    store_kept: true,
                });
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        match tokio::task::spawn_blocking(move || crate::blocking::close_store(storage)).await {
            Ok(Ok(())) => {
                tracing::info!(op, "base fermée");
                Ok(())
            }
            Ok(Err(e)) => {
                tracing::error!(op, error = %e, "fermeture de la base en échec");
                Err(CloseFailure {
                    error: pilot_host::store_error(&e, op),
                    store_kept: false,
                })
            }
            Err(e) => {
                tracing::error!(op, error = %e, "fermeture de la base interrompue");
                Err(CloseFailure {
                    error: super::join_error(&e, op),
                    store_kept: false,
                })
            }
        }
    }

    /// Libère la base pour une opération sur ses fichiers (récupération,
    /// ENF-RES-006 ; suppression, EXF-DAT-024) : le pilotage est arrêté
    /// **sans** arrêter les runtimes (aucune action distante), la base est
    /// fermée, puis la cellule est vidée. La prochaine commande qui en a
    /// besoin la rouvre ([`AppServices::start_pilot`]).
    ///
    /// Refus (`DB_LOCKED` : base encore tenue, par un export par exemple) :
    /// l'application reste pleinement utilisable. La base est remise en
    /// place et le pilotage arrêté pour la libérer est relancé. Échec de la
    /// fermeture elle-même : la cellule est vidée (la base sera rouverte à
    /// la prochaine commande), le pilotage relancé, l'erreur rendue.
    ///
    /// # Errors
    /// `DB_LOCKED` (base encore tenue), erreur de fermeture.
    pub(super) async fn release_base(&self, op: &'static str) -> Result<(), AppError> {
        let gate = self.pilot.gate.lock().await;
        let host = lock_state(&self.pilot.host, op)?.take();
        // Pilotage arrêté pour libérer la base : relancé si la libération
        // n'aboutit pas, refus, erreur ou annulation compris (garde-fous de
        // coût jamais laissés arrêtés).
        let restart = PilotRestart {
            svc: self,
            op,
            armed: host.is_some(),
        };
        if let Some(host) = host {
            if let Some(sup) = host.sup.lock().await.take() {
                let report = sup
                    .shutdown(collabview_engine::supervisor::SHUTDOWN_GRACE)
                    .await;
                if !report.is_clean() {
                    tracing::error!(op, report = ?report, "arrêt des tâches du pilotage incomplet");
                }
            }
            drop(host);
            tracing::warn!(
                op,
                "pilotage arrêté (runtimes laissés en l'état) pour libérer la base"
            );
        }
        match self.close_store_inner(op).await {
            Ok(()) => {
                self.reset_base_cell();
                restart.disarm();
                Ok(())
            }
            Err(failure) => {
                if !failure.store_kept {
                    self.reset_base_cell();
                }
                drop(gate);
                tracing::warn!(
                    op,
                    error_code = failure.error.code.as_str(),
                    store_kept = failure.store_kept,
                    pilot_restarted = restart.armed,
                    "base non libérée : application laissée utilisable"
                );
                drop(restart);
                Err(failure.error)
            }
        }
    }

    /// Cellule de la base remplacée par une cellule vide : la prochaine
    /// commande rouvre la base.
    fn reset_base_cell(&self) {
        *self
            .pilot
            .base
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(OnceCell::new());
    }

    /// Relance le pilotage en tâche de fond (après une libération de la
    /// base refusée ou abandonnée).
    pub(super) fn restart_pilot(&self, op: &'static str) {
        if let Some(me) = self.me.upgrade() {
            tokio::spawn(async move { me.start_pilot(op).await });
        }
    }

    /// Lecture seule explicite de la base ouverte (ENF-RES-005).
    pub(super) fn base_read_only(&self) -> bool {
        matches!(self.pilot.base_cell().get(), Some(Ok(b)) if b.read_only)
    }

    /// Admet une création (`runtime_create`) : refus
    /// `DATA_DELETE_IN_PROGRESS` si la suppression des données est engagée
    /// ou faite ; sinon la création est comptée jusqu'à la fin du ticket.
    fn admit_creation(&self, cid: &str) -> Result<CreationTicket<'_>, AppError> {
        let mut a = lock_state(&self.pilot.admission, cid)?;
        if a.closed_by > 0 || self.data_wiped() {
            drop(a);
            tracing::warn!(
                request_id = cid,
                op = "runtime_create",
                error_code = ErrorCode::DataDeleteInProgress.as_str(),
                "création refusée : suppression des données engagée"
            );
            return Err(AppError::new(
                ErrorCode::DataDeleteInProgress,
                ErrorKind::UserAction,
                cid,
            ));
        }
        a.in_flight += 1;
        Ok(CreationTicket(&self.pilot.admission))
    }

    /// Créations en cours (admises, pas terminées), sans fermer
    /// l'admission.
    pub(super) fn creations_in_flight(&self, cid: &str) -> Result<usize, AppError> {
        Ok(lock_state(&self.pilot.admission, cid)?.in_flight)
    }

    /// Ferme l'admission des créations (suppression des données engagée) ;
    /// rend les créations encore en cours à cet instant, sous le même
    /// verrou : aucune création ne peut commencer ensuite.
    pub(super) fn close_admission(&self, cid: &str) -> Result<usize, AppError> {
        let mut a = lock_state(&self.pilot.admission, cid)?;
        a.closed_by += 1;
        Ok(a.in_flight)
    }

    /// Rend l'admission fermée par [`Self::close_admission`] : suppression
    /// refusée ou abandonnée avant toute suppression.
    pub(super) fn reopen_admission(&self, cid: &str) {
        match lock_state(&self.pilot.admission, cid) {
            Ok(mut a) => a.closed_by = a.closed_by.saturating_sub(1),
            // Laissée fermée : refuser des créations est le côté sûr.
            Err(e) => tracing::error!(
                request_id = cid,
                error_code = e.code.as_str(),
                "admission des créations non rouverte"
            ),
        }
    }

    /// Runtimes d'origine `app` actifs selon le pilotage ; `None` si le
    /// pilotage n'est pas démarré (état inconnu).
    pub(super) fn active_app_runtimes(&self) -> Option<usize> {
        self.pilot.host().map(|h| {
            h.pilot
                .snapshot()
                .runtimes
                .iter()
                .filter(|r| active_app(r))
                .count()
        })
    }

    /// Données configurées : dossier de données et de configuration.
    pub(super) fn pilot_dirs(&self) -> Option<(PathBuf, PathBuf)> {
        self.pilot
            .init
            .as_ref()
            .map(|i| (i.config_dir.clone(), i.data_dir.clone()))
    }

    /// Port des boîtes natives (récupération, suppression des données).
    pub(super) fn presenter(&self) -> Option<(Arc<dyn DialogPresenter>, DialogLang)> {
        self.pilot
            .init
            .as_ref()
            .map(|i| (Arc::clone(&i.presenter), i.lang.get()))
    }

    /// Pilotage démarré (tests, diagnostic).
    #[must_use]
    pub fn pilot_snapshot(&self) -> Option<PilotSnapshot> {
        self.pilot.host().map(|h| h.pilot.snapshot())
    }

    /// Une réconciliation tout de suite (tests).
    ///
    /// # Errors
    /// Pilotage indisponible, Colab.
    pub async fn pilot_reconcile(&self, cid: &str) -> Result<(), AppError> {
        let host = self.ensure_pilot(cid).await?;
        host.pilot
            .reconcile()
            .await
            .map(|_| ())
            .map_err(|e| pilot_host::pilot_error(&e, cid))
    }

    /// Une passe des garde-fous tout de suite (tests).
    ///
    /// # Errors
    /// Pilotage indisponible.
    pub async fn pilot_tick(&self, cid: &str) -> Result<(), AppError> {
        let host = self.ensure_pilot(cid).await?;
        host.pilot
            .tick()
            .await
            .map_err(|e| pilot_host::pilot_error(&e, cid))
    }
}

async fn open_base(
    init: &PilotInit,
    clock: Arc<dyn Clock>,
    cid: &str,
) -> Result<Arc<Base>, AppError> {
    let data_dir = init.data_dir.clone();
    let config_dir = init.config_dir.clone();
    let opened = tokio::task::spawn_blocking(move || {
        crate::blocking::open_base(&config_dir, &data_dir, clock)
    })
    .await
    .map_err(|e| super::join_error(&e, cid))?;
    let installation = opened.0.map_err(|e| {
        super::registered(e.code(), ErrorKind::Fatal, cid).with_param("detail", &e.to_string())
    })?;
    let (store, report) = opened.1.map_err(|e| pilot_host::store_error(&e, cid))?;
    tracing::info!(
        request_id = cid,
        op = "pilot_open",
        read_only = report.read_only,
        main_migrations = report.main_migrations.len(),
        installation_reset = installation.reset,
        "base ouverte"
    );
    Ok(Arc::new(Base {
        store: Mutex::new(Some(Arc::new(store))),
        installation: installation.id,
        read_only: report.read_only,
        installation_reset: installation.reset,
        outputs: report.outputs,
        runs_marked_output_lost: report.runs_marked_output_lost,
    }))
}

fn exit_text(lang: DialogLang, count: usize) -> Result<DialogText, String> {
    let n = vec![("count".to_owned(), count.to_string())];
    Ok(DialogText {
        title: pilot_host::translate(lang, "exit.title", &[])?,
        message: pilot_host::translate(lang, "exit.question", &n)?,
        buttons: vec![
            pilot_host::translate(lang, "exit.stop", &[])?,
            pilot_host::translate(lang, "exit.leave", &[])?,
            pilot_host::translate(lang, "exit.cancel", &[])?,
        ],
    })
}

/// Rappel du coût horaire (EXF-RTM-030) : somme des taux connus des
/// runtimes `app` actifs, et nombre de runtimes au taux inconnu.
fn leave_text(lang: DialogLang, active: &[&RuntimeStatus]) -> Result<DialogText, String> {
    let known: f64 = active
        .iter()
        .filter_map(|r| {
            r.record
                .rate
                .map(collabview_core::cost::CuRate::cu_per_hour)
        })
        .sum();
    let unknown = active.iter().filter(|r| r.record.rate.is_none()).count();
    let unknown_text = if unknown == 0 {
        String::new()
    } else {
        pilot_host::translate(
            lang,
            "exit.leave_reminder.unknown",
            &[("count".to_owned(), unknown.to_string())],
        )?
    };
    Ok(DialogText {
        title: pilot_host::translate(lang, "exit.title", &[])?,
        message: pilot_host::translate(
            lang,
            "exit.leave_reminder",
            &[
                ("cu_per_hour".to_owned(), format!("{known:.2}")),
                ("unknown".to_owned(), unknown_text),
            ],
        )?,
        buttons: vec![pilot_host::translate(lang, "exit.ok", &[])?],
    })
}
