//! Démarrage avant Tauri : dossiers, dossier de données privé, journaux,
//! configuration (02 §5, 10 §2).
//!
//! Arguments : le binaire publié n'en interprète aucun (ils sont ignorés et
//! leur nombre journalisé en `WARN`, comme ceux d'une seconde instance,
//! ENF-SEC-009). L'artefact instrumenté (`test-fakes`, ENF-TST-010)
//! accepte `--config-dir[=]<DOSSIER>` et `--data-dir[=]<DOSSIER>`, ensemble
//! ou pas du tout : injection des dossiers pour les tests (ENF-TST-004).
//! Lot 2b-1 : il accepte aussi `--test-colab-url`, `--test-oauth-url` et
//! `--test-vault` (mêmes deux formes), **les trois ensemble ou aucun** ;
//! les URL doivent viser `127.0.0.1` (ENF-TST-010, ENF-COL-011). Sans eux,
//! l'artefact instrumenté ne construit aucun service réseau ni coffre
//! ([`crate::services::backend_for`]) : jamais le vrai Google, le vrai
//! Colab ni le vrai coffre.

use std::collections::BTreeMap;
use std::path::PathBuf;

use collabview_engine::config::{self, LogLevel};
use collabview_engine::{fs, telemetry};

use crate::error::ErrorCode;
use crate::notices::NoticeLevel;

/// Nom du fichier de configuration (comme la CLI).
pub const CONFIG_FILE: &str = "config.toml";
/// Sous-dossier des journaux (comme la CLI).
pub const LOGS_DIR: &str = "logs";

/// Mode dégradé constaté au démarrage, à annoncer.
pub type Degraded = (NoticeLevel, ErrorCode, BTreeMap<String, String>);

/// Résultat du démarrage.
pub struct Boot {
    /// Dossier de configuration.
    pub config_dir: PathBuf,
    /// Dossier de données (verrou d'instance, journaux).
    pub data_dir: PathBuf,
    /// Modes dégradés constatés (configuration invalide…).
    pub degraded: Vec<Degraded>,
    /// Niveau de journal rechargeable (ENF-OBS-003).
    pub telemetry: telemetry::TelemetryHandle,
    /// Doublures injectées (artefact instrumenté seulement ; vide sinon).
    pub fakes: Fakes,
    /// Configuration chargée, ou son erreur (gardée pour les services :
    /// paramètres, connexion, `doctor`).
    pub config: Result<config::LoadedConfig, config::ConfigError>,
}

/// Doublures injectées dans l'artefact instrumenté (ENF-TST-010).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Fakes {
    /// `--test-colab-url` : faux Colab (127.0.0.1).
    pub colab_url: Option<String>,
    /// `--test-oauth-url` : faux OAuth (127.0.0.1).
    pub oauth_url: Option<String>,
    /// `--test-vault` : fichier du coffre de test, `absent` ou `locked`.
    pub vault: Option<String>,
}

/// Vérifie les doublures : les trois ensemble ou aucune, URL sur
/// `127.0.0.1` seulement (fail-fast, jamais de repli sur le réseau réel).
///
/// # Errors
/// Texte de l'échec.
#[cfg(feature = "test-fakes")]
pub fn check_fakes(f: &Fakes) -> Result<(), String> {
    match (&f.colab_url, &f.oauth_url, &f.vault) {
        (None, None, None) => Ok(()),
        (Some(colab), Some(oauth), Some(_)) => {
            collabview_colab::ColabEndpoint::loopback(colab)
                .map_err(|e| format!("--test-colab-url refusée : {e}"))?;
            collabview_auth::OAuthEndpoints::loopback(oauth)
                .map_err(|e| format!("--test-oauth-url refusée : {e}"))?;
            Ok(())
        }
        _ => Err(
            "--test-colab-url, --test-oauth-url et --test-vault vont ensemble (build de test)"
                .to_owned(),
        ),
    }
}

/// Options de la ligne de commande.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// `--config-dir` (artefact instrumenté seulement).
    pub config_dir: Option<PathBuf>,
    /// `--data-dir` (artefact instrumenté seulement).
    pub data_dir: Option<PathBuf>,
    /// Doublures (artefact instrumenté seulement).
    pub fakes: Fakes,
    /// Arguments ignorés (nombre seulement).
    pub ignored: usize,
}

/// Lit les arguments. Tout argument non reconnu est ignoré (jamais
/// interprété) et compté.
///
/// Artefact instrumenté : `--config-dir=<DOSSIER>` ou `--config-dir
/// <DOSSIER>` (idem `--data-dir`). La forme `=` est celle que transmet
/// msedgedriver (e2e) : il réécrit les arguments en options Chromium
/// (préfixe `--` ajouté aux valeurs isolées, minuscules, tri). Une valeur
/// qui commence par `--` n'est jamais prise pour un dossier.
#[must_use]
pub fn parse_args(args: &[String]) -> Options {
    let mut options = Options::default();
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        if !take_dir_option(a, &mut it, &mut options) {
            options.ignored += 1;
        }
    }
    options
}

type ArgIter<'a> = std::iter::Peekable<std::slice::Iter<'a, String>>;

/// Option de dossier de l'artefact instrumenté : `true` si `a` en est une
/// (valeur refusée comptée dans `ignored`).
#[cfg(feature = "test-fakes")]
fn take_dir_option(a: &str, it: &mut ArgIter<'_>, options: &mut Options) -> bool {
    let mut text = None;
    let (target, inline) = if let Some(v) = dir_option(a, "--config-dir") {
        (Target::Path(&mut options.config_dir), v)
    } else if let Some(v) = dir_option(a, "--data-dir") {
        (Target::Path(&mut options.data_dir), v)
    } else if let Some(v) = dir_option(a, "--test-colab-url") {
        (Target::Text(&mut options.fakes.colab_url), v)
    } else if let Some(v) = dir_option(a, "--test-oauth-url") {
        (Target::Text(&mut options.fakes.oauth_url), v)
    } else if let Some(v) = dir_option(a, "--test-vault") {
        (Target::Text(&mut options.fakes.vault), v)
    } else {
        return false;
    };
    let value = match inline {
        Some(v) => Some(v.to_owned()),
        None => it.next_if(|n| !n.starts_with("--")).cloned(),
    };
    match value.filter(|v| !v.is_empty() && !v.starts_with("--")) {
        Some(v) => text = Some(v),
        None => options.ignored += 1,
    }
    if let Some(v) = text {
        match target {
            Target::Path(field) => *field = Some(PathBuf::from(v)),
            Target::Text(field) => *field = Some(v),
        }
    }
    true
}

/// Champ rempli par une option de l'artefact instrumenté.
#[cfg(feature = "test-fakes")]
enum Target<'a> {
    Path(&'a mut Option<PathBuf>),
    Text(&'a mut Option<String>),
}

/// `Some(None)` : `--nom` seul ; `Some(Some(v))` : `--nom=v`.
#[cfg(feature = "test-fakes")]
fn dir_option<'a>(a: &'a str, name: &str) -> Option<Option<&'a str>> {
    if a == name {
        return Some(None);
    }
    a.strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('='))
        .map(Some)
}

/// Binaire publié : aucune option interprétée (ENF-SEC-009).
#[cfg(not(feature = "test-fakes"))]
fn take_dir_option(_a: &str, _it: &mut ArgIter<'_>, _options: &mut Options) -> bool {
    false
}

/// Dossiers de l'OS (02 §5), sauf s'ils sont injectés.
fn resolve_dirs(options: &Options) -> Result<(PathBuf, PathBuf), String> {
    match (&options.config_dir, &options.data_dir) {
        (Some(c), Some(d)) => return Ok((c.clone(), d.clone())),
        // Un seul dossier injecté : mélange du profil réel et des dossiers
        // de test, refusé (fail-fast, jamais de repli sur le profil réel).
        (Some(_), None) | (None, Some(_)) => {
            return Err(
                "--config-dir et --data-dir vont ensemble (build de test) : un seul fourni"
                    .to_owned(),
            );
        }
        (None, None) => {}
    }
    let project = directories::ProjectDirs::from("", "", "collabview")
        .ok_or("dossier de l'utilisateur introuvable")?;
    Ok((
        options
            .config_dir
            .clone()
            .unwrap_or_else(|| project.config_dir().to_path_buf()),
        options
            .data_dir
            .clone()
            .unwrap_or_else(|| project.data_dir().to_path_buf()),
    ))
}

/// Démarrage avant Tauri.
///
/// # Errors
/// Texte de l'échec si les dossiers ou les journaux sont inaccessibles :
/// l'application ne démarre pas sans journal (10 §2). Une configuration
/// invalide n'arrête pas le démarrage : elle est rendue comme mode dégradé
/// (EXF-CFG-001 : seul le service concerné s'arrête).
pub fn boot(args: &[String]) -> Result<Boot, String> {
    let options = parse_args(args);
    let (config_dir, data_dir) = resolve_dirs(&options)?;
    #[cfg(feature = "test-fakes")]
    check_fakes(&options.fakes)?;
    // Exceptions limitées à chaque appel (2e revue du lot C) : démarrage
    // synchrone, avant la création de l'exécuteur tokio.
    #[expect(
        clippy::disallowed_methods,
        reason = "démarrage synchrone, avant la création de l'exécuteur tokio (ENF-CNC-005)"
    )]
    fs::create_private_dir_all(&data_dir)
        .map_err(|e| format!("dossier de données {} : {e}", data_dir.display()))?;
    let writer = telemetry::file_writer(&data_dir.join(LOGS_DIR)).map_err(|e| e.to_string())?;
    let handle = telemetry::init_global(writer, LogLevel::Info, env!("CARGO_PKG_VERSION"))
        .map_err(|e| e.to_string())?;
    telemetry::install_panic_hook();
    tracing::info!(
        instrumented = cfg!(feature = "test-fakes"),
        "démarrage de l'application"
    );
    if options.ignored > 0 {
        tracing::warn!(
            ignored_args = options.ignored,
            "arguments de la ligne de commande ignorés"
        );
    }
    let mut degraded = Vec::new();
    #[expect(
        clippy::disallowed_methods,
        reason = "démarrage synchrone, avant la création de l'exécuteur tokio (ENF-CNC-005)"
    )]
    let loaded = config::load(&config_dir.join(CONFIG_FILE), std::env::vars());
    match &loaded {
        Ok(loaded) => handle
            .set_level(loaded.config.logging.level)
            .map_err(|e| e.to_string())?,
        Err(e) => {
            // Le message cite le chemin du fichier (dossier personnel) :
            // il va dans le bandeau, pas dans le journal.
            tracing::error!(error_code = e.code(), "configuration refusée");
            let code = ErrorCode::from_code(e.code())
                .ok_or_else(|| format!("code d'erreur hors registre : {}", e.code()))?;
            degraded.push((
                NoticeLevel::Error,
                code,
                [("detail".to_owned(), e.to_string())].into(),
            ));
        }
    }
    Ok(Boot {
        config_dir,
        data_dir,
        degraded,
        telemetry: handle,
        fakes: options.fakes,
        config: loaded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn enf_sec_009_published_binary_interprets_no_argument() {
        let o = parse_args(&args(&["login", "C:\\x", "--verbose"]));
        assert_eq!(o.ignored, 3);
        assert_eq!(o.config_dir, None);
        assert_eq!(o.data_dir, None);
    }

    #[cfg(not(feature = "test-fakes"))]
    #[test]
    fn enf_tst_004_directory_options_exist_only_in_the_instrumented_build() {
        let o = parse_args(&args(&["--config-dir", "a", "--data-dir", "b"]));
        assert_eq!(o.config_dir, None);
        assert_eq!(o.ignored, 4);
    }

    #[cfg(feature = "test-fakes")]
    #[test]
    fn enf_tst_004_instrumented_build_reads_both_forms_and_never_an_option_as_a_path() {
        let o = parse_args(&args(&["--config-dir", "a", "--data-dir=b"]));
        assert_eq!(o.config_dir, Some(PathBuf::from("a")));
        assert_eq!(o.data_dir, Some(PathBuf::from("b")));
        assert_eq!(o.ignored, 0);
        // Forme réécrite par msedgedriver (constat du 2026-12-11) : valeurs
        // isolées préfixées de `--`, options triées en fin de liste.
        let o = parse_args(&args(&[
            r"--c:\t\cfg",
            r"--c:\t\data",
            "--config-dir",
            "--data-dir",
        ]));
        assert_eq!(o.config_dir, None, "une option n'est jamais un dossier");
        assert_eq!(o.data_dir, None);
        assert_eq!(o.ignored, 4);
        let o = parse_args(&args(&["--config-dir=", "--data-dir=--x"]));
        assert_eq!((o.config_dir, o.data_dir, o.ignored), (None, None, 2));
    }

    #[cfg(feature = "test-fakes")]
    #[test]
    fn enf_tst_004_a_single_injected_directory_is_refused() {
        let o = parse_args(&args(&["--config-dir=a"]));
        let e = resolve_dirs(&o).unwrap_err();
        assert!(e.contains("vont ensemble"), "{e}");
        let o = parse_args(&args(&["--data-dir", "b"]));
        assert!(resolve_dirs(&o).is_err());
    }

    #[cfg(not(feature = "test-fakes"))]
    #[test]
    fn enf_tst_010_fake_options_exist_only_in_the_instrumented_build() {
        let o = parse_args(&args(&[
            "--test-colab-url=http://127.0.0.1:1",
            "--test-oauth-url",
            "http://127.0.0.1:2",
            "--test-vault=absent",
        ]));
        assert_eq!(o.fakes, Fakes::default());
        assert_eq!(o.ignored, 4);
    }

    #[cfg(feature = "test-fakes")]
    #[test]
    fn enf_tst_010_instrumented_build_reads_the_three_fakes_in_both_forms() {
        let o = parse_args(&args(&[
            "--test-colab-url=http://127.0.0.1:1",
            "--test-oauth-url",
            "http://127.0.0.1:2",
            r"--test-vault=c:	\coffre.txt",
        ]));
        assert_eq!(o.ignored, 0);
        assert_eq!(o.fakes.colab_url.as_deref(), Some("http://127.0.0.1:1"));
        assert_eq!(o.fakes.oauth_url.as_deref(), Some("http://127.0.0.1:2"));
        assert_eq!(o.fakes.vault.as_deref(), Some(r"c:	\coffre.txt"));
        check_fakes(&o.fakes).unwrap();
        // Une option n'est jamais une valeur.
        let o = parse_args(&args(&["--test-vault", "--test-colab-url="]));
        assert_eq!(o.fakes, Fakes::default());
        assert_eq!(o.ignored, 2);
    }

    #[cfg(feature = "test-fakes")]
    #[test]
    fn enf_tst_010_fakes_go_together_and_only_on_loopback() {
        // Un faux seul : le reste viserait le vrai Google ou le vrai coffre.
        let o = parse_args(&args(&["--test-colab-url=http://127.0.0.1:1"]));
        assert!(check_fakes(&o.fakes).unwrap_err().contains("vont ensemble"));
        for (colab, oauth) in [
            ("https://colab.googleapis.com", "http://127.0.0.1:2"),
            ("http://127.0.0.1:1", "https://oauth2.googleapis.com"),
        ] {
            let o = parse_args(&args(&[
                &format!("--test-colab-url={colab}"),
                &format!("--test-oauth-url={oauth}"),
                "--test-vault=absent",
            ]));
            assert!(check_fakes(&o.fakes).is_err(), "{colab} {oauth}");
        }
        assert!(check_fakes(&Fakes::default()).is_ok());
    }
}
