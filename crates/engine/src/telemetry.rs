//! Journaux structurés JSON (10 §2) : ENF-OBS-003, ENF-OBS-004, ENF-ERR-004.
//!
//! Une ligne JSON par événement, avec les champs `ts` (UTC, RFC 3339 à la
//! milliseconde), `level`, `target`, `msg`, `app_version`, `session_id`
//! (un par lancement), puis les champs des spans englobants (corrélation :
//! `request_id`, `runtime_id`, `run_id`, `op`…) et ceux de l'événement.
//!
//! Masquage des secrets par construction (ENF-OBS-004, ENF-SEC-001) :
//! - champ dont le nom est sensible (voir [`is_sensitive_key`]) : valeur
//!   remplacée par `[REDACTED]` quel que soit son type ;
//! - toute valeur texte (message compris) passe par [`redact_text`] :
//!   jetons JWT, `Bearer …`, jetons Google opaques (`ya29.…`,
//!   `GOCSPX-…`, jeton de rafraîchissement `1//…`), hôte des URL de
//!   runtime (`*.colab.dev`, seul le chemin reste, la requête est retirée),
//!   hôte de runtime écrit seul, et valeur associée à une clé sensible
//!   (`*token`, `authorization`, `client_secret`, `code`, `code_verifier`,
//!   `password`, `api_key`) ;
//! - un champ qui porte le nom d'une clé réservée (`ts`, `level`, `target`,
//!   `msg`, `app_version`, `session_id`) est renommé `field.<nom>`.
//! - `SecretString` s'affiche `[REDACTED]` (`collabview-core`).

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};
use time::macros::format_description;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Registry, reload};

use crate::config::LogLevel;
use crate::metrics::{
    Metrics, MetricsLayer, MetricsSnapshot, Rejection, RejectionSink, metric_filter,
};

pub use collabview_core::secret::REDACTED;

/// Erreur d'initialisation ou de pilotage des journaux.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// Un abonné global est déjà installé.
    #[error("abonné de journalisation global déjà installé : {0}")]
    AlreadyInstalled(String),
    /// Le niveau n'a pas pu être changé.
    #[error("changement du niveau de journal impossible : {0}")]
    Reload(String),
    /// Le dossier des journaux n'a pas pu être préparé.
    #[error("dossier de journaux {path} : {detail}")]
    LogDir {
        /// Dossier demandé.
        path: String,
        /// Erreur rapportée.
        detail: String,
    },
}

fn level_filter(level: LogLevel) -> LevelFilter {
    match level {
        LogLevel::Error => LevelFilter::ERROR,
        LogLevel::Warn => LevelFilter::WARN,
        LogLevel::Info => LevelFilter::INFO,
        LogLevel::Debug => LevelFilter::DEBUG,
    }
}

/// Poignée de pilotage des journaux : change le niveau sans redémarrage
/// (ENF-OBS-003).
#[derive(Clone)]
pub struct TelemetryHandle {
    level: reload::Handle<LevelFilter, Registry>,
    session_id: Arc<str>,
    metrics: Metrics,
}

impl TelemetryHandle {
    /// Change le niveau minimal des journaux.
    ///
    /// # Errors
    /// [`TelemetryError::Reload`] si l'abonné n'existe plus.
    pub fn set_level(&self, level: LogLevel) -> Result<(), TelemetryError> {
        self.level
            .reload(level_filter(level))
            .map_err(|e| TelemetryError::Reload(e.to_string()))?;
        tracing::info!(op = "log_level_changed", new_level = ?level, "niveau de journal modifié");
        Ok(())
    }

    /// Identifiant de session de ce lancement (`session_id`).
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Métriques locales depuis le lancement (ENF-OBS-010, 10 §4).
    #[must_use]
    pub fn metrics(&self) -> MetricsSnapshot {
        self.metrics.snapshot()
    }
}

/// Message de la ligne `WARN` d'un refus de mesure (ENF-OBS-010, 10 §4).
pub const REJECTION_MSG: &str = "mesure refusée (champ absent ou hors règle) ; refus suivants de cette nature comptés sans journal";

/// Construit l'abonné JSON (sans l'installer) : utile aux tests
/// (`tracing::subscriber::with_default`) et à [`init_global`].
///
/// Deux couches, chacune avec son filtre (décision du 2026-12-12) : le
/// journal JSON, au niveau rechargeable (ENF-OBS-003), et les métriques
/// (ENF-OBS-010), qui lisent les événements marqués `metric` quel que soit
/// le niveau du journal.
pub fn build_subscriber<W>(
    make_writer: W,
    level: LogLevel,
    app_version: &str,
) -> (
    impl Subscriber + Send + Sync + for<'a> LookupSpan<'a>,
    TelemetryHandle,
)
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let (filter, level_handle) = reload::Layer::new(level_filter(level));
    let session_id: Arc<str> = Arc::from(uuid::Uuid::new_v4().to_string());
    let core = Arc::new(JsonCore {
        make_writer,
        app_version: app_version.to_owned(),
        session_id: Arc::clone(&session_id),
    });
    let layer = JsonLayer {
        core: Arc::clone(&core),
    };
    let reject_level = level_handle.clone();
    let on_reject: RejectionSink = Arc::new(move |r: Rejection| {
        // Niveau courant du journal ; une poignée sans abonné (abonné
        // libéré) n'empêche pas d'écrire : le refus reste visible.
        let enabled = reject_level
            .with_current(|f| *f >= LevelFilter::WARN)
            .unwrap_or(true);
        if !enabled {
            return;
        }
        // Aucun champ `metric` : la ligne n'est jamais une mesure.
        let mut line = core.header(Level::WARN, "collabview_engine::metrics");
        line.insert("op".to_owned(), Value::String("metrics".to_owned()));
        line.insert("metric_kind".to_owned(), Value::String(r.kind.to_owned()));
        line.insert("reason".to_owned(), Value::String(r.reason.to_owned()));
        line.insert("msg".to_owned(), Value::String(REJECTION_MSG.to_owned()));
        core.write(line, None);
    });
    let metrics = Metrics::default();
    let subscriber = Registry::default().with(layer.with_filter(filter)).with(
        MetricsLayer {
            metrics: metrics.clone(),
            on_reject,
        }
        .with_filter(metric_filter()),
    );
    (
        subscriber,
        TelemetryHandle {
            level: level_handle,
            session_id,
            metrics,
        },
    )
}

/// Installe l'abonné JSON comme abonné global du processus.
///
/// # Errors
/// [`TelemetryError::AlreadyInstalled`] si un abonné global existe déjà.
pub fn init_global<W>(
    make_writer: W,
    level: LogLevel,
    app_version: &str,
) -> Result<TelemetryHandle, TelemetryError>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let (subscriber, handle) = build_subscriber(make_writer, level, app_version);
    tracing::subscriber::set_global_default(subscriber)
        .map_err(|e| TelemetryError::AlreadyInstalled(e.to_string()))?;
    Ok(handle)
}

/// Nombre de fichiers (jours) de journal gardés (10 §2).
pub const LOG_FILES_KEPT: usize = 14;
/// Taille maximale d'un fichier de journal : 50 Mio (10 §2).
pub const LOG_FILE_MAX_BYTES: u64 = 50 * 1024 * 1024;
/// Texte de la ligne `WARN` écrite quand le fichier du jour est plein.
pub const FULL_MARKER: &str = "journal plein";

const FILE_PREFIX: &str = "collabview.";
const FILE_SUFFIX: &str = ".log";
/// Octets relus en fin de fichier pour savoir si `FULL_MARKER` y figure.
const TAIL_PROBE_BYTES: u64 = 4096;

/// Date du jour (UTC) ; injectable pour les tests.
pub type TodayFn = Arc<dyn Fn() -> time::Date + Send + Sync>;

/// Fichier du jour ouvert.
struct DayFile {
    date: time::Date,
    file: std::fs::File,
    written: u64,
    full: bool,
}

struct CappedState {
    dir: PathBuf,
    max_bytes: u64,
    keep: usize,
    today: TodayFn,
    current: Option<DayFile>,
}

/// Écrivain de fichiers de journal (10 §2, décision du 2026-12-11) : un
/// fichier par jour UTC `collabview.AAAA-MM-JJ.log`, `keep` jours gardés,
/// au plus `max_bytes` octets de lignes par fichier. Au-delà, les lignes
/// suivantes du jour sont abandonnées et **une seule** ligne `WARN`
/// [`FULL_MARKER`] est écrite (détectée en fin de fichier après un
/// redémarrage, pour ne pas la répéter).
#[derive(Clone)]
pub struct CappedFileWriter {
    state: Arc<std::sync::Mutex<CappedState>>,
}

fn day_file_name(date: time::Date) -> String {
    format!(
        "{FILE_PREFIX}{:04}-{:02}-{:02}{FILE_SUFFIX}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

fn full_line(max_bytes: u64) -> String {
    let mut line = Map::new();
    match timestamp() {
        Ok(ts) => line.insert("ts".to_owned(), Value::String(ts)),
        Err(e) => line.insert("ts_error".to_owned(), Value::String(e.to_string())),
    };
    line.insert("level".to_owned(), Value::String("WARN".to_owned()));
    line.insert(
        "target".to_owned(),
        Value::String("collabview::telemetry".to_owned()),
    );
    line.insert(
        "msg".to_owned(),
        Value::String(format!(
            "{FULL_MARKER} : lignes suivantes abandonnées jusqu'au jour suivant"
        )),
    );
    line.insert("max_bytes".to_owned(), Value::from(max_bytes));
    let mut text = Value::Object(line).to_string();
    text.push('\n');
    text
}

impl CappedState {
    fn open_day(&mut self, date: time::Date) -> io::Result<()> {
        use std::io::{Read as _, Seek as _, SeekFrom};
        crate::fs::create_private_dir_all(&self.dir)?;
        let path = self.dir.join(day_file_name(date));
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&path)?;
        let written = file.metadata()?.len();
        let probe = written.min(TAIL_PROBE_BYTES);
        let mut tail = Vec::new();
        file.seek(SeekFrom::Start(written - probe))?;
        (&file).take(probe).read_to_end(&mut tail)?;
        let full = String::from_utf8_lossy(&tail).contains(FULL_MARKER);
        self.current = Some(DayFile {
            date,
            file,
            written,
            full,
        });
        self.purge()
    }

    /// Supprime les fichiers de journal au-delà des `keep` plus récents.
    fn purge(&self) -> io::Result<()> {
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)?
            .filter_map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()).ok())
            .filter(|n| n.starts_with(FILE_PREFIX) && n.ends_with(FILE_SUFFIX))
            .collect();
        names.sort();
        let excess = names.len().saturating_sub(self.keep);
        for name in names.into_iter().take(excess) {
            std::fs::remove_file(self.dir.join(name))?;
        }
        Ok(())
    }

    fn write_line(&mut self, buf: &[u8]) -> io::Result<()> {
        let today = (self.today)();
        if self.current.as_ref().is_none_or(|c| c.date != today) {
            self.current = None;
            self.open_day(today)?;
        }
        let max = self.max_bytes;
        let Some(day) = self.current.as_mut() else {
            return Err(io::Error::other("fichier de journal du jour non ouvert"));
        };
        if day.full {
            // Abandon annoncé une fois par la ligne FULL_MARKER.
            return Ok(());
        }
        let len = u64::try_from(buf.len()).map_err(io::Error::other)?;
        if day.written.saturating_add(len) > max {
            let warn = full_line(max);
            day.file.write_all(warn.as_bytes())?;
            day.written = day.written.saturating_add(warn.len() as u64);
            day.full = true;
            return Ok(());
        }
        day.file.write_all(buf)?;
        day.written += len;
        Ok(())
    }
}

impl CappedFileWriter {
    /// Écrivain avec seuil, durée de conservation et date injectés.
    ///
    /// # Errors
    /// [`TelemetryError::LogDir`] si le dossier ou le fichier du jour ne
    /// peut pas être ouvert.
    pub fn with_limits(
        dir: &Path,
        max_bytes: u64,
        keep: usize,
        today: TodayFn,
    ) -> Result<Self, TelemetryError> {
        let mut state = CappedState {
            dir: dir.to_path_buf(),
            max_bytes,
            keep,
            today,
            current: None,
        };
        let date = (state.today)();
        state.open_day(date).map_err(|e| TelemetryError::LogDir {
            path: dir.display().to_string(),
            detail: e.to_string(),
        })?;
        Ok(Self {
            state: Arc::new(std::sync::Mutex::new(state)),
        })
    }
}

/// Écriture d'une ligne dans [`CappedFileWriter`].
pub struct CappedLineWriter<'a>(&'a CappedFileWriter);

impl io::Write for CappedLineWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self
            .0
            .state
            .lock()
            .map_err(|_| io::Error::other("verrou du journal empoisonné"))?;
        state.write_line(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for CappedFileWriter {
    type Writer = CappedLineWriter<'a>;
    fn make_writer(&'a self) -> Self::Writer {
        CappedLineWriter(self)
    }
}

/// Fichiers de journal de production : 50 Mio par fichier, 14 jours, date
/// UTC du système, dans un dossier injecté (ENF-TST-004).
///
/// # Errors
/// [`TelemetryError::LogDir`] si le dossier ne peut pas être préparé.
pub fn file_writer(dir: &Path) -> Result<CappedFileWriter, TelemetryError> {
    CappedFileWriter::with_limits(
        dir,
        LOG_FILE_MAX_BYTES,
        LOG_FILES_KEPT,
        Arc::new(|| time::UtcDateTime::now().date()),
    )
}

/// Installe le hook de panique : la panique est journalisée en `ERROR`
/// (sans secret : le texte passe par le masquage) avant la fin du
/// processus (ENF-ERR-004). Le hook par défaut n'est pas rappelé : il
/// écrirait le message brut, non masqué, sur la sortie d'erreur
/// (ENF-SEC-001) ; une ligne masquée y est écrite à sa place.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<charge de panique non textuelle>".to_owned());
        let location = info.location().map_or_else(
            || "<inconnue>".to_owned(),
            |l| format!("{}:{}", l.file(), l.line()),
        );
        tracing::error!(
            target: "collabview::panic",
            panic_payload = %payload,
            panic_location = %location,
            "panique"
        );
        eprintln!(
            "collabview : panique à {location} : {}",
            redact_text(&payload)
        );
    }));
}

/// Le nom de champ ou de clé désigne-t-il un secret ? Comparaison sans
/// casse, `-` et `_` confondus, sur le dernier segment d'un nom pointé.
#[must_use]
pub fn is_sensitive_key(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    let norm = last.to_ascii_lowercase().replace('-', "_");
    norm.ends_with("token") || SENSITIVE_KEYS.contains(&norm.as_str())
}

/// Noms (normalisés) de clés dont la valeur est un secret, en plus de tout
/// nom terminé par `token`. `code` est le code d'autorisation OAuth : un
/// code d'erreur se journalise sous un autre nom (`error_code`).
pub const SENSITIVE_KEYS: &[&str] = &[
    "authorization",
    "client_secret",
    "code",
    "code_verifier",
    "password",
    "api_key",
];

fn is_b64url(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Masque les jetons JWT (`eyJ….….…`).
fn redact_jwt(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i + 3 <= bytes.len() {
        let boundary = i == 0 || !is_b64url(bytes[i - 1]);
        if boundary && &bytes[i..i + 3] == b"eyJ" {
            // Trois segments base64url séparés par deux points.
            let mut j = i;
            let mut dots = 0;
            while j < bytes.len() && (is_b64url(bytes[j]) || (bytes[j] == b'.' && dots < 2)) {
                if bytes[j] == b'.' {
                    dots += 1;
                }
                j += 1;
            }
            if dots == 2 {
                out.push_str(&text[copied..i]);
                out.push_str(REDACTED);
                copied = j;
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&text[copied..]);
    out
}

/// Masque la valeur qui suit `Bearer ` (sans casse).
fn redact_bearer(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(pos) = lower[search..].find("bearer ") {
        let start = search + pos + "bearer ".len();
        let end = text[start..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || "-._~+/=".contains(c)))
            .map_or(text.len(), |n| start + n);
        if end > start && !text[start..end].starts_with(REDACTED) {
            out.push_str(&text[copied..start]);
            out.push_str(REDACTED);
            copied = end;
        }
        search = end.max(start);
    }
    out.push_str(&text[copied..]);
    out
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Masque la valeur associée à une clé sensible dans un texte libre :
/// `token=…`, `"access_token": "…"`, `token: …`, `("Authorization", "…")`.
fn redact_key_values(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut i = 0;
    let len = text.len();
    while i < len {
        let Some(c) = text[i..].chars().next() else {
            break;
        };
        if !is_key_char(c) {
            i += c.len_utf8();
            continue;
        }
        // Lecture d'une clé complète.
        let key_end = text[i..]
            .find(|c: char| !is_key_char(c))
            .map_or(len, |n| i + n);
        let key = &text[i..key_end];
        if !is_sensitive_key(key) {
            i = key_end;
            continue;
        }
        // Guillemet fermant éventuel, espaces, séparateur, espaces, guillemet ouvrant.
        let rest = &text[key_end..];
        let mut j = key_end;
        let skip = |j: &mut usize, pred: &dyn Fn(char) -> bool| {
            while let Some(c) = text[*j..].chars().next() {
                if pred(c) {
                    *j += c.len_utf8();
                } else {
                    break;
                }
            }
        };
        if rest.starts_with('"') || rest.starts_with('\'') {
            j += 1;
        }
        skip(&mut j, &|c| c == ' ');
        let Some(sep) = text[j..].chars().next() else {
            i = key_end;
            continue;
        };
        if !matches!(sep, ':' | '=' | ',') {
            i = key_end;
            continue;
        }
        j += 1;
        skip(&mut j, &|c| c == ' ');
        let quote = text[j..].chars().next().filter(|c| *c == '"' || *c == '\'');
        let value_start = j + quote.map_or(0, char::len_utf8);
        let value_end = match quote {
            Some(q) => {
                let mut k = value_start;
                let mut escaped = false;
                while let Some(c) = text[k..].chars().next() {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == q {
                        break;
                    }
                    k += c.len_utf8();
                }
                k
            }
            None => text[value_start..]
                .find(|c: char| c.is_whitespace() || ",;}&)]\"'".contains(c))
                .map_or(len, |n| value_start + n),
        };
        if value_end > value_start && &text[value_start..value_end] != REDACTED {
            out.push_str(&text[copied..value_start]);
            out.push_str(REDACTED);
            copied = value_end;
        }
        i = value_end.max(key_end);
    }
    out.push_str(&text[copied..]);
    out
}

/// Masque les secrets reconnaissables dans un texte libre : `Bearer …`,
/// jetons JWT, puis valeurs associées à une clé sensible.
#[must_use]
pub fn redact_text(text: &str) -> String {
    let text = redact_runtime_urls(text);
    let text = redact_bare_runtime_hosts(&text);
    let text = redact_prefixed(&text, "ya29.", is_opaque_token_char, 1);
    let text = redact_prefixed(&text, "GOCSPX-", is_opaque_token_char, 1);
    // Jeton de rafraîchissement Google (`1//…`, une centaine de caractères
    // observés) : au moins 16 caractères après le préfixe, pour ne pas
    // masquer un chemin du type `a/1//b`.
    let text = redact_prefixed(&text, "1//", is_opaque_token_char, REFRESH_TOKEN_MIN_BODY);
    redact_key_values(&redact_jwt(&redact_bearer(&text)))
}

/// Longueur minimale du corps d'un jeton `1//…` reconnu dans un texte libre.
const REFRESH_TOKEN_MIN_BODY: usize = 16;

fn is_host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '.'
}

/// Hôte de runtime écrit seul, sans schéma (ex. champ `host`) :
/// `<sous-domaine>.<région>.prod.r.colab.dev` devient
/// `[REDACTED].colab.dev`, comme dans une URL (CONNAISSANCES : le
/// sous-domaine identifie la machine).
fn redact_bare_runtime_hosts(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(pos) = lower[search..].find(RUNTIME_HOST_SUFFIX) {
        let suffix_start = search + pos;
        let suffix_end = suffix_start + RUNTIME_HOST_SUFFIX.len();
        search = suffix_end;
        // L'hôte se poursuit après `.colab.dev` : ce n'est pas un runtime.
        if text[suffix_end..].chars().next().is_some_and(is_host_char) {
            continue;
        }
        let host_start = text[copied..suffix_start]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_host_char(*c))
            .last()
            .map_or(suffix_start, |(i, _)| copied + i);
        if host_start < suffix_start {
            out.push_str(&text[copied..host_start]);
            out.push_str(REDACTED);
            out.push_str(RUNTIME_HOST_SUFFIX);
            copied = suffix_end;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn is_opaque_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'
}

/// Masque `<préfixe><caractères du jeton>` (jetons Google opaques), si le
/// corps compte au moins `min_body` caractères.
fn redact_prefixed(
    text: &str,
    prefix: &str,
    is_token_char: fn(char) -> bool,
    min_body: usize,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(pos) = text[search..].find(prefix) {
        let start = search + pos;
        let boundary = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_token_char(c));
        let body = start + prefix.len();
        let end = text[body..]
            .find(|c: char| !is_token_char(c))
            .map_or(text.len(), |n| body + n);
        if boundary && end >= body + min_body.max(1) {
            out.push_str(&text[copied..start]);
            out.push_str(REDACTED);
            copied = end;
        }
        search = end.max(body);
    }
    out.push_str(&text[copied..]);
    out
}

/// Domaine des serveurs Jupyter des runtimes (`connectionInfo.url`).
const RUNTIME_HOST_SUFFIX: &str = ".colab.dev";

/// URL de runtime : l'hôte (qui identifie le runtime) est masqué, le chemin
/// est gardé, la requête et le fragment (jeton possible) sont retirés.
fn redact_runtime_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(pos) = text[search..].find("://") {
        let host_start = search + pos + 3;
        let url_end = text[host_start..]
            .find(|c: char| c.is_whitespace() || "\"'<>()[]{}`,".contains(c))
            .map_or(text.len(), |n| host_start + n);
        let host_end = text[host_start..url_end]
            .find(['/', '?', '#'])
            .map_or(url_end, |n| host_start + n);
        let host = &text[host_start..host_end];
        let host_name = host.rsplit('@').next().unwrap_or(host);
        let host_name = host_name.split(':').next().unwrap_or(host_name);
        if host_name
            .to_ascii_lowercase()
            .ends_with(RUNTIME_HOST_SUFFIX)
        {
            let path_end = text[host_end..url_end]
                .find(['?', '#'])
                .map_or(url_end, |n| host_end + n);
            out.push_str(&text[copied..host_start]);
            out.push_str(REDACTED);
            out.push_str(RUNTIME_HOST_SUFFIX);
            out.push_str(&text[host_end..path_end]);
            if path_end < url_end {
                out.push('?');
                out.push_str(REDACTED);
            }
            copied = url_end;
        }
        search = url_end.max(host_start);
    }
    out.push_str(&text[copied..]);
    out
}

/// Clés posées par la couche elle-même, jamais remplacées par un champ.
pub const RESERVED_KEYS: &[&str] = &["ts", "level", "target", "msg", "app_version", "session_id"];

/// Champs enregistrés d'un span (corrélation).
#[derive(Default)]
struct SpanFields(Map<String, Value>);

/// Collecte des champs avec masquage à l'entrée.
struct JsonVisitor<'a>(&'a mut Map<String, Value>);

impl JsonVisitor<'_> {
    fn put(&mut self, field: &Field, value: Value) {
        let name = field.name();
        let value = if is_sensitive_key(name) {
            Value::String(REDACTED.to_owned())
        } else {
            match value {
                Value::String(s) => Value::String(redact_text(&s)),
                other => other,
            }
        };
        // Le message de l'événement devient `msg` ; tout autre champ qui
        // porte le nom d'une clé réservée est renommé `field.<nom>`, jamais
        // écrasé ni écrasant.
        let key = if name == "message" {
            "msg".to_owned()
        } else if RESERVED_KEYS.contains(&name) {
            format!("field.{name}")
        } else {
            name.to_owned()
        };
        self.0.insert(key, value);
    }
}

impl Visit for JsonVisitor<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.put(field, Value::String(value.to_owned()));
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.put(field, Value::from(value));
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.put(field, Value::from(value));
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.put(field, Value::from(value));
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.put(field, Value::Bool(value));
    }
    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.put(field, Value::String(value.to_string()));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.put(field, Value::String(format!("{value:?}")));
    }
}

/// Écriture d'une ligne du journal JSON, partagée par la couche JSON et
/// par le journal des refus de mesure (ENF-OBS-010, 10 §4).
struct JsonCore<W> {
    make_writer: W,
    app_version: String,
    session_id: Arc<str>,
}

impl<W: for<'a> MakeWriter<'a>> JsonCore<W> {
    /// Début d'une ligne : `ts`, `level`, `target`, `app_version`,
    /// `session_id`.
    fn header(&self, level: Level, target: &str) -> Map<String, Value> {
        let mut line = Map::new();
        match timestamp() {
            Ok(ts) => {
                line.insert("ts".to_owned(), Value::String(ts));
            }
            Err(e) => {
                // Erreur explicite dans la ligne : `ts` nul et cause jointe.
                line.insert("ts".to_owned(), Value::Null);
                line.insert("ts_error".to_owned(), Value::String(e.to_string()));
            }
        }
        line.insert(
            "level".to_owned(),
            Value::String(level_name(level).to_owned()),
        );
        line.insert("target".to_owned(), Value::String(target.to_owned()));
        line.insert(
            "app_version".to_owned(),
            Value::String(self.app_version.clone()),
        );
        line.insert(
            "session_id".to_owned(),
            Value::String(self.session_id.to_string()),
        );
        line
    }

    fn write(&self, line: Map<String, Value>, meta: Option<&Metadata<'_>>) {
        let mut text = Value::Object(line).to_string();
        text.push('\n');
        let result = match meta {
            Some(m) => self
                .make_writer
                .make_writer_for(m)
                .write_all(text.as_bytes()),
            None => self.make_writer.make_writer().write_all(text.as_bytes()),
        };
        if let Err(e) = result {
            // Dernier recours visible : le journal lui-même est en panne.
            eprintln!("collabview : écriture du journal impossible : {e}");
        }
    }
}

/// Couche JSON : une ligne par événement (10 §2).
struct JsonLayer<W> {
    core: Arc<JsonCore<W>>,
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::ERROR => "ERROR",
        Level::WARN => "WARN",
        Level::INFO => "INFO",
        Level::DEBUG => "DEBUG",
        Level::TRACE => "TRACE",
    }
}

/// Horodatage UTC à la milliseconde. Un échec de formatage n'est jamais
/// remplacé par une fausse valeur : il est rendu explicitement.
fn timestamp() -> Result<String, time::error::Format> {
    let format =
        format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");
    time::UtcDateTime::now().format(&format)
}

impl<S, W> Layer<S> for JsonLayer<W>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'a> MakeWriter<'a> + 'static,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let mut fields = SpanFields::default();
        attrs.record(&mut JsonVisitor(&mut fields.0));
        span.extensions_mut().insert(fields);
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let mut ext = span.extensions_mut();
        if let Some(fields) = ext.get_mut::<SpanFields>() {
            values.record(&mut JsonVisitor(&mut fields.0));
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut line = self.core.header(*meta.level(), meta.target());
        if let Some(scope) = ctx.event_scope(event) {
            for span in scope.from_root() {
                if let Some(fields) = span.extensions().get::<SpanFields>() {
                    for (k, v) in &fields.0 {
                        line.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        event.record(&mut JsonVisitor(&mut line));
        self.core.write(line, Some(meta));
    }
}
