//! Configuration de l'application (02 §5 ; EXF-CFG-001 à 004).
//!
//! - Fichier TOML dont le chemin est **injecté** par la racine de
//!   composition (ENF-TST-004 : les tests passent un dossier temporaire).
//! - Fichier absent : créé avec [`DEFAULT_CONFIG_TOML`] (EXF-CFG-004).
//! - Fichier illisible ou invalide : erreur, fichier jamais réécrit.
//! - Clé inconnue : refusée (EXF-CFG-002) ; valeur invalide : erreur
//!   `CONFIG_INVALID` qui nomme la clé et la règle (EXF-CFG-001).
//! - Variables `COLLABVIEW_<SECTION>__<CLÉ>` : surcharge, avec la source
//!   effective de chaque valeur (EXF-CFG-003).
//!
//! Aucun secret dans la configuration (02 §5).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use collabview_core::ErrorKind;
use collabview_core::guard::{
    BURST_MAX_CREATIONS_BOUNDS, BURST_WINDOW_MIN_BOUNDS, IDLE_TIMEOUT_MIN_BOUNDS,
};
use serde::Deserialize;

/// Fichier par défaut, écrit tel quel quand le fichier est absent. C'est
/// la liste exhaustive des clés en v1 (02 §5) et la seule source des
/// valeurs par défaut.
pub const DEFAULT_CONFIG_TOML: &str = r#"# Configuration de collabview.
# Ce fichier est la liste exhaustive des clés en v1 : toute autre clé est refusée.
# Une variable d'environnement COLLABVIEW_<SECTION>__<CLÉ> surcharge une clé
# (ex. COLLABVIEW_GUARDS__IDLE_TIMEOUT_MIN=5).
schema_version = 1

[oauth]
client_id = ""                 # fourni par l'utilisateur
scopes = "full"                # "full" | "readonly"
testing_project = false        # déclaré par l'utilisateur

[runtimes]
max_app_runtimes = 1
creation_timeout_min = 15      # opération de création
startup_timeout_min = 10       # Jupyter prêt après l'opération
burst_max_creations = 3        # au-delà, confirmation (quota NO_RUNTIMES)
burst_window_min = 10          # fenêtre des créations rapprochées

[guards]
idle_timeout_min = 30
session_cap_cu = 10.0
daily_cap_cu = 30.0
expensive_accelerators = ["A100", "G4", "H100"]

[rates]
# CU/h estimés, modifiables. Si le fichier contient une table [rates], elle
# remplace entièrement ces valeurs : supprimer une ligne retire ce taux
# (coût « inconnu »). Valeurs NON VÉRIFIÉES, recopiées d'une source
# publique tierce (README de colab-forge, consulté le 2026-12-11) : ce ne
# sont pas des chiffres de Google. Aucun taux connu pour le TPU.
NONE = 0.08
T4 = 1.24
L4 = 2.33
A100 = 8.16
G4 = 10.05
H100 = 18.05

[runs]
max_parallel_per_runtime = 1
max_input_file_gib = 4         # 1 à 1024 Gio (EXF-COL-012)

[retention]
run_output_days = 180
run_output_max_mib = 10
total_output_max_gib = 2

[logging]
level = "info"                 # "error" | "warn" | "info" | "debug"

[updates]
enabled = false                # opt-in
"#;

/// Préfixe des variables d'environnement de surcharge (02 §5).
pub const ENV_PREFIX: &str = "COLLABVIEW_";

/// Nom du fichier de configuration dans le dossier de configuration
/// (02 §5).
pub const CONFIG_FILE_NAME: &str = "config.toml";

/// Origine de la valeur effective d'une clé (EXF-CFG-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueSource {
    /// Valeur par défaut documentée.
    Default,
    /// Fichier de configuration.
    File,
    /// Variable d'environnement `COLLABVIEW_*`.
    Env,
}

/// Niveau de journal (ENF-OBS-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// Action utilisateur ou perte de donnée possible.
    Error,
    /// Mode dégradé ou relance.
    Warn,
    /// Changement d'état (défaut).
    Info,
    /// Détail.
    Debug,
}

/// Scopes OAuth demandés (05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OAuthScopes {
    /// `colaboratory` (lecture et écriture).
    Full,
    /// `colaboratory.readonly`.
    Readonly,
}

/// Section `[oauth]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthConfig {
    /// Identifiant du client OAuth de l'utilisateur (vide : non configuré).
    pub client_id: String,
    /// Scopes demandés.
    pub scopes: OAuthScopes,
    /// Projet Google Cloud en statut « Testing » (EXF-AUTH-012).
    pub testing_project: bool,
}

/// Section `[runtimes]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimesConfig {
    /// EXF-RTM-007.
    pub max_app_runtimes: u32,
    /// ENF-COL-004.
    pub creation_timeout_min: u32,
    /// 06 §2.
    pub startup_timeout_min: u32,
    /// EXF-RTM-011 : créations dans la fenêtre à partir desquelles la
    /// suivante exige une confirmation (1 à 10).
    pub burst_max_creations: u32,
    /// EXF-RTM-011 : fenêtre des créations rapprochées, en minutes (1 à 60).
    pub burst_window_min: u32,
}

/// Section `[guards]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuardsConfig {
    /// Arrêt à l'inactivité, en minutes.
    pub idle_timeout_min: u32,
    /// Plafond par session, en CU.
    pub session_cap_cu: f64,
    /// Plafond quotidien, en CU.
    pub daily_cap_cu: f64,
    /// Accélérateurs qui exigent une confirmation.
    pub expensive_accelerators: Vec<String>,
}

/// Section `[runs]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunsConfig {
    /// EXF-RUN-007.
    pub max_parallel_per_runtime: u32,
    /// EXF-COL-012.
    pub max_input_file_gib: u32,
}

/// Section `[retention]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionConfig {
    /// Durée de conservation de la sortie des runs.
    pub run_output_days: u32,
    /// EXF-DAT-020.
    pub run_output_max_mib: u32,
    /// EXF-DAT-025.
    pub total_output_max_gib: u32,
}

/// Section `[logging]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoggingConfig {
    /// Niveau de journal.
    pub level: LogLevel,
}

/// Section `[updates]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdatesConfig {
    /// Vérification des mises à jour (opt-in, ENF-PRIV-002).
    pub enabled: bool,
}

/// Configuration validée (02 §5).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Version du schéma (1 en v1).
    pub schema_version: u32,
    /// `[oauth]`.
    pub oauth: OAuthConfig,
    /// `[runtimes]`.
    pub runtimes: RuntimesConfig,
    /// `[guards]`.
    pub guards: GuardsConfig,
    /// `[rates]` : CU/h estimés par accélérateur.
    pub rates: BTreeMap<String, f64>,
    /// `[runs]`.
    pub runs: RunsConfig,
    /// `[retention]`.
    pub retention: RetentionConfig,
    /// `[logging]`.
    pub logging: LoggingConfig,
    /// `[updates]`.
    pub updates: UpdatesConfig,
}

/// Configuration chargée, avec la source de chaque valeur.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    /// Valeurs effectives.
    pub config: Config,
    sources: BTreeMap<String, ValueSource>,
}

impl LoadedConfig {
    /// Source de la valeur effective d'une clé pointée (`guards.idle_timeout_min`).
    #[must_use]
    pub fn source(&self, key: &str) -> Option<ValueSource> {
        self.sources.get(key).copied()
    }

    /// Toutes les clés et leur source, pour `doctor` (jalon 2).
    #[must_use]
    pub fn sources(&self) -> &BTreeMap<String, ValueSource> {
        &self.sources
    }
}

/// Erreur de configuration (02 §4).
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Lecture ou création du fichier impossible.
    #[error("fichier de configuration {path} : {source}")]
    Io {
        /// Chemin concerné.
        path: PathBuf,
        /// Erreur du système.
        #[source]
        source: io::Error,
    },
    /// Contenu TOML illisible (le fichier n'est jamais réécrit).
    #[error("CONFIG_INVALID : fichier {path} illisible : {detail}")]
    Unreadable {
        /// Chemin du fichier.
        path: PathBuf,
        /// Message de l'analyseur.
        detail: String,
    },
    /// Clé inconnue (EXF-CFG-002).
    #[error("CONFIG_INVALID : clé inconnue {key} ({origin})")]
    UnknownKey {
        /// Clé pointée ou nom de variable.
        key: String,
        /// « fichier » ou « variable d'environnement ».
        origin: &'static str,
    },
    /// Valeur invalide (EXF-CFG-001).
    #[error("CONFIG_INVALID : {key} : {rule} (valeur : {value})")]
    InvalidValue {
        /// Clé pointée.
        key: String,
        /// Règle enfreinte.
        rule: &'static str,
        /// Valeur refusée, telle que lue.
        value: String,
    },
}

impl ConfigError {
    /// Détail destiné à l'interface (bandeau, `AppError`) : comme
    /// `Display`, mais le fichier n'est cité que par son nom, jamais par
    /// son dossier (dossier personnel de l'utilisateur).
    #[must_use]
    pub fn public_detail(&self) -> String {
        let name = |p: &Path| {
            p.file_name().map_or_else(
                || "<sans nom>".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            )
        };
        match self {
            Self::Io { path, source } => {
                format!("fichier de configuration {} : {source}", name(path))
            }
            Self::Unreadable { path, detail } => {
                format!(
                    "CONFIG_INVALID : fichier {} illisible : {detail}",
                    name(path)
                )
            }
            other => other.to_string(),
        }
    }

    /// Code stable de `AppError` (02 §4). `CONFIG_INVALID` vient de la
    /// spécification (EXF-CFG-001) ; `CONFIG_IO` est **proposé** pour une
    /// erreur d'accès au fichier, que la spécification ne nomme pas.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "CONFIG_IO",
            Self::Unreadable { .. } | Self::UnknownKey { .. } | Self::InvalidValue { .. } => {
                "CONFIG_INVALID"
            }
        }
    }

    /// Classement (02 §4) : l'utilisateur doit corriger son fichier.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        ErrorKind::UserAction
    }
}

/// Charge et valide la configuration.
///
/// `env` : variables d'environnement à considérer (en production
/// `std::env::vars()` ; en test une liste explicite). Seules celles qui
/// commencent par [`ENV_PREFIX`] sont lues.
///
/// # Errors
/// Voir [`ConfigError`] ; le fichier existant n'est jamais modifié.
pub fn load<I>(path: &Path, env: I) -> Result<LoadedConfig, ConfigError>
where
    I: IntoIterator<Item = (String, String)>,
{
    let text = read_or_create(path)?;
    parse_text(&text, path, env)
}

/// Valide le texte d'un fichier de configuration (sans I/O) ; `path` ne
/// sert qu'aux messages.
fn parse_text<I>(text: &str, path: &Path, env: I) -> Result<LoadedConfig, ConfigError>
where
    I: IntoIterator<Item = (String, String)>,
{
    let file_table: toml::Table =
        text.parse()
            .map_err(|e: toml::de::Error| ConfigError::Unreadable {
                path: path.to_path_buf(),
                detail: e.message().to_owned(),
            })?;
    let defaults = default_table()?;

    let mut effective = defaults.clone();
    let mut sources = BTreeMap::new();
    record_sources(&defaults, "", ValueSource::Default, &mut sources);
    merge_checked(&defaults, &file_table, &mut effective, "", &mut sources)?;
    apply_env(&defaults, env, &mut effective, &mut sources)?;
    validate_ranges(&effective)?;

    let config = toml::Value::Table(effective)
        .try_into::<Config>()
        .map_err(|e| ConfigError::Unreadable {
            path: path.to_path_buf(),
            detail: e.message().to_owned(),
        })?;
    Ok(LoadedConfig { config, sources })
}

/// Suffixe obligatoire d'un `client_id` de client OAuth Google
/// (EXF-AUTH-008).
pub const CLIENT_ID_SUFFIX: &str = ".apps.googleusercontent.com";

/// Longueur maximale admise d'un `client_id` saisi (borne d'entrée,
/// EXF-IPC-001 ; les identifiants Google font environ 75 caractères).
pub const CLIENT_ID_MAX_CHARS: usize = 200;

/// Modification d'une clé de la configuration par l'application
/// (EXF-CFG-005). Jalon 2 : `oauth.client_id` par l'import natif du
/// fichier du client (`auth_import_client_file`, seul chemin, ENF-SEC-008)
/// et `oauth.testing_project` par `settings_save` (EXF-AUTH-012) ; les clés
/// des garde-fous et des tarifs arrivent avec leurs confirmations natives
/// (ENF-SEC-008, jalon 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigEdit {
    /// `oauth.client_id` : non vide, sans espace ni caractère de contrôle,
    /// finissant par [`CLIENT_ID_SUFFIX`] (EXF-AUTH-008).
    ClientId(String),
    /// `oauth.testing_project` : projet déclaré « Testing » (EXF-AUTH-012).
    TestingProject(bool),
}

impl ConfigEdit {
    /// Vérifie la valeur seule, sans lire ni écrire le fichier (permet à
    /// l'appelant de refuser une entrée avant toute autre écriture).
    ///
    /// # Errors
    /// [`ConfigError::InvalidValue`] qui nomme la clé et la règle.
    pub fn validate(&self) -> Result<(), ConfigError> {
        match self {
            Self::ClientId(id) => {
                let bad = |rule: &'static str| ConfigError::InvalidValue {
                    key: "oauth.client_id".to_owned(),
                    rule,
                    value: id.chars().filter(|c| !c.is_control()).take(80).collect(),
                };
                let prefix = id.strip_suffix(CLIENT_ID_SUFFIX).unwrap_or("");
                if id.chars().count() > CLIENT_ID_MAX_CHARS {
                    Err(bad("identifiant de plus de 200 caractères"))
                } else if id.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    Err(bad("ni espace ni caractère de contrôle"))
                } else if prefix.is_empty() {
                    Err(bad(
                        "identifiant non vide finissant par .apps.googleusercontent.com attendu",
                    ))
                } else {
                    Ok(())
                }
            }
            Self::TestingProject(_) => Ok(()),
        }
    }

    fn apply(&self, doc: &mut toml_edit::DocumentMut) -> Result<(), ConfigError> {
        let (key, value) = match self {
            Self::ClientId(id) => ("client_id", toml_edit::Value::from(id.as_str())),
            Self::TestingProject(b) => ("testing_project", toml_edit::Value::from(*b)),
        };
        let missing = || ConfigError::InvalidValue {
            key: format!("oauth.{key}"),
            rule: "section [oauth] attendue dans le fichier",
            value: String::new(),
        };
        let oauth = doc
            .get_mut("oauth")
            .and_then(toml_edit::Item::as_table_like_mut)
            .ok_or_else(missing)?;
        match oauth.get_mut(key).and_then(toml_edit::Item::as_value_mut) {
            // Clé présente : nouvelle valeur, mêmes espaces et commentaire de
            // fin de ligne.
            Some(current) => {
                let decor = current.decor().clone();
                *current = value;
                *current.decor_mut() = decor;
            }
            // Clé absente du fichier (valeur par défaut) : ajoutée.
            None => {
                oauth.insert(key, toml_edit::Item::Value(value));
            }
        }
        Ok(())
    }
}

/// Applique `edits` au fichier de configuration et l'écrit de façon
/// atomique (EXF-CFG-005) ; rend la configuration relue.
///
/// # Errors
/// Voir [`save_edits_with`].
pub fn save_edits<I>(path: &Path, edits: &[ConfigEdit], env: I) -> Result<LoadedConfig, ConfigError>
where
    I: IntoIterator<Item = (String, String)>,
{
    save_edits_with(path, edits, env, |from, to| std::fs::rename(from, to))
}

/// [`save_edits`] avec le renommage injecté (test d'interruption,
/// EXF-CFG-005) : [`prepare_edits`] puis [`PreparedSave::commit_with`].
///
/// # Errors
/// Voir [`prepare_edits`] et [`PreparedSave::commit_with`].
pub fn save_edits_with<I, R>(
    path: &Path,
    edits: &[ConfigEdit],
    env: I,
    rename: R,
) -> Result<LoadedConfig, ConfigError>
where
    I: IntoIterator<Item = (String, String)>,
    R: FnOnce(&Path, &Path) -> io::Result<()>,
{
    prepare_edits(path, edits, env)?.commit_with(rename)
}

/// Phase 1 de l'écriture (EXF-CFG-005) : lecture du fichier (absent : texte
/// par défaut documenté) ; modification par `toml_edit`, qui garde
/// commentaires et mise en forme ; validation complète du texte obtenu
/// (mêmes règles que [`load`]) ; écriture d'un fichier temporaire voisin,
/// vidé sur disque. Le fichier de configuration n'est pas touché.
///
/// # Errors
/// `CONFIG_INVALID` (valeur refusée, fichier existant illisible ou
/// invalide : jamais réécrit, EXF-CFG-004) ; `CONFIG_IO` (lecture ou
/// écriture du temporaire).
pub fn prepare_edits<I>(
    path: &Path,
    edits: &[ConfigEdit],
    env: I,
) -> Result<PreparedSave, ConfigError>
where
    I: IntoIterator<Item = (String, String)>,
{
    let io_err = |source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    };
    for e in edits {
        e.validate()?;
    }
    let text = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|e| ConfigError::Unreadable {
            path: path.to_path_buf(),
            detail: format!("contenu non UTF-8 : {e}"),
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => DEFAULT_CONFIG_TOML.to_owned(),
        Err(e) => return Err(io_err(e)),
    };
    // Le fichier actuel doit être valide : un fichier refusé n'est jamais
    // réécrit (EXF-CFG-004), même partiellement corrigé.
    let env: Vec<(String, String)> = env.into_iter().collect();
    parse_text(&text, path, env.clone())?;
    let mut doc: toml_edit::DocumentMut =
        text.parse()
            .map_err(|e: toml_edit::TomlError| ConfigError::Unreadable {
                path: path.to_path_buf(),
                detail: e.message().to_owned(),
            })?;
    for e in edits {
        e.apply(&mut doc)?;
    }
    let new_text = doc.to_string();
    let loaded = parse_text(&new_text, path, env)?;
    let tmp = path.with_extension("toml.tmp");
    let prepared = PreparedSave {
        path: path.to_path_buf(),
        tmp,
        loaded,
        edits: edits.len(),
        pending: true,
    };
    if let Err(e) = write_synced(&prepared.tmp, new_text.as_bytes()) {
        tracing::error!(op = "config_save", error = %e, "fichier temporaire de configuration non écrit");
        return Err(io_err(e));
    }
    Ok(prepared)
}

/// Écriture préparée (phase 1) : configuration validée, fichier temporaire
/// voisin écrit et vidé sur disque ; le fichier de configuration n'a pas
/// bougé. [`Self::commit`] fait la phase 2 (renommage) ; abandonnée
/// (libérée sans `commit`), elle retire le fichier temporaire.
#[derive(Debug)]
pub struct PreparedSave {
    path: PathBuf,
    tmp: PathBuf,
    loaded: LoadedConfig,
    edits: usize,
    pending: bool,
}

impl PreparedSave {
    /// Configuration qui sera en vigueur après le renommage.
    #[must_use]
    pub fn loaded(&self) -> &LoadedConfig {
        &self.loaded
    }

    /// Phase 2 : renommage du fichier temporaire sur le fichier.
    ///
    /// # Errors
    /// `CONFIG_IO` ; l'ancien fichier reste intact.
    pub fn commit(self) -> Result<LoadedConfig, ConfigError> {
        self.commit_with(|from, to| std::fs::rename(from, to))
    }

    /// [`Self::commit`] avec le renommage injecté (tests d'interruption).
    ///
    /// # Errors
    /// `CONFIG_IO` ; l'ancien fichier reste intact, le temporaire est retiré.
    pub fn commit_with<R>(mut self, rename: R) -> Result<LoadedConfig, ConfigError>
    where
        R: FnOnce(&Path, &Path) -> io::Result<()>,
    {
        if let Err(e) = rename(&self.tmp, &self.path) {
            tracing::error!(op = "config_save", error = %e, "configuration non enregistrée");
            return Err(ConfigError::Io {
                path: self.path.clone(),
                source: e,
            });
            // `self` libéré ici : temporaire retiré (`Drop`).
        }
        self.pending = false;
        tracing::info!(
            op = "config_save",
            edits = self.edits,
            "configuration enregistrée"
        );
        Ok(self.loaded.clone())
    }
}

impl Drop for PreparedSave {
    fn drop(&mut self) {
        if !self.pending {
            return;
        }
        if let Err(e) = std::fs::remove_file(&self.tmp)
            && e.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(
                op = "config_save",
                error = %e,
                "fichier temporaire de configuration non retiré"
            );
        }
    }
}

/// Écrit `bytes` dans `path` et le vide sur disque avant le renommage.
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let mut f = std::fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Lit le fichier ; s'il est absent, le crée avec [`DEFAULT_CONFIG_TOML`].
/// Un fichier présent n'est jamais réécrit (EXF-CFG-004).
fn read_or_create(path: &Path) -> Result<String, ConfigError> {
    let io_err = |source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    };
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|e| ConfigError::Unreadable {
            path: path.to_path_buf(),
            detail: format!("contenu non UTF-8 : {e}"),
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(io_err)?;
            }
            // Écriture dans un fichier temporaire voisin puis renommage :
            // jamais de fichier de configuration à moitié écrit.
            let tmp = path.with_extension("toml.tmp");
            std::fs::write(&tmp, DEFAULT_CONFIG_TOML).map_err(io_err)?;
            std::fs::rename(&tmp, path).map_err(io_err)?;
            tracing::info!(
                op = "config_create",
                "fichier de configuration créé avec les valeurs par défaut"
            );
            Ok(DEFAULT_CONFIG_TOML.to_owned())
        }
        Err(e) => Err(io_err(e)),
    }
}

/// Configuration par défaut documentée ([`DEFAULT_CONFIG_TOML`]) : sert à
/// distinguer un taux « défaut non vérifié » d'un taux saisi (EXF-CST-001).
///
/// # Errors
/// [`ConfigError::Unreadable`] si le texte par défaut est invalide
/// (invariant cassé, testé).
pub fn default_config() -> Result<Config, ConfigError> {
    let table = default_table()?;
    table
        .try_into()
        .map_err(|e: toml::de::Error| ConfigError::Unreadable {
            path: PathBuf::from("<valeurs par défaut>"),
            detail: e.message().to_owned(),
        })
}

/// Table des valeurs par défaut, analysée depuis [`DEFAULT_CONFIG_TOML`].
fn default_table() -> Result<toml::Table, ConfigError> {
    DEFAULT_CONFIG_TOML
        .parse()
        .map_err(|e: toml::de::Error| ConfigError::Unreadable {
            path: PathBuf::from("<valeurs par défaut>"),
            detail: e.message().to_owned(),
        })
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn record_sources(
    table: &toml::Table,
    prefix: &str,
    source: ValueSource,
    sources: &mut BTreeMap<String, ValueSource>,
) {
    for (k, v) in table {
        let key = join(prefix, k);
        match v {
            toml::Value::Table(t) => record_sources(t, &key, source, sources),
            _ => {
                sources.insert(key, source);
            }
        }
    }
}

/// Section dont les clés sont libres (noms d'accélérateurs).
const FREE_KEY_SECTIONS: &[&str] = &["rates"];

/// Fusionne `overlay` (fichier) dans `effective` en refusant toute clé
/// absente du schéma (EXF-CFG-002) et tout type différent de celui de la
/// valeur par défaut (EXF-CFG-001).
fn merge_checked(
    schema: &toml::Table,
    overlay: &toml::Table,
    effective: &mut toml::Table,
    prefix: &str,
    sources: &mut BTreeMap<String, ValueSource>,
) -> Result<(), ConfigError> {
    for (k, v) in overlay {
        let key = join(prefix, k);
        let free = FREE_KEY_SECTIONS.contains(&prefix);
        let expected = match schema.get(k) {
            Some(e) => e.clone(),
            None if free => toml::Value::Float(0.0),
            None => {
                return Err(ConfigError::UnknownKey {
                    key,
                    origin: "fichier",
                });
            }
        };
        match (&expected, v) {
            (toml::Value::Table(sub_schema), toml::Value::Table(sub)) => {
                // Section à clés libres (`rates`) : la table du fichier
                // remplace entièrement les valeurs par défaut, si bien qu'on
                // peut retirer un taux en supprimant sa ligne.
                if FREE_KEY_SECTIONS.contains(&key.as_str()) {
                    effective.insert(k.clone(), toml::Value::Table(toml::Table::new()));
                    let prefix_dot = format!("{key}.");
                    sources.retain(|name, _| !name.starts_with(&prefix_dot));
                }
                let slot = effective
                    .entry(k.clone())
                    .or_insert_with(|| toml::Value::Table(toml::Table::new()));
                let toml::Value::Table(slot_table) = slot else {
                    return Err(invalid(&key, "table attendue", v));
                };
                merge_checked(sub_schema, sub, slot_table, &key, sources)?;
            }
            (toml::Value::Table(_), _) => return Err(invalid(&key, "table attendue", v)),
            (_, toml::Value::Table(_)) if !free => {
                return Err(ConfigError::UnknownKey {
                    key,
                    origin: "fichier",
                });
            }
            _ => {
                let value = check_type(&key, &expected, v.clone())?;
                effective.insert(k.clone(), value);
                sources.insert(key, ValueSource::File);
            }
        }
    }
    Ok(())
}

fn invalid(key: &str, rule: &'static str, value: &toml::Value) -> ConfigError {
    ConfigError::InvalidValue {
        key: key.to_owned(),
        rule,
        value: value.to_string(),
    }
}

/// Vérifie que `value` a le type de la valeur par défaut `expected` ; un
/// entier est accepté là où un flottant est attendu (converti).
fn check_type(
    key: &str,
    expected: &toml::Value,
    value: toml::Value,
) -> Result<toml::Value, ConfigError> {
    use toml::Value as V;
    match (expected, value) {
        (V::Integer(_), v @ V::Integer(_)) => Ok(v),
        (V::Integer(_), v) => Err(invalid(key, "entier positif ou nul attendu", &v)),
        (V::Float(_), v @ V::Float(_)) => Ok(v),
        // Conversion entier → flottant : les valeurs de configuration
        // (minutes, CU) restent très en deçà de 2^53.
        #[allow(clippy::cast_precision_loss)]
        (V::Float(_), V::Integer(i)) => Ok(V::Float(i as f64)),
        (V::Float(_), v) => Err(invalid(key, "nombre positif ou nul attendu", &v)),
        (V::Boolean(_), v @ V::Boolean(_)) => Ok(v),
        (V::Boolean(_), v) => Err(invalid(key, "booléen (true ou false) attendu", &v)),
        (V::String(_), v @ V::String(_)) => Ok(v),
        (V::String(_), v) => Err(invalid(key, "chaîne attendue", &v)),
        (V::Array(_), V::Array(items)) => {
            if items.iter().all(toml::Value::is_str) {
                Ok(V::Array(items))
            } else {
                Err(invalid(key, "liste de chaînes attendue", &V::Array(items)))
            }
        }
        (V::Array(_), v) => Err(invalid(key, "liste de chaînes attendue", &v)),
        (_, v) => Err(invalid(key, "type non pris en charge", &v)),
    }
}

/// Applique les variables `COLLABVIEW_<SECTION>__<CLÉ>` (EXF-CFG-003).
/// Une variable `COLLABVIEW_*` qui ne correspond à aucune clé est refusée,
/// comme une clé inconnue du fichier.
fn apply_env<I>(
    schema: &toml::Table,
    env: I,
    effective: &mut toml::Table,
    sources: &mut BTreeMap<String, ValueSource>,
) -> Result<(), ConfigError>
where
    I: IntoIterator<Item = (String, String)>,
{
    for (name, raw) in env {
        let Some(rest) = name.strip_prefix(ENV_PREFIX) else {
            continue;
        };
        let unknown = || ConfigError::UnknownKey {
            key: name.clone(),
            origin: "variable d'environnement",
        };
        let path: Vec<String> = rest.split("__").map(str::to_lowercase).collect();
        let (section, field) = match path.as_slice() {
            [field] => (None, field.as_str()),
            [section, field] => (Some(section.as_str()), field.as_str()),
            _ => return Err(unknown()),
        };
        // Les sections à clés libres (`rates`) ne sont pas surchargeables :
        // la casse des noms d'accélérateurs ne se déduit pas d'une variable.
        let (schema_table, target) = match section {
            None => (schema, &mut *effective),
            Some(s) if FREE_KEY_SECTIONS.contains(&s) => return Err(unknown()),
            Some(s) => match (schema.get(s), effective.get_mut(s)) {
                (Some(toml::Value::Table(st)), Some(toml::Value::Table(et))) => (st, et),
                _ => return Err(unknown()),
            },
        };
        let expected = match schema_table.get(field) {
            Some(toml::Value::Table(_)) | None => return Err(unknown()),
            Some(e) => e,
        };
        let key = section.map_or_else(|| field.to_owned(), |s| join(s, field));
        let parsed = parse_env_value(&key, expected, &raw)?;
        let value = check_type(&key, expected, parsed)?;
        target.insert(field.to_owned(), value);
        sources.insert(key, ValueSource::Env);
    }
    Ok(())
}

/// Convertit le texte d'une variable selon le type attendu.
fn parse_env_value(
    key: &str,
    expected: &toml::Value,
    raw: &str,
) -> Result<toml::Value, ConfigError> {
    use toml::Value as V;
    let bad = |rule| ConfigError::InvalidValue {
        key: key.to_owned(),
        rule,
        value: raw.to_owned(),
    };
    match expected {
        V::String(_) => Ok(V::String(raw.to_owned())),
        V::Integer(_) => raw
            .trim()
            .parse::<i64>()
            .map(V::Integer)
            .map_err(|_| bad("entier positif ou nul attendu")),
        V::Float(_) => raw
            .trim()
            .parse::<f64>()
            .map(V::Float)
            .map_err(|_| bad("nombre positif ou nul attendu")),
        V::Boolean(_) => match raw.trim() {
            "true" => Ok(V::Boolean(true)),
            "false" => Ok(V::Boolean(false)),
            _ => Err(bad("booléen (true ou false) attendu")),
        },
        // Liste : syntaxe TOML, ex. ["A100", "H100"].
        V::Array(_) => {
            let mut table = format!("v = {raw}").parse::<toml::Table>().map_err(|e| {
                ConfigError::InvalidValue {
                    key: key.to_owned(),
                    rule: "liste TOML de chaînes attendue, ex. [\"A100\"]",
                    value: format!("{raw} ({})", e.message()),
                }
            })?;
            table
                .remove("v")
                .ok_or_else(|| bad("liste TOML de chaînes attendue, ex. [\"A100\"]"))
        }
        _ => Err(bad("type non pris en charge")),
    }
}

/// Règles de valeur (EXF-CFG-001) : celles déduites du type et des valeurs
/// énumérées (02 §5), plus les bornes des garde-fous (EXF-CST-015 :
/// inactivité 5–240 min, plafonds > 0), seules bornes par clé de la
/// spécification.
fn validate_ranges(effective: &toml::Table) -> Result<(), ConfigError> {
    walk(effective, "", &mut |key, value| {
        use toml::Value as V;
        match (key, value) {
            ("schema_version", V::Integer(1)) => Ok(()),
            ("schema_version", v) => Err(invalid(
                key,
                "seule la version de schéma 1 est prise en charge",
                v,
            )),
            ("oauth.scopes", V::String(s)) if s == "full" || s == "readonly" => Ok(()),
            ("oauth.scopes", v) => Err(invalid(
                key,
                "valeurs admises : \"full\" ou \"readonly\"",
                v,
            )),
            ("logging.level", V::String(s))
                if ["error", "warn", "info", "debug"].contains(&s.as_str()) =>
            {
                Ok(())
            }
            ("logging.level", v) => Err(invalid(
                key,
                "valeurs admises : \"error\", \"warn\", \"info\", \"debug\"",
                v,
            )),
            (_, V::Integer(i)) if *i < 0 => {
                Err(invalid(key, "entier positif ou nul attendu", value))
            }
            (_, V::Integer(i)) if u32::try_from(*i).is_err() => Err(invalid(
                key,
                "entier inférieur ou égal à 4294967295 attendu",
                value,
            )),
            (_, V::Float(f)) if !f.is_finite() || *f < 0.0 => {
                Err(invalid(key, "nombre fini positif ou nul attendu", value))
            }
            // EXF-CST-015 : garde-fous jamais désactivables, seuils bornés.
            ("guards.idle_timeout_min", V::Integer(i))
                if !(i64::from(IDLE_TIMEOUT_MIN_BOUNDS.0)
                    ..=i64::from(IDLE_TIMEOUT_MIN_BOUNDS.1))
                    .contains(i) =>
            {
                Err(invalid(key, "entre 5 et 240 minutes (EXF-CST-015)", value))
            }
            ("guards.session_cap_cu" | "guards.daily_cap_cu", V::Float(f)) if *f <= 0.0 => Err(
                invalid(key, "plafond strictement positif (EXF-CST-015)", value),
            ),
            ("runtimes.burst_max_creations", V::Integer(i))
                if !(i64::from(BURST_MAX_CREATIONS_BOUNDS.0)
                    ..=i64::from(BURST_MAX_CREATIONS_BOUNDS.1))
                    .contains(i) =>
            {
                Err(invalid(key, "entre 1 et 10 créations (EXF-RTM-011)", value))
            }
            // EXF-COL-012 (décision du 2026-12-12) : 0 refuserait tout
            // fichier non vide.
            ("runs.max_input_file_gib", V::Integer(i))
                if !(i64::from(crate::inputs::MAX_INPUT_FILE_GIB_BOUNDS.0)
                    ..=i64::from(crate::inputs::MAX_INPUT_FILE_GIB_BOUNDS.1))
                    .contains(i) =>
            {
                Err(invalid(key, "entre 1 et 1024 Gio (EXF-COL-012)", value))
            }
            ("runtimes.burst_window_min", V::Integer(i))
                if !(i64::from(BURST_WINDOW_MIN_BOUNDS.0)
                    ..=i64::from(BURST_WINDOW_MIN_BOUNDS.1))
                    .contains(i) =>
            {
                Err(invalid(key, "entre 1 et 60 minutes (EXF-RTM-011)", value))
            }
            _ => Ok(()),
        }
    })
}

fn walk(
    table: &toml::Table,
    prefix: &str,
    f: &mut impl FnMut(&str, &toml::Value) -> Result<(), ConfigError>,
) -> Result<(), ConfigError> {
    for (k, v) in table {
        let key = join(prefix, k);
        match v {
            toml::Value::Table(t) => walk(t, &key, f)?,
            _ => f(&key, v)?,
        }
    }
    Ok(())
}
