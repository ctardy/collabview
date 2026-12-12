//! Modes dégradés explicites (ENF-ERR-003, 10 §1) : chaque mode actif est
//! journalisé (`WARN`, ou `ERROR` pour un niveau `error`), annoncé à
//! l'interface par l'événement `app://notice` (bandeau, 08 §4) et lisible
//! à tout moment ([`Notices::snapshot`] : commande `notice_list` et, au
//! lot suivant, `doctor`).
//!
//! Charge utile d'`app://notice` (08 §4, ajout du 2026-12-11) :
//! `{ level, code, messageKey, params, active }` ; `active: false` annonce
//! la levée du mode (bandeau retiré, EXF-UI-004). La commande
//! `notice_list` rend les modes déjà actifs avant l'abonnement.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;

use crate::error::ErrorCode;

/// Nom de l'événement Tauri (08 §4).
pub const NOTICE_EVENT: &str = "app://notice";

/// Codes qui peuvent être levés en mode dégradé à ce jour (chacun a une
/// clé `notice.<CODE>` en fr et en, test `enf_err_002_*`).
pub const RAISED_CODES: &[ErrorCode] = &[
    ErrorCode::TestBuild,
    ErrorCode::ConfigInvalid,
    ErrorCode::ConfigIo,
    // État de connexion (EXF-UI-004, ENF-RES-002), `crate::services`.
    ErrorCode::VaultUnavailable,
    ErrorCode::VaultLocked,
    ErrorCode::VaultError,
    ErrorCode::ReauthRequired,
    // Hors ligne (ENF-RES-001), `crate::services`.
    ErrorCode::ColabUnavailable,
    // Quota de l'API dépassé (ENF-RES-011) et Jupyter injoignable
    // (ENF-RES-012), `crate::services::pilot`.
    ErrorCode::ColabRateLimited,
    ErrorCode::RuntimeUnreachable,
    // Nettoyage distant d'un projet `sensitive` en échec (ENF-PRIV-003),
    // `crate::services::privacy`.
    ErrorCode::RemoteCleanupFailed,
];

/// Niveau d'un bandeau.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum NoticeLevel {
    /// Information.
    Info,
    /// Mode dégradé.
    Warn,
    /// Action utilisateur ou perte possible.
    Error,
}

/// Charge utile de `app://notice` et élément de `notice_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AppNotice {
    /// Niveau.
    pub level: NoticeLevel,
    /// Code du mode (registre d'`AppError`).
    pub code: ErrorCode,
    /// Clé i18n : `notice.<CODE>`.
    pub message_key: String,
    /// Paramètres du message.
    pub params: BTreeMap<String, String>,
    /// `false` : le mode a cessé, le bandeau est retiré.
    pub active: bool,
}

/// Destination des annonces (événement Tauri en production).
pub trait NoticeSink: Send + Sync {
    /// Émet une annonce.
    ///
    /// # Errors
    /// Texte de l'échec d'émission.
    fn emit(&self, notice: &AppNotice) -> Result<(), String>;
}

/// Échec d'émission d'une annonce : le mode reste enregistré et lisible
/// par `notice_list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmitError(pub String);

impl std::fmt::Display for EmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "émission de {NOTICE_EVENT} impossible : {}", self.0)
    }
}

impl std::error::Error for EmitError {}

/// Registre des modes dégradés actifs, dans l'ordre d'apparition.
#[derive(Default)]
pub struct Notices {
    active: Mutex<Vec<AppNotice>>,
    sink: Mutex<Option<Arc<dyn NoticeSink>>>,
}

impl Notices {
    /// Registre vide, sans destination (les modes sont gardés en attendant).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Branche la destination (après la création de l'application Tauri).
    pub fn attach(&self, sink: Arc<dyn NoticeSink>) {
        *self.sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
    }

    /// Active un mode : journal, annonce. Un mode déjà actif (même code)
    /// n'est ni dupliqué ni réannoncé.
    ///
    /// # Errors
    /// [`EmitError`] si l'annonce n'a pas pu être émise ; le mode est
    /// enregistré quand même.
    pub fn raise(
        &self,
        level: NoticeLevel,
        code: ErrorCode,
        params: BTreeMap<String, String>,
    ) -> Result<(), EmitError> {
        let notice = AppNotice {
            level,
            code,
            message_key: notice_key(code),
            params,
            active: true,
        };
        {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            if active.iter().any(|n| n.code == code) {
                return Ok(());
            }
            active.push(notice.clone());
        }
        // Mesure `error` d'ENF-OBS-010 (source `notice`, 10 §4) : une par
        // activation, jamais pour un mode déjà actif.
        match level {
            NoticeLevel::Error => {
                tracing::error!(
                    metric = "error",
                    source = "notice",
                    error_code = code.as_str(),
                    "mode dégradé actif"
                );
            }
            NoticeLevel::Warn | NoticeLevel::Info => {
                tracing::warn!(
                    metric = "error",
                    source = "notice",
                    error_code = code.as_str(),
                    "mode dégradé actif"
                );
            }
        }
        self.emit(&notice)
    }

    /// Lève un mode : journal `INFO`, annonce `active: false`. Sans effet
    /// si le mode n'est pas actif.
    ///
    /// # Errors
    /// [`EmitError`] si l'annonce n'a pas pu être émise.
    pub fn clear(&self, code: ErrorCode) -> Result<(), EmitError> {
        let removed = {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            let pos = active.iter().position(|n| n.code == code);
            pos.map(|i| active.remove(i))
        };
        let Some(mut notice) = removed else {
            return Ok(());
        };
        tracing::info!(error_code = code.as_str(), "mode dégradé levé");
        notice.active = false;
        self.emit(&notice)
    }

    /// Modes actifs, dans l'ordre d'apparition.
    #[must_use]
    pub fn snapshot(&self) -> Vec<AppNotice> {
        self.active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn emit(&self, notice: &AppNotice) -> Result<(), EmitError> {
        let sink = self
            .sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(sink) = sink else {
            // Pas encore d'interface : `notice_list` rendra le mode.
            return Ok(());
        };
        sink.emit(notice).map_err(|e| {
            tracing::error!(error_code = notice.code.as_str(), detail = %e, "annonce de mode dégradé non émise");
            EmitError(e)
        })
    }
}

/// Clé i18n d'un bandeau.
#[must_use]
pub fn notice_key(code: ErrorCode) -> String {
    format!("notice.{}", code.as_str())
}

#[cfg(test)]
mod tests {
    use collabview_testkit::logs::LogCapture;
    use tracing::Level;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<AppNotice>>, bool);

    impl NoticeSink for Recorder {
        fn emit(&self, notice: &AppNotice) -> Result<(), String> {
            if self.1 {
                return Err("fenêtre fermée".to_owned());
            }
            self.0.lock().unwrap().push(notice.clone());
            Ok(())
        }
    }

    #[test]
    fn enf_err_003_degraded_mode_is_logged_announced_and_readable() {
        let (logs, _guard) = LogCapture::install();
        let notices = Notices::new();
        let sink = Arc::new(Recorder::default());
        notices.attach(sink.clone());
        notices
            .raise(
                NoticeLevel::Warn,
                ErrorCode::VaultUnavailable,
                BTreeMap::new(),
            )
            .unwrap();
        // Journal WARN.
        assert!(
            logs.entries()
                .iter()
                .any(|e| e.level == Level::WARN
                    && e.field("error_code") == Some("VAULT_UNAVAILABLE"))
        );
        // Annonce à l'interface (bandeau).
        let sent = sink.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].message_key, "notice.VAULT_UNAVAILABLE");
        assert!(sent[0].active);
        // Lisible (notice_list, doctor).
        assert_eq!(notices.snapshot(), sent);
    }

    #[derive(Clone, Default)]
    struct Journal(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Journal {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Journal {
        type Writer = Journal;
        fn make_writer(&'a self) -> Journal {
            self.clone()
        }
    }

    #[test]
    fn enf_err_003_degraded_mode_reaches_the_json_journal_as_warn() {
        let journal = Journal::default();
        let (subscriber, _h) = collabview_engine::telemetry::build_subscriber(
            journal.clone(),
            collabview_engine::config::LogLevel::Info,
            "test",
        );
        tracing::subscriber::with_default(subscriber, || {
            Notices::new()
                .raise(
                    NoticeLevel::Warn,
                    ErrorCode::VaultUnavailable,
                    BTreeMap::new(),
                )
                .unwrap();
        });
        let text = String::from_utf8(journal.0.lock().unwrap().clone()).unwrap();
        let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(line["level"], "WARN");
        // Nom de champ non masqué (`code` l'est : code OAuth, ENF-OBS-004).
        assert_eq!(line["error_code"], "VAULT_UNAVAILABLE");
    }

    #[test]
    fn enf_err_003_modes_are_kept_in_order_and_cleared_explicitly() {
        let (_logs, _guard) = LogCapture::install();
        let notices = Notices::new();
        let sink = Arc::new(Recorder::default());
        notices.attach(sink.clone());
        notices
            .raise(
                NoticeLevel::Warn,
                ErrorCode::VaultUnavailable,
                BTreeMap::new(),
            )
            .unwrap();
        notices
            .raise(
                NoticeLevel::Error,
                ErrorCode::ConfigInvalid,
                BTreeMap::new(),
            )
            .unwrap();
        // Doublon : ni ajouté ni réannoncé.
        notices
            .raise(
                NoticeLevel::Warn,
                ErrorCode::VaultUnavailable,
                BTreeMap::new(),
            )
            .unwrap();
        let codes: Vec<_> = notices.snapshot().iter().map(|n| n.code).collect();
        assert_eq!(
            codes,
            [ErrorCode::VaultUnavailable, ErrorCode::ConfigInvalid]
        );
        notices.clear(ErrorCode::VaultUnavailable).unwrap();
        let codes: Vec<_> = notices.snapshot().iter().map(|n| n.code).collect();
        assert_eq!(codes, [ErrorCode::ConfigInvalid]);
        let sent = sink.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 3);
        assert!(!sent[2].active, "levée annoncée avec active = false");
    }

    #[test]
    fn enf_err_003_emission_failure_is_reported_and_mode_kept() {
        let (logs, _guard) = LogCapture::install();
        let notices = Notices::new();
        notices.attach(Arc::new(Recorder(Mutex::default(), true)));
        let e = notices
            .raise(NoticeLevel::Warn, ErrorCode::TestBuild, BTreeMap::new())
            .unwrap_err();
        assert!(e.to_string().contains("fenêtre fermée"));
        assert_eq!(notices.snapshot().len(), 1);
        assert!(logs.entries().iter().any(|e| e.level == Level::ERROR));
    }

    #[test]
    fn enf_err_003_mode_raised_before_the_interface_exists_is_readable() {
        let (_logs, _guard) = LogCapture::install();
        let notices = Notices::new();
        notices
            .raise(NoticeLevel::Warn, ErrorCode::TestBuild, BTreeMap::new())
            .unwrap();
        assert_eq!(notices.snapshot()[0].code, ErrorCode::TestBuild);
    }
}
