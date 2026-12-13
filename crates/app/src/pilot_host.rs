//! Pilotage des runtimes branché dans l'application (jalon 3) : adaptateurs
//! et conversions de la racine de composition, sans Tauri.
//!
//! - [`NativeConfirm`] : port `UserConfirm` (ENF-SEC-008). Le texte de la
//!   boîte native est celui des clés `confirm.*` des catalogues de
//!   l'interface (`ui/src/i18n/*.json`, embarqués), dans la langue du
//!   système ; une clé ou un paramètre absent est une erreur explicite
//!   (`CONFIRM_UNAVAILABLE`), jamais un texte inventé. L'affichage lui-même
//!   passe par un [`DialogPresenter`] (boîte de Tauri en production,
//!   doublure dans les tests).
//! - [`SwitchColab`] : client Colab du pilotage. Le pilotage vit autant que
//!   l'application ; le client, lui, est remplacé quand la connexion est
//!   rouverte (changement de client OAuth). Chaque appel prend le client
//!   courant ; aucun appel n'est fait sans client.
//! - Conversions vers l'IPC ([`pilot_error`], [`store_error`],
//!   [`runtime_pilot_view`]) : codes `AppError` du registre (02 §4).

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use collabview_core::ErrorKind;
use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{
    ColabError, CreateRuntime, OperationRef, OperationStatus, RemoteRuntime, RuntimeSpec,
    Subscription,
};
use collabview_core::confirm::{ConfirmError, ConfirmRequest};
use collabview_core::guard::{CreateRefusal, GuardEvent, GuardReason};
use collabview_core::ids::RuntimeName;
use collabview_core::ports::{ColabControl, UserConfirm};
use collabview_core::repo::StoreError;
use collabview_core::runtime::Origin;
use collabview_core::state::StateMachine as _;
use collabview_engine::pilot::{
    CountdownStatus, Notice, PilotError, RuntimeStatus, StopAllReport, StopOutcome, UnknownRun,
};

use crate::error::{AppError, ErrorCode};
use crate::pilot_views::{
    ClosureCostView, CountdownView, GuardAlert, PilotRuntimeView, StopAllView, StopOutcomeView,
    StopReport,
};

/// Budget de la suppression des runtimes à la fermeture (ENF-CNC-003).
pub const EXIT_STOP_BUDGET: Duration = Duration::from_secs(20);

/// Langue des boîtes natives (mêmes catalogues que l'interface).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogLang {
    /// Français.
    Fr,
    /// Anglais.
    En,
}

impl DialogLang {
    /// Langue d'après la liste des locales du système, dans l'ordre de
    /// préférence, avec la règle de l'interface (`detectLang`,
    /// `ui/src/i18n/i18n.ts`) : la première dont la langue de base est
    /// `fr` ou `en`, sinon l'anglais.
    #[must_use]
    pub fn from_tags<I, S>(tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for tag in tags {
            let base = tag
                .as_ref()
                .split(['-', '_'])
                .next()
                .map(str::to_ascii_lowercase);
            match base.as_deref() {
                Some("fr") => return Self::Fr,
                Some("en") => return Self::En,
                _ => {}
            }
        }
        Self::En
    }

    /// Code de la langue (`fr`, `en`), comme l'interface.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Fr => "fr",
            Self::En => "en",
        }
    }
}

/// Langue des boîtes natives, partagée et modifiable : celle choisie dans
/// l'interface (ENF-I18N-001), transmise par `ui_set_lang` ; avant la
/// première transmission, celle du système ([`DialogLang::from_tags`]).
#[derive(Debug, Clone)]
pub struct SharedLang(Arc<std::sync::atomic::AtomicBool>);

impl SharedLang {
    /// Langue initiale.
    #[must_use]
    pub fn new(lang: DialogLang) -> Self {
        Self(Arc::new(std::sync::atomic::AtomicBool::new(
            lang == DialogLang::Fr,
        )))
    }

    /// Langue courante.
    #[must_use]
    pub fn get(&self) -> DialogLang {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            DialogLang::Fr
        } else {
            DialogLang::En
        }
    }

    /// Change la langue.
    pub fn set(&self, lang: DialogLang) {
        self.0
            .store(lang == DialogLang::Fr, std::sync::atomic::Ordering::SeqCst);
    }
}

const FR_CATALOG: &str = include_str!("../../../ui/src/i18n/fr.json");
const EN_CATALOG: &str = include_str!("../../../ui/src/i18n/en.json");

/// Texte d'une clé des catalogues de l'interface, paramètres `{nom}`
/// remplacés (même règle que `translate` de l'interface).
///
/// # Errors
/// Catalogue illisible, clé absente ou paramètre manquant.
pub fn translate(
    lang: DialogLang,
    key: &str,
    params: &[(String, String)],
) -> Result<String, String> {
    let raw = match lang {
        DialogLang::Fr => FR_CATALOG,
        DialogLang::En => EN_CATALOG,
    };
    let catalog: BTreeMap<String, String> =
        serde_json::from_str(raw).map_err(|e| format!("catalogue illisible : {e}"))?;
    let text = catalog
        .get(key)
        .ok_or_else(|| format!("traduction absente : {key}"))?;
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let name = &after[..close];
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            out.push('{');
            rest = after;
            continue;
        }
        let value = params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .ok_or_else(|| format!("paramètre {{{name}}} manquant pour {key}"))?;
        out.push_str(value);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Texte d'une boîte native.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogText {
    /// Titre.
    pub title: String,
    /// Message.
    pub message: String,
    /// Boutons, dans l'ordre affiché.
    pub buttons: Vec<String>,
}

/// Choix à la fermeture avec un runtime `app` actif (ENF-CNC-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitChoice {
    /// Arrêter les runtimes.
    Stop,
    /// Les laisser tourner.
    LeaveRunning,
    /// Annuler la fermeture.
    Cancel,
}

/// Affichage des boîtes natives (Tauri en production, doublure en test).
#[async_trait]
pub trait DialogPresenter: Send + Sync {
    /// Confirmation à deux boutons : `true` si le premier est choisi.
    ///
    /// # Errors
    /// La boîte n'a pas pu s'ouvrir.
    async fn confirm(&self, text: DialogText) -> Result<bool, String>;
    /// Choix à trois boutons de la fermeture.
    ///
    /// # Errors
    /// La boîte n'a pas pu s'ouvrir.
    async fn choose_exit(&self, text: DialogText) -> Result<ExitChoice, String>;
    /// Message à un bouton.
    ///
    /// # Errors
    /// La boîte n'a pas pu s'ouvrir.
    async fn inform(&self, text: DialogText) -> Result<(), String>;
}

/// Boîtes natives branchées après la création de l'application Tauri (les
/// services sont construits avant elle). Non branchées : erreur explicite,
/// jamais une réponse supposée.
#[derive(Default)]
pub struct DeferredPresenter {
    inner: std::sync::OnceLock<Arc<dyn DialogPresenter>>,
}

impl DeferredPresenter {
    /// Sans destination.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Branche la destination (une fois, au `setup` de Tauri).
    ///
    /// # Errors
    /// Déjà branchée.
    pub fn attach(&self, presenter: Arc<dyn DialogPresenter>) -> Result<(), String> {
        self.inner
            .set(presenter)
            .map_err(|_| "boîtes natives déjà branchées".to_owned())
    }

    fn get(&self) -> Result<&Arc<dyn DialogPresenter>, String> {
        self.inner
            .get()
            .ok_or_else(|| "boîtes natives pas encore branchées".to_owned())
    }
}

#[async_trait]
impl DialogPresenter for DeferredPresenter {
    async fn confirm(&self, text: DialogText) -> Result<bool, String> {
        self.get()?.confirm(text).await
    }
    async fn choose_exit(&self, text: DialogText) -> Result<ExitChoice, String> {
        self.get()?.choose_exit(text).await
    }
    async fn inform(&self, text: DialogText) -> Result<(), String> {
        self.get()?.inform(text).await
    }
}

/// Port `UserConfirm` sur une boîte native (ENF-SEC-008).
pub struct NativeConfirm {
    presenter: Arc<dyn DialogPresenter>,
    lang: SharedLang,
}

impl NativeConfirm {
    /// Confirmation native dans la langue courante de `lang`.
    #[must_use]
    pub fn new(presenter: Arc<dyn DialogPresenter>, lang: SharedLang) -> Self {
        Self { presenter, lang }
    }

    /// Texte de la demande.
    ///
    /// # Errors
    /// Clé ou paramètre absent du catalogue.
    pub fn text(&self, req: &ConfirmRequest) -> Result<DialogText, String> {
        let lang = self.lang.get();
        Ok(DialogText {
            title: translate(lang, "confirm.title", &[])?,
            message: translate(lang, &req.message_key, &req.params)?,
            buttons: vec![
                translate(lang, "confirm.accept", &[])?,
                translate(lang, "confirm.refuse", &[])?,
            ],
        })
    }
}

#[async_trait]
impl UserConfirm for NativeConfirm {
    async fn confirm(&self, req: ConfirmRequest) -> Result<bool, ConfirmError> {
        let text = self.text(&req).map_err(|e| {
            tracing::error!(op = "user_confirm", message_key = req.message_key.as_str(), detail = %e, "texte de confirmation introuvable");
            ConfirmError::Unavailable(e)
        })?;
        self.presenter.confirm(text).await.map_err(|e| {
            tracing::error!(op = "user_confirm", message_key = req.message_key.as_str(), detail = %e, "boîte native indisponible");
            ConfirmError::Unavailable(e)
        })
    }
}

/// Client Colab courant du pilotage (voir le module).
pub struct SwitchColab {
    current: RwLock<Arc<dyn ColabControl>>,
}

impl SwitchColab {
    /// Sur le client de la connexion ouverte.
    #[must_use]
    pub fn new(client: Arc<dyn ColabControl>) -> Self {
        Self {
            current: RwLock::new(client),
        }
    }

    /// Remplace le client (connexion rouverte).
    pub fn set(&self, client: Arc<dyn ColabControl>) {
        // Un verrou empoisonné ne garde qu'un `Arc` : la valeur reste sûre.
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = client;
    }

    fn get(&self) -> Arc<dyn ColabControl> {
        Arc::clone(&self.current.read().unwrap_or_else(PoisonError::into_inner))
    }
}

#[async_trait]
impl ColabControl for SwitchColab {
    async fn get_subscription(&self) -> Result<Subscription, ColabError> {
        self.get().get_subscription().await
    }
    async fn list_runtime_specs(&self) -> Result<Vec<RuntimeSpec>, ColabError> {
        self.get().list_runtime_specs().await
    }
    async fn create_runtime(&self, req: CreateRuntime) -> Result<OperationRef, ColabError> {
        self.get().create_runtime(req).await
    }
    async fn wait_operation(
        &self,
        op: &OperationRef,
        max: Duration,
    ) -> Result<OperationStatus, ColabError> {
        self.get().wait_operation(op, max).await
    }
    async fn get_runtime(&self, name: &RuntimeName) -> Result<RemoteRuntime, ColabError> {
        self.get().get_runtime(name).await
    }
    async fn list_runtimes(&self) -> Result<Vec<RemoteRuntime>, ColabError> {
        self.get().list_runtimes().await
    }
    async fn delete_runtime(&self, name: &RuntimeName) -> Result<(), ColabError> {
        self.get().delete_runtime(name).await
    }
}

/// Code `AppError` d'une erreur de la base (02 §4 ; codes du jalon 3,
/// 2026-12-12, sauf `INVALID_INPUT`, `PROJECT_NAME_TAKEN` et `DB_TOO_NEW`
/// fixés par 03).
#[must_use]
pub fn store_code(e: &StoreError) -> ErrorCode {
    match e {
        StoreError::InvalidInput { .. } => ErrorCode::InvalidInput,
        StoreError::ProjectNameTaken { .. } => ErrorCode::ProjectNameTaken,
        StoreError::PromptTitleTaken { .. } => ErrorCode::PromptTitleTaken,
        StoreError::NotFound { .. } => ErrorCode::NotFound,
        StoreError::Constraint { .. } => ErrorCode::DbConstraint,
        StoreError::TooNew { .. } => ErrorCode::DbTooNew,
        StoreError::Corrupt { .. } => ErrorCode::DbCorrupt,
        StoreError::Locked => ErrorCode::DbLocked,
        StoreError::ReadOnly { .. } => ErrorCode::DbReadOnly,
        StoreError::DiskFull => ErrorCode::DbDiskFull,
        StoreError::Busy => ErrorCode::DbBusy,
        StoreError::Closed => ErrorCode::DbClosed,
        StoreError::Io { .. } => ErrorCode::DbIo,
        StoreError::InvalidStoredValue { .. } => ErrorCode::DbInvalidValue,
        StoreError::Sqlite { .. } => ErrorCode::DbError,
    }
}

/// `AppError` d'une erreur de la base. Le détail ne contient aucun chemin
/// (les variantes ne citent que des noms de fichiers).
#[must_use]
pub fn store_error(e: &StoreError, cid: &str) -> AppError {
    AppError::new(store_code(e), e.kind(), cid).with_param("detail", &e.to_string())
}

/// `AppError` d'une erreur du pilotage.
#[must_use]
pub fn pilot_error(e: &PilotError, cid: &str) -> AppError {
    use collabview_engine::supervisor::ChannelError;
    let code = match e {
        PilotError::Colab(c) => return crate::services::colab_error(c, cid),
        PilotError::RateLimited { next_attempt } => {
            let mut err = crate::services::colab_error(&ColabError::RateLimited, cid)
                .with_param("detail", &e.to_string());
            for (k, v) in rate_limited_params(*next_attempt) {
                err = err.with_param(&k, &v);
            }
            return err;
        }
        PilotError::Store(s) => return store_error(s, cid),
        PilotError::Refused(r) => match r {
            CreateRefusal::NotConnectedFull => ErrorCode::FullScopeRequired,
            CreateRefusal::NotEligible => ErrorCode::NotEligible,
            CreateRefusal::MaxRuntimes { .. } => ErrorCode::MaxRuntimes,
            CreateRefusal::DailyCapReached { .. } => ErrorCode::DailyCapReached,
        },
        PilotError::UnknownSpec => ErrorCode::UnknownSpec,
        PilotError::NotConfirmed => ErrorCode::NotConfirmed,
        PilotError::Confirm(_) => ErrorCode::ConfirmUnavailable,
        PilotError::UnknownRuntime(_) => ErrorCode::RuntimeUnknown,
        PilotError::NotActive { .. } => ErrorCode::RuntimeNotActive,
        PilotError::NoCountdown(_) => ErrorCode::NoCountdown,
        PilotError::CountdownNeedsCapRaise(_) => ErrorCode::CountdownNeedsCapRaise,
        PilotError::InvalidCap(_) => ErrorCode::InvalidInput,
        PilotError::InvalidRate(_) => ErrorCode::ConfigInvalid,
        PilotError::ReservationLost => ErrorCode::CreateRequestExpired,
        PilotError::Channel(ChannelError::Busy { .. }) => ErrorCode::PilotBusy,
        PilotError::Channel(ChannelError::Closed { .. }) | PilotError::Stopped => {
            ErrorCode::PilotStopped
        }
        PilotError::CancelledByEmergency => ErrorCode::CancelledByEmergency,
        // Protocole interne de `Pilot::stop` : ne doit jamais sortir.
        PilotError::NeedsConfirmation(_) => {
            tracing::error!(request_id = cid, "confirmation interne sortie du pilotage");
            ErrorCode::NotConfirmed
        }
    };
    AppError::new(code, e.kind(), cid).with_param("detail", &e.to_string())
}

/// Paramètres de `COLAB_RATE_LIMITED` (erreur et bandeau, ENF-RES-011) :
/// `next_attempt`, heure de la prochaine tentative possible en RFC 3339
/// (UTC), formatée en heure locale par l'interface. Une heure que RFC 3339
/// ne sait pas écrire (année hors de 0 à 9999) est journalisée en `ERROR`
/// et le paramètre est **omis**, jamais remplacé par une autre forme :
/// l'interface montre alors le bandeau en état d'erreur.
#[must_use]
pub fn rate_limited_params(at: UtcDateTime) -> BTreeMap<String, String> {
    match time::OffsetDateTime::from(at).format(&time::format_description::well_known::Rfc3339) {
        Ok(v) => BTreeMap::from([("next_attempt".to_owned(), v)]),
        Err(e) => {
            tracing::error!(
                error_code = "COLAB_RATE_LIMITED",
                error = %e,
                at = %at,
                "heure de prochaine tentative hors du format RFC 3339 : paramètre omis"
            );
            BTreeMap::new()
        }
    }
}

fn reason_name(r: GuardReason) -> &'static str {
    match r {
        GuardReason::Idle => "idle",
        GuardReason::SessionCap => "session_cap",
        GuardReason::DailyCap => "daily_cap",
        GuardReason::Preventive => "preventive",
    }
}

fn countdown_view(c: &CountdownStatus) -> CountdownView {
    let ms = c.remaining.as_millis();
    CountdownView {
        reason: reason_name(c.reason).to_owned(),
        remaining_s: u64::try_from(ms.div_ceil(1000)).unwrap_or(u64::MAX),
    }
}

fn unknown_run_name(u: &UnknownRun) -> &'static str {
    match u {
        UnknownRun::NotChecked => "not_checked",
        UnknownRun::Checking => "checking",
        UnknownRun::None => "none",
        UnknownRun::Running => "running",
        UnknownRun::ScanFailed(_) => "scan_failed",
    }
}

/// Coûts de fermeture publiés par le pilotage (EXF-RTM-031), par runtime.
#[must_use]
pub fn closure_costs(notices: &[Notice]) -> BTreeMap<String, ClosureCostView> {
    notices
        .iter()
        .filter_map(|n| match n {
            Notice::ClosureCost { id, duration, cu } => Some((
                id.as_str().to_owned(),
                ClosureCostView {
                    duration_s: duration.as_secs(),
                    cu: *cu,
                },
            )),
            _ => None,
        })
        .collect()
}

/// Vue IPC d'un runtime du pilotage.
#[must_use]
pub fn runtime_pilot_view(
    r: &RuntimeStatus,
    closure: Option<&ClosureCostView>,
) -> PilotRuntimeView {
    PilotRuntimeView {
        state: r.record.state.as_str().to_owned(),
        origin: match r.record.origin {
            Origin::App => "app",
            Origin::Discovered => "discovered",
        }
        .to_owned(),
        other_installation: r.other_installation,
        creating: r.creating,
        countdown: r.countdown.as_ref().map(countdown_view),
        session_cu: r.session_cu,
        session_cap_cu: r.session_cap_cu,
        cap_alert: r.cap_alert,
        unknown_rate: r.unknown_rate,
        unknown_run: unknown_run_name(&r.unknown_run).to_owned(),
        stop_reason: r.record.stop_reason.map(|s| s.as_str().to_owned()),
        stop_failed: r.stop_failed.clone(),
        creation_error: r.creation_error.clone(),
        closure: closure.cloned(),
    }
}

/// Alerte `guard://alert` d'un `GuardEvent`.
#[must_use]
pub fn guard_alert(e: &GuardEvent, countdown_s: Option<u64>) -> GuardAlert {
    let first = |keys: &[&str]| keys.iter().find_map(|k| e.detail(k)).map(str::to_owned);
    GuardAlert {
        kind: e.kind.as_str().to_owned(),
        runtime_id: e.runtime_id.as_ref().map(|r| r.as_str().to_owned()),
        countdown_s,
        measured: first(&["idle_minutes", "used_cu", "refresh_expires_at"]),
        threshold: first(&["threshold", "cap_cu"]),
    }
}

/// Vue IPC du rapport d'un arrêt global.
#[must_use]
pub fn stop_all_view(report: &StopAllReport, cid: &str) -> StopAllView {
    StopAllView {
        results: report
            .results
            .iter()
            .map(|(id, outcome)| {
                let (outcome, error) = match outcome {
                    StopOutcome::Stopped => (StopOutcomeView::Stopped, None),
                    StopOutcome::Failed(detail) => (
                        StopOutcomeView::Failed,
                        Some(
                            AppError::new(ErrorCode::StopFailed, ErrorKind::Retryable, cid)
                                .with_param("detail", detail),
                        ),
                    ),
                    StopOutcome::CancellationPending => {
                        (StopOutcomeView::CancellationPending, None)
                    }
                    StopOutcome::TimedOut => (StopOutcomeView::TimedOut, None),
                };
                StopReport {
                    runtime_id: id.as_str().to_owned(),
                    outcome,
                    error,
                }
            })
            .collect(),
        discovered: report
            .discovered
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect(),
        store_error: report.store_error.as_ref().map(|e| store_error(e, cid)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ENF-RES-011 : `next_attempt` est toujours en RFC 3339 ; une heure hors
    /// du format (année négative) n'envoie **aucun** `next_attempt` (ERROR
    /// journalisé), jamais une autre forme : le bandeau, comme l'erreur, part
    /// sans ce paramètre et l'interface l'affiche en état d'erreur.
    #[test]
    fn enf_res_011_next_attempt_is_rfc3339_or_absent() {
        let ok = UtcDateTime::from_unix_timestamp(1_800_000_000).unwrap();
        assert_eq!(
            rate_limited_params(ok)
                .get("next_attempt")
                .map(String::as_str),
            Some("2027-01-15T08:00:00Z")
        );
        let unformattable = UtcDateTime::new(
            time::Date::from_calendar_date(-1, time::Month::January, 1).unwrap(),
            time::Time::MIDNIGHT,
        );
        assert!(rate_limited_params(unformattable).is_empty());
        let e = pilot_error(
            &PilotError::RateLimited {
                next_attempt: unformattable,
            },
            "r",
        );
        assert_eq!(e.code, crate::error::ErrorCode::ColabRateLimited);
        assert!(!e.params.contains_key("next_attempt"), "{e:?}");
    }

    #[test]
    fn dialog_lang_follows_the_interface_rule_over_the_whole_list() {
        assert_eq!(DialogLang::from_tags(["fr-FR"]), DialogLang::Fr);
        assert_eq!(DialogLang::from_tags(["fr_CA"]), DialogLang::Fr);
        assert_eq!(DialogLang::from_tags(["en-US", "fr-FR"]), DialogLang::En);
        // Comme `detectLang` : la première locale fr/en de la liste.
        assert_eq!(DialogLang::from_tags(["de-DE", "fr-FR"]), DialogLang::Fr);
        assert_eq!(DialogLang::from_tags(["de-DE", "es"]), DialogLang::En);
        assert_eq!(DialogLang::from_tags(Vec::<String>::new()), DialogLang::En);
    }

    #[test]
    fn enf_i18n_001_native_confirmation_follows_the_language_chosen_in_the_ui() {
        struct Never;
        #[async_trait]
        impl DialogPresenter for Never {
            async fn confirm(&self, _: DialogText) -> Result<bool, String> {
                Err("hors sujet".to_owned())
            }
            async fn choose_exit(&self, _: DialogText) -> Result<ExitChoice, String> {
                Err("hors sujet".to_owned())
            }
            async fn inform(&self, _: DialogText) -> Result<(), String> {
                Err("hors sujet".to_owned())
            }
        }
        let lang = SharedLang::new(DialogLang::En);
        let c = NativeConfirm::new(Arc::new(Never), lang.clone());
        let req = ConfirmRequest {
            message_key: "confirm.title".to_owned(),
            params: vec![],
        };
        let en = c.text(&req).unwrap().title;
        lang.set(DialogLang::Fr);
        let fr = c.text(&req).unwrap().title;
        assert_eq!(en, translate(DialogLang::En, "confirm.title", &[]).unwrap());
        assert_eq!(fr, translate(DialogLang::Fr, "confirm.title", &[]).unwrap());
        assert_ne!(en, fr);
    }

    /// ENF-SEC-008 : chaque clé de confirmation du pilotage a son texte fr
    /// et en, avec tous ses paramètres (06 §2).
    #[test]
    fn enf_sec_008_every_confirmation_key_translates_with_its_parameters() {
        let p = |names: &[&str]| -> Vec<(String, String)> {
            names
                .iter()
                .map(|n| ((*n).to_owned(), format!("<{n}>")))
                .collect()
        };
        let cases: [(&str, Vec<(String, String)>); 14] = [
            (
                "confirm.runtime_create_expensive",
                p(&[
                    "variant",
                    "accelerator",
                    "shape",
                    "rate_cu_per_hour",
                    "session_cap_cu",
                ]),
            ),
            (
                "confirm.runtime_create_unknown_rate",
                p(&["variant", "accelerator", "shape"]),
            ),
            (
                "confirm.runtime_create_auth_expiry",
                p(&["variant", "accelerator", "shape", "refresh_expires_at"]),
            ),
            (
                "confirm.runtime_reuse",
                p(&["runtime_id", "variant", "accelerator", "shape"]),
            ),
            (
                "confirm.runtime_create_burst",
                p(&[
                    "variant",
                    "accelerator",
                    "shape",
                    "recent_creations",
                    "limit",
                    "window_min",
                ]),
            ),
            ("confirm.runtime_stop_discovered", p(&["runtime_id"])),
            (
                "confirm.raise_session_cap",
                p(&["runtime_id", "old_cap_cu", "new_cap_cu"]),
            ),
            (
                "confirm.project_delete",
                p(&[
                    "name",
                    "prompts",
                    "prompt_versions",
                    "files",
                    "runs",
                    "artifacts",
                ]),
            ),
            ("confirm.sensitive_upload", p(&["name"])),
            ("confirm.db_restore", p(&["backup", "taken_at"])),
            ("confirm.db_start_empty", p(&[])),
            ("confirm.run_upload_sensitive", p(&["name", "files"])),
            (
                "confirm.data_delete_all",
                p(&[
                    "databases",
                    "database_bytes",
                    "backups",
                    "backup_bytes",
                    "logs",
                    "log_bytes",
                    "config_files",
                    "vault_entries",
                ]),
            ),
            ("data.deleted.message", p(&["removed", "failed"])),
        ];
        for lang in [DialogLang::Fr, DialogLang::En] {
            for (key, params) in &cases {
                let text = translate(lang, key, params).unwrap();
                for (name, _) in params {
                    assert!(
                        text.contains(&format!("<{name}>")),
                        "{lang:?} {key} sans {name}"
                    );
                }
            }
            for key in [
                "confirm.title",
                "confirm.accept",
                "confirm.refuse",
                "data.deleted.title",
                "exit.ok",
            ] {
                translate(lang, key, &[]).unwrap();
            }
        }
    }

    #[test]
    fn missing_key_or_parameter_is_an_error_not_a_text() {
        assert!(translate(DialogLang::Fr, "confirm.absent", &[]).is_err());
        assert!(translate(DialogLang::Fr, "confirm.runtime_stop_discovered", &[]).is_err());
    }
}
