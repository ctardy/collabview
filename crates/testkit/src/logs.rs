//! Capture des journaux `tracing` d'un test (ENF-OBS-001, ENF-COL-003).
//!
//! Un abonné **global** unique (installé une fois par binaire de test)
//! renvoie chaque événement vers la capture du **fil courant**, s'il y en a
//! une. Un abonné par fil (`set_default`) ne convient pas : quand les tests
//! tournent en parallèle, le cache d'intérêt des sites d'appel de `tracing`
//! peut être calculé sur un fil sans abonné et faire perdre des événements.
//! Utiliser un exécuteur tokio `current_thread` (défaut de `#[tokio::test]`)
//! pour que les tâches du test écrivent dans la capture.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::Registry;

/// Une entrée de journal capturée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    /// Niveau.
    pub level: Level,
    /// Cible (`target`).
    pub target: String,
    /// Message (`msg`).
    pub message: String,
    /// Autres champs, rendus en texte.
    pub fields: BTreeMap<String, String>,
}

impl Captured {
    /// Valeur d'un champ.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }

    /// Toute la ligne en texte (message et champs), pour rechercher une
    /// valeur qui ne doit pas apparaître (secret).
    #[must_use]
    pub fn as_text(&self) -> String {
        let mut s = format!("{} {} {}", self.level, self.target, self.message);
        for (k, v) in &self.fields {
            s.push_str(&format!(" {k}={v}"));
        }
        s
    }
}

/// Entrées capturées ; clonable, partagée avec la couche.
#[derive(Debug, Clone, Default)]
pub struct LogCapture(Arc<Mutex<Vec<Captured>>>);

impl LogCapture {
    /// Installe la capture (tous niveaux) pour le fil courant. Garder le
    /// garde vivant pendant tout le test.
    ///
    /// # Panics
    /// Si un autre abonné global a déjà été installé dans ce binaire de test.
    #[must_use]
    pub fn install() -> (Self, CaptureGuard) {
        static GLOBAL: OnceLock<()> = OnceLock::new();
        GLOBAL.get_or_init(|| {
            let subscriber = Registry::default().with(CaptureLayer);
            if let Err(e) = tracing::subscriber::set_global_default(subscriber) {
                panic!("LogCapture : abonné global déjà installé : {e}");
            }
        });
        let capture = Self::default();
        let previous = CURRENT.with(|c| c.replace(Some(capture.clone())));
        (capture, CaptureGuard { previous })
    }

    /// Toutes les entrées, dans l'ordre.
    #[must_use]
    pub fn entries(&self) -> Vec<Captured> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Entrées dont le message vaut `message`.
    #[must_use]
    pub fn with_message(&self, message: &str) -> Vec<Captured> {
        self.entries()
            .into_iter()
            .filter(|e| e.message == message)
            .collect()
    }

    /// Tout le journal en texte.
    #[must_use]
    pub fn text(&self) -> String {
        self.entries()
            .iter()
            .map(Captured::as_text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

thread_local! {
    static CURRENT: RefCell<Option<LogCapture>> = const { RefCell::new(None) };
}

/// Garde de [`LogCapture::install`] : rétablit la capture précédente du fil.
#[derive(Debug)]
pub struct CaptureGuard {
    previous: Option<LogCapture>,
}

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CURRENT.with(|c| {
            *c.borrow_mut() = previous;
        });
    }
}

struct CaptureLayer;

#[derive(Default)]
struct FieldVisitor {
    message: String,
    fields: BTreeMap<String, String>,
}

impl Visit for FieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            value.clone_into(&mut self.message);
        } else {
            self.fields
                .insert(field.name().to_owned(), value.to_owned());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let text = format!("{value:?}");
        if field.name() == "message" {
            self.message = text;
        } else {
            self.fields.insert(field.name().to_owned(), text);
        }
    }
}

impl<S: Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let Some(capture) = CURRENT.with(|c| c.borrow().clone()) else {
            return;
        };
        let mut v = FieldVisitor::default();
        event.record(&mut v);
        let meta = event.metadata();
        capture
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Captured {
                level: *meta.level(),
                target: meta.target().to_owned(),
                message: v.message,
                fields: v.fields,
            });
    }
}
