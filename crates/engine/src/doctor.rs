//! Diagnostic `doctor` partagé entre la CLI (`collabview-cli doctor
//! [--json]`) et l'écran Diagnostic (10 §3, EXF-DIAG-001 à 003).
//!
//! - Une ligne par vérification du tableau 10 §3, dans son ordre, chacune
//!   bornée par un délai (10 s, EXF-DIAG-001) ; un délai dépassé est une
//!   erreur de la ligne, les suivantes sont exécutées quand même.
//! - Lecture seule : seuls `subscription`, `runtimespecs` et `runtimes.list`
//!   sont appelés ; aucune création ni suppression (EXF-DIAG-003).
//! - Rapport sans secret ni chemin personnel complet : le dossier de
//!   l'utilisateur est remplacé par `~` (EXF-DIAG-002). Les erreurs Colab
//!   sont rendues par leur code du registre (02 §4) et leur message, dont
//!   les identifiants de compte sont déjà masqués (CONNAISSANCES).
//! - Lignes sans objet au jalon 2 : base de données et garde-fous
//!   (jalon 4), webview en CLI, canal de mise à jour (`collabview-updater`
//!   pas encore livré). Elles sont rendues `not_applicable`, jamais `ok`.
//!
//! Codes de sortie (10 §3) : 0 tout va bien, 1 avertissement, 2 erreur.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use collabview_core::auth::{AuthState, VaultUnavailableCause};
use collabview_core::colab::ColabError;
use collabview_core::expiry::{ClockSkewCell, SKEW_WARN_THRESHOLD};
use collabview_core::ports::ColabControl;
use serde::Serialize;

use crate::config::{ConfigError, LoadedConfig, ValueSource};

/// Délai de chaque vérification (EXF-DIAG-001).
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// Espace libre en dessous duquel la ligne `data_dir` avertit (10 §3).
pub const LOW_SPACE_BYTES: u64 = 1 << 30;

/// Résultat d'une ligne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// Vérification réussie.
    Ok,
    /// Ligne informative.
    Info,
    /// Avertissement (action conseillée).
    Warn,
    /// Erreur.
    Error,
    /// Sans objet à ce jalon ou dans ce contexte.
    NotApplicable,
}

impl CheckStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Info => "INFO",
            Self::Warn => "AVERTISSEMENT",
            Self::Error => "ERREUR",
            Self::NotApplicable => "SANS OBJET",
        }
    }
}

/// Une ligne du rapport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckLine {
    /// Identifiant stable de la vérification.
    pub id: &'static str,
    /// Résultat.
    pub status: CheckStatus,
    /// Détail lisible, sans secret, chemins sous `~`.
    pub detail: String,
}

/// Rapport complet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// Lignes, dans l'ordre du tableau 10 §3.
    pub checks: Vec<CheckLine>,
}

#[derive(Serialize)]
struct JsonReport<'a> {
    checks: &'a [CheckLine],
    exit_code: u8,
}

impl DoctorReport {
    /// Code de sortie : 2 si une erreur, 1 si un avertissement, sinon 0.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        if self.checks.iter().any(|c| c.status == CheckStatus::Error) {
            2
        } else if self.checks.iter().any(|c| c.status == CheckStatus::Warn) {
            1
        } else {
            0
        }
    }

    /// Ligne d'identifiant `id`.
    #[must_use]
    pub fn line(&self, id: &str) -> Option<&CheckLine> {
        self.checks.iter().find(|c| c.id == id)
    }

    /// Rapport JSON (`--json`), copiable.
    #[must_use]
    pub fn to_json(&self) -> String {
        let report = JsonReport {
            checks: &self.checks,
            exit_code: self.exit_code(),
        };
        // Sérialisation de types simples (chaînes, énumération) : ne peut
        // pas échouer ; si elle échouait, le rapport le dirait.
        serde_json::to_string_pretty(&report)
            .unwrap_or_else(|e| format!("{{\"error\": \"rapport non sérialisable : {e}\"}}"))
    }

    /// Rapport texte, une ligne par vérification.
    #[must_use]
    pub fn to_text(&self) -> String {
        self.checks
            .iter()
            .map(|c| format!("[{}] {} : {}\n", c.status.label(), c.id, c.detail))
            .collect()
    }
}

/// État de connexion vu par `doctor`. Les scopes accordés ne sont connus
/// qu'à la connexion, en mémoire du processus qui l'a faite : ils ne sont
/// pas rapportés ici (05 §3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSnapshot {
    /// État de la machine OAuth (03 §3.1).
    pub state: AuthState,
    /// `oauth.client_id` non vide.
    pub client_id_configured: bool,
}

/// Entrées du diagnostic, fournies par la racine de composition.
pub struct DoctorInputs<'a> {
    /// Version de collabview.
    pub version: &'a str,
    /// Version de la webview : `None` dans la CLI (sans objet) ;
    /// `Some(Err(cause))` si l'application n'a pas pu la lire (ligne en
    /// avertissement, jamais une version supposée).
    pub webview: Option<Result<&'a str, &'a str>>,
    /// Configuration chargée, ou son erreur.
    pub config: Result<&'a LoadedConfig, &'a ConfigError>,
    /// Dossier de données.
    pub data_dir: &'a Path,
    /// Dossier de l'utilisateur, remplacé par `~` (EXF-DIAG-002).
    pub home: Option<&'a Path>,
    /// Ouverture du coffre et du service OAuth, puis construction du client
    /// Colab, exécutée **dans** la ligne `vault`, sous son délai. `None` si
    /// la configuration est refusée (client OAuth inconnu) : lignes `vault`
    /// et `oauth` non vérifiées, en erreur.
    pub connect: Option<ConnectFuture<'a>>,
    /// Sonde (synchrone) du dossier de données, exécutée par
    /// `spawn_blocking` sous le délai : [`probe_data_dir`] hors tests (point
    /// d'injection des tests du délai).
    pub data_dir_probe: fn(PathBuf) -> CheckLine,
    /// Révision du contrat épinglé.
    pub contract_revision: &'a str,
    /// Délai de chaque vérification ([`CHECK_TIMEOUT`] hors tests).
    pub timeout: Duration,
    /// Ligne `database` (intégrité, version de schéma, tailles ;
    /// ENF-RES-006, EXF-DAT-025), calculée par la racine de composition qui
    /// connaît la base ; `None` : rendue « sans objet » avec la raison.
    pub database: Option<(CheckStatus, String)>,
}

/// Résultat de l'ouverture du coffre et du service OAuth.
pub struct Connection {
    /// État de connexion.
    pub auth: AuthSnapshot,
    /// Client Colab ; `None` si aucun ne peut être construit (ex. coffre
    /// indisponible) : les lignes distantes sont alors en erreur.
    pub colab: Option<Arc<dyn ColabControl>>,
    /// Écart d'horloge mesuré par ce client (ENF-RES-009).
    pub skew: Arc<ClockSkewCell>,
}

/// Ouverture différée du coffre et du service OAuth (`Send` : le
/// diagnostic tourne aussi dans une commande Tauri asynchrone) ; `Err` : texte de
/// l'échec, sans secret.
pub type ConnectFuture<'a> = Pin<Box<dyn Future<Output = Result<Connection, String>> + Send + 'a>>;

fn line(id: &'static str, status: CheckStatus, detail: impl Into<String>) -> CheckLine {
    CheckLine {
        id,
        status,
        detail: detail.into(),
    }
}

/// Code du registre d'`AppError` (02 §4) d'une erreur Colab ; `None` pour
/// une erreur du fournisseur de jeton, qui n'a pas de code Colab.
fn colab_code(e: &ColabError) -> Option<&'static str> {
    Some(match e {
        ColabError::RateLimited => "COLAB_RATE_LIMITED",
        ColabError::FailedPrecondition { .. } => "COLAB_FAILED_PRECONDITION",
        ColabError::Unauthorized => "COLAB_UNAUTHORIZED",
        ColabError::Auth(_) => return None,
        ColabError::Rejected { .. } => "COLAB_REJECTED",
        ColabError::PermissionDenied { .. } => "COLAB_PERMISSION_DENIED",
        ColabError::NotFound => "COLAB_NOT_FOUND",
        ColabError::Timeout => "TIMEOUT",
        ColabError::Unavailable { .. } => "COLAB_UNAVAILABLE",
        ColabError::ContractViolation { .. } => "COLAB_CONTRACT_VIOLATION",
    })
}

fn colab_failure(e: &ColabError) -> String {
    match colab_code(e) {
        Some(code) => format!("{code} : {e}"),
        None => e.to_string(),
    }
}

fn vault_code(cause: &VaultUnavailableCause) -> &'static str {
    match cause {
        VaultUnavailableCause::Missing => "VAULT_UNAVAILABLE",
        VaultUnavailableCause::Locked => "VAULT_LOCKED",
        VaultUnavailableCause::Failed => "VAULT_ERROR",
    }
}

/// Exécute `check` dans le délai ; délai dépassé : erreur de la ligne.
async fn bounded<F>(id: &'static str, timeout: Duration, check: F) -> CheckLine
where
    F: Future<Output = CheckLine>,
{
    let result = tokio::time::timeout(timeout, check).await;
    let l = result.unwrap_or_else(|_| timed_out(id, timeout));
    log_line(&l);
    l
}

fn timed_out(id: &'static str, timeout: Duration) -> CheckLine {
    line(
        id,
        CheckStatus::Error,
        format!("délai de {} s dépassé", timeout.as_secs_f32()),
    )
}

fn log_line(l: &CheckLine) {
    let id = l.id;
    match l.status {
        CheckStatus::Error => tracing::error!(op = "doctor_check", id, "vérification en erreur"),
        CheckStatus::Warn => {
            tracing::warn!(op = "doctor_check", id, "vérification en avertissement")
        }
        _ => tracing::info!(op = "doctor_check", id, status = ?l.status, "vérification faite"),
    }
}

fn no_client() -> String {
    "aucun client Colab : connexion impossible (voir les lignes vault et oauth)".to_owned()
}

/// Exécute toutes les vérifications du tableau 10 §3, dans l'ordre.
pub async fn run(inputs: DoctorInputs<'_>) -> DoctorReport {
    let t = inputs.timeout;
    let mut checks = Vec::with_capacity(12);

    checks.push(
        bounded("version", t, async {
            let (status, webview) = match inputs.webview {
                None => (CheckStatus::Info, "sans objet (CLI)".to_owned()),
                Some(Ok(v)) => (CheckStatus::Info, v.to_owned()),
                Some(Err(cause)) => (CheckStatus::Warn, format!("illisible ({cause})")),
            };
            line(
                "version",
                status,
                format!(
                    "collabview {} ; OS {} {} ; webview {webview}",
                    inputs.version,
                    std::env::consts::OS,
                    std::env::consts::ARCH
                ),
            )
        })
        .await,
    );

    checks.push(bounded("config", t, async { config_line(inputs.config) }).await);
    let dir = inputs.data_dir.to_path_buf();
    let probe = inputs.data_dir_probe;
    checks.push(
        bounded("data_dir", t, async move {
            // `metadata` et l'espace libre bloquent (partage réseau lent) :
            // hors de l'exécuteur, sous le délai.
            match tokio::task::spawn_blocking(move || probe(dir)).await {
                Ok(l) => l,
                Err(e) => line(
                    "data_dir",
                    CheckStatus::Error,
                    format!("sonde interrompue : {e}"),
                ),
            }
        })
        .await,
    );
    checks.push(match inputs.database {
        Some((status, detail)) => line("database", status, detail),
        None => line(
            "database",
            CheckStatus::NotApplicable,
            "base non examinée par cet appel",
        ),
    });
    let mut colab: Option<Arc<dyn ColabControl>> = None;
    let mut skew = Arc::new(ClockSkewCell::new());
    let (vault, oauth) = match inputs.connect {
        None => {
            let why = "non vérifié : configuration refusée (voir la ligne config)";
            (
                line("vault", CheckStatus::Error, why),
                line("oauth", CheckStatus::Error, why),
            )
        }
        Some(connect) => match tokio::time::timeout(t, connect).await {
            Err(_) => (
                line(
                    "vault",
                    CheckStatus::Error,
                    format!(
                        "délai de {} s dépassé à l'ouverture du coffre et du service OAuth",
                        t.as_secs_f32()
                    ),
                ),
                line(
                    "oauth",
                    CheckStatus::Error,
                    "non vérifié : délai de la ligne vault dépassé",
                ),
            ),
            Ok(Err(msg)) => (
                line("vault", CheckStatus::Error, msg),
                line(
                    "oauth",
                    CheckStatus::Error,
                    "non vérifié : échec de la ligne vault",
                ),
            ),
            Ok(Ok(conn)) => {
                colab = conn.colab;
                skew = conn.skew;
                (vault_line(&conn.auth), oauth_line(&conn.auth))
            }
        },
    };
    for l in [vault, oauth] {
        log_line(&l);
        checks.push(l);
    }
    let colab = colab.as_deref();

    checks.push(
        bounded("subscription", t, async {
            match colab {
                None => line("subscription", CheckStatus::Error, no_client()),
                Some(c) => match c.get_subscription().await {
                    Ok(s) => line(
                        "subscription",
                        CheckStatus::Ok,
                        format!("niveau {}", s.tier.api_value()),
                    ),
                    Err(e) => line("subscription", CheckStatus::Error, colab_failure(&e)),
                },
            }
        })
        .await,
    );

    checks.push(
        bounded("runtime_specs", t, async {
            match colab {
                None => line("runtime_specs", CheckStatus::Error, no_client()),
                Some(c) => match c.list_runtime_specs().await {
                    Ok(specs) => line(
                        "runtime_specs",
                        CheckStatus::Ok,
                        format!(
                            "{} types, {} éligibles",
                            specs.len(),
                            specs.iter().filter(|s| s.eligible).count()
                        ),
                    ),
                    Err(e) => line("runtime_specs", CheckStatus::Error, colab_failure(&e)),
                },
            }
        })
        .await,
    );

    checks.push(line(
        "contract",
        CheckStatus::Info,
        format!("révision du contrat épinglé : {}", inputs.contract_revision),
    ));

    // Après les appels REST : l'écart a été mesuré sur leurs réponses.
    checks.push(bounded("clock_skew", t, async { skew_line(&skew) }).await);

    checks.push(
        bounded("runtimes", t, async {
            match colab {
                None => line("runtimes", CheckStatus::Error, no_client()),
                Some(c) => match c.list_runtimes().await {
                    Ok(list) => line(
                        "runtimes",
                        CheckStatus::Ok,
                        format!(
                            "{} actif(s) ; garde-fous : sans objet au jalon 2 (jalon 4)",
                            list.len()
                        ),
                    ),
                    Err(e) => line("runtimes", CheckStatus::Error, colab_failure(&e)),
                },
            }
        })
        .await,
    );

    checks.push(match inputs.config {
        Ok(c) if !c.config.updates.enabled => line(
            "updates",
            CheckStatus::NotApplicable,
            "vérification des mises à jour désactivée (opt-in, ENF-PRIV-002)",
        ),
        Ok(_) => line(
            "updates",
            CheckStatus::NotApplicable,
            "activée, mais collabview-updater n'est pas encore livré",
        ),
        Err(_) => line(
            "updates",
            CheckStatus::NotApplicable,
            "configuration refusée : canal inconnu (voir la ligne config)",
        ),
    });

    let mut report = DoctorReport { checks };
    if let Some(home) = inputs.home {
        for c in &mut report.checks {
            c.detail = mask_home(&c.detail, home);
        }
    }
    report
}

fn config_line(config: Result<&LoadedConfig, &ConfigError>) -> CheckLine {
    match config {
        Ok(c) => {
            let count = |s: ValueSource| c.sources().values().filter(|v| **v == s).count();
            line(
                "config",
                CheckStatus::Ok,
                format!(
                    "valide ; sources : {} par défaut, {} fichier, {} environnement",
                    count(ValueSource::Default),
                    count(ValueSource::File),
                    count(ValueSource::Env)
                ),
            )
        }
        Err(e) => line("config", CheckStatus::Error, format!("{} : {e}", e.code())),
    }
}

/// Sonde du dossier de données (accès, droits, espace libre) ; appels
/// bloquants, exécutée par `spawn_blocking` (EXF-DIAG-001).
#[must_use]
#[allow(clippy::needless_pass_by_value)] // signature du point d'injection
pub fn probe_data_dir(dir: PathBuf) -> CheckLine {
    let dir = dir.as_path();
    let meta = match std::fs::metadata(dir) {
        Ok(m) if m.is_dir() => m,
        Ok(_) => {
            return line(
                "data_dir",
                CheckStatus::Error,
                format!("{} n'est pas un dossier", dir.display()),
            );
        }
        Err(e) => {
            return line(
                "data_dir",
                CheckStatus::Error,
                format!("{} inaccessible : {e}", dir.display()),
            );
        }
    };
    if meta.permissions().readonly() {
        return line(
            "data_dir",
            CheckStatus::Error,
            format!("{} en lecture seule", dir.display()),
        );
    }
    match fs4::available_space(dir) {
        Ok(free) => {
            #[allow(clippy::cast_precision_loss)]
            let gib = free as f64 / f64::from(1u32 << 30);
            let status = if free < LOW_SPACE_BYTES {
                CheckStatus::Warn
            } else {
                CheckStatus::Ok
            };
            line(
                "data_dir",
                status,
                format!("{} ; espace libre {gib:.1} Gio", dir.display()),
            )
        }
        Err(e) => line(
            "data_dir",
            CheckStatus::Error,
            format!("{} : espace libre illisible : {e}", dir.display()),
        ),
    }
}

fn vault_line(auth: &AuthSnapshot) -> CheckLine {
    match &auth.state {
        AuthState::VaultUnavailable(cause) => line(
            "vault",
            CheckStatus::Error,
            format!("{} : coffre du système indisponible", vault_code(cause)),
        ),
        _ => line("vault", CheckStatus::Ok, "coffre du système disponible"),
    }
}

fn oauth_line(auth: &AuthSnapshot) -> CheckLine {
    if !auth.client_id_configured {
        return line(
            "oauth",
            CheckStatus::Warn,
            "NOT_CONFIGURED : aucun client OAuth ; action requise (guide de création du client)",
        );
    }
    match &auth.state {
        AuthState::Connected => line(
            "oauth",
            CheckStatus::Ok,
            "client configuré ; état connected",
        ),
        AuthState::VaultUnavailable(cause) => line(
            "oauth",
            CheckStatus::Error,
            format!(
                "état vault_unavailable ({}) : connexion impossible",
                vault_code(cause)
            ),
        ),
        other => line(
            "oauth",
            CheckStatus::Warn,
            format!(
                "client configuré ; état {} : action requise (connexion)",
                other.as_str()
            ),
        ),
    }
}

fn skew_line(skew: &ClockSkewCell) -> CheckLine {
    match skew.get() {
        None => line(
            "clock_skew",
            CheckStatus::Warn,
            "non mesuré : aucune réponse de Google avec un en-tête Date",
        ),
        Some(s) if s.exceeds_threshold() => line(
            "clock_skew",
            CheckStatus::Warn,
            format!(
                "écart de {} s avec Google (seuil {} s) : corrigez l'horloge du système",
                s.0.whole_seconds(),
                SKEW_WARN_THRESHOLD.as_secs()
            ),
        ),
        Some(s) => line(
            "clock_skew",
            CheckStatus::Ok,
            format!("écart de {} s avec Google", s.0.whole_seconds()),
        ),
    }
}

/// Remplace le dossier de l'utilisateur par `~` (EXF-DIAG-002), sous ses
/// deux écritures de séparateur et sans tenir compte de la casse ASCII
/// (Windows l'ignore dans les chemins).
#[must_use]
pub fn mask_home(text: &str, home: &Path) -> String {
    let h = home.display().to_string();
    let needle: Vec<u8> = h
        .bytes()
        .map(|b| {
            if b == b'\\' {
                b'/'
            } else {
                b.to_ascii_lowercase()
            }
        })
        .collect();
    if needle.is_empty() {
        return text.to_owned();
    }
    let norm = |b: u8| {
        if b == b'\\' {
            b'/'
        } else {
            b.to_ascii_lowercase()
        }
    };
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        let hit = bytes[i..i + needle.len()]
            .iter()
            .zip(&needle)
            .all(|(a, b)| norm(*a) == *b);
        // Le motif est ASCII aux octets non ASCII près, comparés à
        // l'identique : une correspondance tombe sur des frontières de
        // caractères UTF-8 dès que `h` en est une chaîne valide.
        if hit && text.is_char_boundary(i) && text.is_char_boundary(i + needle.len()) {
            out.push_str(&text[start..i]);
            out.push('~');
            i += needle.len();
            start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[start..]);
    out
}
