//! `collabview-cli` : seconde racine de composition (02 §2).
//!
//! Commandes du lot 1c (connexion par la CLI au jalon 1) :
//! - `login --client-file <FICHIER>` : connexion OAuth par le navigateur du
//!   système (l'URL est affichée), écoute de bouclage, repli manuel par
//!   collage de l'URL de retour ou du code sur l'entrée standard ;
//! - `logout` : révocation puis suppression du jeton du coffre.
//!
//! Lot 2b-1 : `doctor [--json]` (10 §3, EXF-DIAG-001 à 003) : diagnostic
//! en lecture seule, rapport texte ou JSON, code de sortie 0/1/2 du
//! rapport. Une configuration refusée n'interrompt pas `doctor` : elle est
//! sa ligne `config`.
//!
//! Options globales : `--config-dir <DOSSIER>`, `--data-dir <DOSSIER>`
//! (injection des dossiers, ENF-TST-004 ; par défaut ceux de l'OS).
//!
//! Ordre fixe : dossier de données privé (ENF-SEC-005), **verrou
//! d'instance avant toute autre action** (ENF-CNC-006 : `APP_RUNNING`, code
//! 3, coffre inchangé), journaux, configuration, coffre.
//!
//! Codes de sortie : 0 succès ; 1 succès avec avertissement ; 2 erreur ;
//! 3 `APP_RUNNING` (ENF-CNC-006). La spécification ne fixe que 3 pour ces
//! commandes ; 0/1/2 reprennent la règle de `doctor` (10 §5). Avertissement
//! = révocation en échec (`REVOKE_FAILED`), à la déconnexion
//! (EXF-AUTH-013) comme à la reconnexion (ancien jeton, EXF-AUTH-014), ou
//! code collé seul (`STATE_NOT_VERIFIED`, EXF-AUTH-006) : l'opération a
//! réussi mais demande l'attention de l'utilisateur.
//!
//! Avec la fonctionnalité `test-fakes` seulement (tests de bout en bout,
//! absente du binaire release) : `--test-oauth-url <URL>` (faux OAuth sur
//! 127.0.0.1, exigé : la garde réseau refuse alors Google) et
//! `--test-vault <FICHIER|absent|locked>` (coffre de test, exigé) ;
//! `--test-colab-url <URL>` (faux Colab sur 127.0.0.1, exigé par `doctor`).
//!
//! Jalon 4, lot B (EXF-DAT-024) : `export --out <DOSSIER>` (export complet
//! dans un nouveau dossier, format de 03 §7) et `delete-all [--yes]`
//! (suppression complète des données locales ; sans `--yes`, le plan et
//! ses volumes sont seulement affichés, code 1 ; décision du 2026-12-12).
//! Les deux prennent le verrou d'instance : refus `APP_RUNNING` si
//! l'application tourne (ENF-CNC-006).
//!
//! Hors lots : `stop-all`.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use collabview_auth::{
    AuthService, AuthSettings, ClientCredentials, LoginWarning, OAuthEndpoints, PERMISSIONS_URL,
    ScopeChoice, store_component,
};
use collabview_colab::{ClientConfig, ColabClient, ColabEndpoint, HttpFactory, contract};
use collabview_core::auth::{AuthState, VaultUnavailableCause};
use collabview_core::ports::SecretVault;
use collabview_engine::clock::SystemClock;
use collabview_engine::config::{self, ConfigError, LoadedConfig, OAuthScopes};
use collabview_engine::doctor::{self, AuthSnapshot, DoctorInputs};
use collabview_engine::instance::{self, APP_RUNNING_EXIT_CODE, InstanceLockError};
use collabview_engine::{fs, telemetry};

const USAGE: &str =
    "usage : collabview-cli [--config-dir <DOSSIER>] [--data-dir <DOSSIER>] <commande>
commandes :
  login --client-file <FICHIER>   connexion à Google (fichier JSON du client OAuth « Desktop »)
  logout                          déconnexion (révocation, puis suppression du jeton du coffre)
  doctor [--json]                 diagnostic en lecture seule (codes de sortie 0, 1 avertissement, 2 erreur)
  export --out <DOSSIER>          export complet (JSON + prompts) dans un nouveau dossier de <DOSSIER>
  delete-all [--yes]              suppression complète des données locales (sans --yes : plan seulement)";

/// Nom du fichier de configuration dans le dossier de configuration.
const CONFIG_FILE: &str = "config.toml";
/// Sous-dossier des journaux dans le dossier de données.
const LOGS_DIR: &str = "logs";

const EXIT_WARNING: u8 = 1;
const EXIT_ERROR: u8 = 2;

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Login { client_file: PathBuf },
    Logout,
    Doctor { json: bool },
    Export { out: PathBuf },
    DeleteAll { yes: bool },
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    command: Command,
    /// Doublures des tests (`test-fakes`) : URL du faux OAuth, coffre.
    test: TestOptions,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct TestOptions {
    oauth_url: Option<String>,
    vault: Option<String>,
    colab_url: Option<String>,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut config_dir = None;
    let mut data_dir = None;
    let mut client_file = None;
    let mut command = None;
    let mut json = false;
    let mut out = None;
    let mut yes = false;
    // Modifiée seulement par les options de `test-fakes`.
    #[cfg_attr(not(feature = "test-fakes"), allow(unused_mut))]
    let mut test = TestOptions::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("valeur manquante après {name}"))
        };
        match a.as_str() {
            "--config-dir" => config_dir = Some(value(a)?),
            "--data-dir" => data_dir = Some(value(a)?),
            "--client-file" => client_file = Some(value(a)?),
            "login" | "logout" | "doctor" | "export" | "delete-all" if command.is_none() => {
                command = Some(a.clone());
            }
            "--json" if !json => json = true,
            "--out" if out.is_none() => out = Some(value(a)?),
            "--yes" if !yes => yes = true,
            #[cfg(feature = "test-fakes")]
            "--test-oauth-url" => test.oauth_url = Some(value(a)?.display().to_string()),
            #[cfg(feature = "test-fakes")]
            "--test-vault" => test.vault = Some(value(a)?.display().to_string()),
            #[cfg(feature = "test-fakes")]
            "--test-colab-url" => test.colab_url = Some(value(a)?.display().to_string()),
            other => return Err(format!("argument inconnu : {other}")),
        }
    }
    if json && command.as_deref() != Some("doctor") {
        return Err("--json n'a de sens qu'avec doctor".to_owned());
    }
    if out.is_some() && command.as_deref() != Some("export") {
        return Err("--out n'a de sens qu'avec export".to_owned());
    }
    if yes && command.as_deref() != Some("delete-all") {
        return Err("--yes n'a de sens qu'avec delete-all".to_owned());
    }
    let command = match (command.as_deref(), client_file) {
        (Some("login"), Some(client_file)) => Command::Login { client_file },
        (Some("login"), None) => return Err("login : --client-file <FICHIER> exigé".to_owned()),
        (Some("logout"), None) => Command::Logout,
        (Some("logout" | "doctor" | "export" | "delete-all"), Some(_)) => {
            return Err("--client-file n'a de sens qu'avec login".to_owned());
        }
        (Some("doctor"), None) => Command::Doctor { json },
        (Some("export"), None) => Command::Export {
            out: out.ok_or("export : --out <DOSSIER> exigé")?,
        },
        (Some("delete-all"), None) => Command::DeleteAll { yes },
        _ => return Err("commande manquante".to_owned()),
    };
    Ok(Args {
        config_dir,
        data_dir,
        command,
        test,
    })
}

/// Dossiers de l'OS (02 §5), sauf s'ils sont donnés en option.
fn resolve_dirs(args: &Args) -> Result<(PathBuf, PathBuf), String> {
    if let (Some(c), Some(d)) = (&args.config_dir, &args.data_dir) {
        return Ok((c.clone(), d.clone()));
    }
    let project = directories::ProjectDirs::from("", "", "collabview")
        .ok_or("dossier de l'utilisateur introuvable : utiliser --config-dir et --data-dir")?;
    Ok((
        args.config_dir
            .clone()
            .unwrap_or_else(|| project.config_dir().to_path_buf()),
        args.data_dir
            .clone()
            .unwrap_or_else(|| project.data_dir().to_path_buf()),
    ))
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("collabview-cli : {msg}\n{USAGE}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    match run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(msg) => {
            eprintln!("collabview-cli : {msg}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run(args: &Args) -> Result<u8, String> {
    let (config_dir, data_dir) = resolve_dirs(args)?;
    // Exceptions limitées à chaque appel (2e revue du lot C) : démarrage
    // synchrone, avant la création de l'exécuteur tokio.
    #[expect(
        clippy::disallowed_methods,
        reason = "démarrage synchrone, avant la création de l'exécuteur tokio (ENF-CNC-005)"
    )]
    fs::create_private_dir_all(&data_dir)
        .map_err(|e| format!("dossier de données {} : {e}", data_dir.display()))?;
    // ENF-CNC-006 : avant toute autre action (journaux, configuration, coffre).
    #[expect(
        clippy::disallowed_methods,
        reason = "démarrage synchrone, avant la création de l'exécuteur tokio (ENF-CNC-005)"
    )]
    let _lock = match instance::acquire(&data_dir) {
        Ok(l) => l,
        Err(e @ InstanceLockError::AppRunning(_)) => {
            eprintln!("collabview-cli : {e}");
            return Ok(APP_RUNNING_EXIT_CODE);
        }
        Err(e) => return Err(e.to_string()),
    };
    let writer = telemetry::file_writer(&data_dir.join(LOGS_DIR)).map_err(|e| e.to_string())?;
    let handle = telemetry::init_global(writer, config::LogLevel::Info, env!("CARGO_PKG_VERSION"))
        .map_err(|e| e.to_string())?;
    telemetry::install_panic_hook();
    #[expect(
        clippy::disallowed_methods,
        reason = "démarrage synchrone, avant la création de l'exécuteur tokio (ENF-CNC-005)"
    )]
    let loaded = config::load(&config_dir.join(CONFIG_FILE), std::env::vars());
    if let Ok(c) = &loaded {
        handle
            .set_level(c.config.logging.level)
            .map_err(|e| e.to_string())?;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("exécuteur tokio : {e}"))?;
    let config_path = config_dir.join(CONFIG_FILE);
    let result = runtime.block_on(async {
        match &args.command {
            // `doctor` rapporte une configuration refusée au lieu d'échouer.
            Command::Doctor { json } => run_doctor(&loaded, &args.test, &data_dir, *json).await,
            Command::Login { client_file } => {
                let config = loaded.as_ref().map_err(ToString::to_string)?;
                login(config, &args.test, &config_path, client_file).await
            }
            Command::Logout => {
                let config = loaded.as_ref().map_err(ToString::to_string)?;
                logout(config, &args.test).await
            }
            Command::Export { out } => export(&data_dir, out).await,
            Command::DeleteAll { yes } => {
                delete_all(&config_dir, &data_dir, &args.test, *yes).await
            }
        }
    });
    // Arrêt borné : une tâche bloquante abandonnée sur délai (ex. sonde
    // `doctor` sur un partage réseau figé) ne retient pas le processus
    // au-delà du délai de grâce (02 §3, ENF-CNC-001).
    runtime.shutdown_timeout(collabview_engine::supervisor::SHUTDOWN_GRACE);
    result
}

/// Service OAuth sur le coffre réel ; refuse de continuer si le coffre est
/// indisponible (ENF-AUTH-002 : aucun repli).
async fn auth_service(
    config: &LoadedConfig,
    test: &TestOptions,
) -> Result<Arc<AuthService>, String> {
    let (vault, endpoints) = open_adapters(test).await.map_err(|f| f.message())?;
    let settings = auth_settings(config, endpoints);
    let svc = AuthService::start(settings, vault, Arc::new(SystemClock::new()))
        .await
        .map_err(|e| e.to_string())?;
    if let AuthState::VaultUnavailable(cause) = svc.state() {
        return Err(vault_message(&cause));
    }
    Ok(svc)
}

fn auth_settings(config: &LoadedConfig, endpoints: OAuthEndpoints) -> AuthSettings {
    let scopes = match config.config.oauth.scopes {
        OAuthScopes::Full => ScopeChoice::Full,
        OAuthScopes::Readonly => ScopeChoice::Readonly,
    };
    AuthSettings::new(endpoints, &config.config.oauth.client_id, scopes)
}

/// Échec de la construction des adaptateurs.
enum AdapterFailure {
    /// Coffre du système inutilisable, avec sa cause (ENF-AUTH-004). Le
    /// coffre de test s'ouvre toujours : ses pannes passent par l'état de
    /// `AuthService` (`vault_unavailable`).
    #[cfg_attr(feature = "test-fakes", allow(dead_code))]
    Vault(VaultUnavailableCause),
    /// Autre échec (binaire de test mal lancé, point d'accès refusé).
    Setup(String),
}

impl AdapterFailure {
    fn message(&self) -> String {
        match self {
            Self::Vault(cause) => vault_message(cause),
            Self::Setup(msg) => msg.clone(),
        }
    }
}

/// Adaptateurs construits dans `spawn_blocking` : l'ouverture du coffre
/// réel (et la lecture du coffre de test, un fichier) est bloquante
/// (ENF-CNC-005).
async fn open_adapters(
    test: &TestOptions,
) -> Result<(Arc<dyn SecretVault>, OAuthEndpoints), AdapterFailure> {
    let test = test.clone();
    tokio::task::spawn_blocking(move || adapters(&test))
        .await
        .map_err(|e| AdapterFailure::Setup(format!("ouverture du coffre interrompue : {e}")))?
}

/// Coffre et points d'accès de production. Appelé seulement dans
/// `spawn_blocking` ([`open_adapters`]).
#[cfg(not(feature = "test-fakes"))]
fn adapters(_test: &TestOptions) -> Result<(Arc<dyn SecretVault>, OAuthEndpoints), AdapterFailure> {
    // Exception limitée à cet appel (2e revue du lot C).
    #[expect(
        clippy::disallowed_methods,
        reason = "appelé seulement dans spawn_blocking (open_adapters)"
    )]
    let vault = collabview_auth::KeyringVault::open()
        .map_err(|e| AdapterFailure::Vault(VaultUnavailableCause::of(&e)))?;
    Ok((Arc::new(vault), OAuthEndpoints::production()))
}

/// Doublures des tests de bout en bout : jamais le coffre réel ni Google.
#[cfg(feature = "test-fakes")]
fn adapters(test: &TestOptions) -> Result<(Arc<dyn SecretVault>, OAuthEndpoints), AdapterFailure> {
    let (Some(url), Some(vault)) = (&test.oauth_url, &test.vault) else {
        return Err(AdapterFailure::Setup(
            "binaire de test : --test-oauth-url et --test-vault exigés".to_owned(),
        ));
    };
    let endpoints =
        OAuthEndpoints::loopback(url).map_err(|e| AdapterFailure::Setup(e.to_string()))?;
    Ok((
        Arc::new(collabview_auth::test_vault::TestVault::from_arg(vault)),
        endpoints,
    ))
}

/// Message `vault_unavailable` qui nomme le composant (ENF-AUTH-002) et
/// distingue « verrouillé » de « absent » (ENF-AUTH-004).
fn vault_message(cause: &VaultUnavailableCause) -> String {
    match cause {
        VaultUnavailableCause::Missing => format!(
            "VAULT_UNAVAILABLE : coffre du système absent ({}). Connexion impossible : installez ou démarrez ce composant (guide d'installation), puis recommencez.",
            store_component()
        ),
        VaultUnavailableCause::Locked => format!(
            "VAULT_LOCKED : coffre du système verrouillé ou en attente de déverrouillage ({}). Déverrouillez-le, puis réessayez.",
            store_component()
        ),
        VaultUnavailableCause::Failed => format!(
            "VAULT_ERROR : le coffre du système ({}) a renvoyé une erreur ; voir le journal.",
            store_component()
        ),
    }
}

async fn login(
    config: &LoadedConfig,
    test: &TestOptions,
    config_path: &Path,
    client_file: &Path,
) -> Result<u8, String> {
    let client_id = &config.config.oauth.client_id;
    if client_id.is_empty() {
        return Err(format!(
            "NOT_CONFIGURED : renseignez oauth.client_id dans {}",
            config_path.display()
        ));
    }
    // Fichier lu à la demande, depuis le chemin donné ; jamais embarqué ;
    // hors de l'exécuteur (ENF-CNC-005).
    let path = client_file.to_path_buf();
    let bytes = tokio::task::spawn_blocking(move || blocking::read(&path))
        .await
        .map_err(|e| format!("lecture interrompue : {e}"))?
        .map_err(|e| format!("CLIENT_FILE_INVALID : {} : {e}", client_file.display()))?;
    let creds = ClientCredentials::from_google_json(&bytes).map_err(|e| e.to_string())?;
    drop(bytes);
    if &creds.client_id != client_id {
        return Err(
            "CLIENT_FILE_INVALID : le client_id du fichier diffère de oauth.client_id de la configuration"
                .to_owned(),
        );
    }
    let svc = auth_service(config, test).await?;
    svc.save_client_secret(creds.client_secret)
        .await
        .map_err(|e| e.to_string())?;
    let pending = svc.begin_login().await.map_err(|e| e.to_string())?;
    println!(
        "Ouvrez cette adresse dans votre navigateur (navigateur du système) :\n\n{}\n",
        pending.authorization_url()
    );
    println!(
        "Si le navigateur est sur une autre machine, la redirection échouera : copiez alors ici\nl'URL complète de la barre d'adresse (ou le code seul), puis Entrée. Délai : 5 min."
    );
    forward_stdin(pending.paste_handle());
    let outcome = pending.finish().await.map_err(|e| e.to_string())?;
    for w in &outcome.warnings {
        match w {
            LoginWarning::StateNotVerified => eprintln!(
                "Avertissement {} : code collé seul, le paramètre state n'a pas pu être vérifié (protection par PKCE seulement).",
                w.code()
            ),
            LoginWarning::PreviousTokenNotRevoked(cause) => eprintln!(
                "Avertissement {} : l'ancien jeton n'a pas pu être révoqué ({cause}). Vous pouvez le retirer sur {PERMISSIONS_URL}",
                w.code()
            ),
        }
    }
    println!(
        "Connecté. Scopes accordés : {}",
        outcome.granted_scopes.join(" ")
    );
    if let Some(at) = outcome.refresh_token_expires_at {
        println!("Le jeton de rafraîchissement expire le {at} (UTC).");
    }
    Ok(if outcome.warnings.is_empty() {
        0
    } else {
        EXIT_WARNING
    })
}

/// Relais de l'entrée standard vers le repli manuel. Un fil système (pas
/// `spawn_blocking`) : il ne retient pas la fin du processus.
fn forward_stdin(paste: collabview_auth::PasteHandle) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            match line {
                Ok(l) if l.trim().is_empty() => {}
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    eprintln!("collabview-cli : lecture de l'entrée standard : {e}");
                    break;
                }
            }
        }
    });
    tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if let Err(e) = paste.submit(line).await {
                eprintln!("{e}");
            }
        }
    });
}

async fn logout(config: &LoadedConfig, test: &TestOptions) -> Result<u8, String> {
    let svc = auth_service(config, test).await?;
    let report = svc.logout().await.map_err(|e| e.to_string())?;
    match (report.code(), report.failure) {
        (Some(code), Some(cause)) => {
            eprintln!(
                "{code} : la révocation a échoué ({cause}). Le jeton a été supprimé du coffre. Retirez l'accès sur {PERMISSIONS_URL}"
            );
            Ok(EXIT_WARNING)
        }
        _ => {
            println!("Déconnecté.");
            Ok(0)
        }
    }
}

/// `doctor [--json]` (10 §3) : lecture seule, rapport sur la sortie
/// standard, code de sortie du rapport.
async fn run_doctor(
    loaded: &Result<LoadedConfig, ConfigError>,
    test: &TestOptions,
    data_dir: &Path,
    json: bool,
) -> Result<u8, String> {
    // Coffre, service OAuth et client Colab ouverts DANS la ligne `vault`
    // de `doctor`, sous son délai (EXF-DIAG-001) ; configuration refusée :
    // rien à ouvrir, les lignes concernées le disent.
    let connect = loaded
        .as_ref()
        .ok()
        .map(|config| -> doctor::ConnectFuture<'_> { Box::pin(connect_for_doctor(config, test)) });
    let base = directories::BaseDirs::new();
    let report = doctor::run(DoctorInputs {
        version: env!("CARGO_PKG_VERSION"),
        webview: None,
        config: loaded.as_ref(),
        data_dir,
        home: base.as_ref().map(directories::BaseDirs::home_dir),
        connect,
        data_dir_probe: doctor::probe_data_dir,
        contract_revision: contract::CONTRACT_REVISION,
        timeout: doctor::CHECK_TIMEOUT,
        database: Some(database_line(data_dir).await),
    })
    .await;
    if json {
        println!("{}", report.to_json());
    } else {
        print!("{}", report.to_text());
    }
    Ok(report.exit_code())
}

/// Ouvre le coffre et le service OAuth, puis le client Colab (ligne
/// `vault` de `doctor`). Coffre indisponible : état `vault_unavailable`,
/// sans client ; autre échec : texte de l'erreur.
async fn connect_for_doctor(
    config: &LoadedConfig,
    test: &TestOptions,
) -> Result<doctor::Connection, String> {
    let client_id_configured = !config.config.oauth.client_id.is_empty();
    let empty = || Arc::new(collabview_core::expiry::ClockSkewCell::new());
    let (vault, endpoints) = match open_adapters(test).await {
        Ok(a) => a,
        Err(AdapterFailure::Vault(cause)) => {
            tracing::warn!(op = "doctor_vault", "coffre inaccessible pour doctor");
            return Ok(doctor::Connection {
                auth: AuthSnapshot {
                    state: AuthState::VaultUnavailable(cause),
                    client_id_configured,
                },
                colab: None,
                skew: empty(),
            });
        }
        Err(AdapterFailure::Setup(msg)) => return Err(msg),
    };
    let clock = Arc::new(SystemClock::new());
    let svc = AuthService::start(auth_settings(config, endpoints), vault, clock.clone())
        .await
        .map_err(|e| e.to_string())?;
    let state = svc.state();
    let auth = AuthSnapshot {
        state,
        client_id_configured,
    };
    if matches!(state, AuthState::VaultUnavailable(_)) {
        return Ok(doctor::Connection {
            auth,
            colab: None,
            skew: empty(),
        });
    }
    let colab_config = ClientConfig::default();
    let http = HttpFactory::new(&colab_config.timeouts).map_err(|e| e.to_string())?;
    let client = ColabClient::new(&http, colab_endpoint(test)?, svc, clock, colab_config)
        .map_err(|e| e.to_string())?;
    let skew = client.clock_skew_cell();
    let colab: Arc<dyn collabview_core::ports::ColabControl> = Arc::new(client);
    Ok(doctor::Connection {
        auth,
        colab: Some(colab),
        skew,
    })
}

/// Point d'accès Colab de production.
#[cfg(not(feature = "test-fakes"))]
fn colab_endpoint(_test: &TestOptions) -> Result<ColabEndpoint, String> {
    Ok(ColabEndpoint::production())
}

/// Faux Colab des tests de bout en bout : jamais le vrai Colab.
#[cfg(feature = "test-fakes")]
fn colab_endpoint(test: &TestOptions) -> Result<ColabEndpoint, String> {
    let Some(url) = &test.colab_url else {
        return Err("binaire de test : --test-colab-url exigé par doctor".to_owned());
    };
    ColabEndpoint::loopback(url).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn arguments_are_parsed() {
        assert_eq!(
            parse_args(&s(&["--data-dir", "d", "login", "--client-file", "c.json"])).unwrap(),
            Args {
                config_dir: None,
                data_dir: Some(PathBuf::from("d")),
                command: Command::Login {
                    client_file: PathBuf::from("c.json")
                },
                test: TestOptions::default(),
            }
        );
        assert_eq!(
            parse_args(&s(&["logout"])).unwrap().command,
            Command::Logout
        );
        assert_eq!(
            parse_args(&s(&["doctor", "--json"])).unwrap().command,
            Command::Doctor { json: true }
        );
        assert_eq!(
            parse_args(&s(&["doctor"])).unwrap().command,
            Command::Doctor { json: false }
        );
        for bad in [
            &[][..],
            &["login"],
            &["x"],
            &["logout", "logout"],
            &["--data-dir"],
            &["logout", "--json"],
            &["doctor", "--json", "--json"],
            &["doctor", "--client-file", "c.json"],
        ] {
            assert!(parse_args(&s(bad)).is_err(), "{bad:?}");
        }
    }
}

/// Appels bloquants, exécutés **seulement** dans `spawn_blocking`
/// (ENF-CNC-005 : jamais sur un fil de l'exécuteur tokio).
mod blocking {
    use std::path::Path;
    use std::sync::Arc;

    use collabview_core::repo::StoreError;
    use collabview_engine::wipe::{WipePlan, WipeReport};
    use collabview_store::{OpenReport, Storage};

    #[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
    pub fn read(path: &Path) -> std::io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    #[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
    pub fn open_store(
        dir: &Path,
        clock: Arc<dyn collabview_core::ports::Clock>,
    ) -> Result<(Storage, OpenReport), StoreError> {
        Storage::open(dir, clock)
    }

    /// Lecture seule explicite : aucune écriture dans la base inspectée
    /// (ni migration, ni sauvegarde, ni `outputs.sqlite3` recréé).
    #[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
    pub fn open_store_read_only(
        dir: &Path,
        clock: Arc<dyn collabview_core::ports::Clock>,
    ) -> Result<collabview_store::ReadOnlyOpening, StoreError> {
        Storage::open_read_only(dir, clock)
    }

    #[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
    pub fn main_base_exists(dir: &Path) -> std::io::Result<bool> {
        dir.join(collabview_store::MAIN_FILE).try_exists()
    }

    #[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
    pub fn close_store(store: Storage) -> Result<(), StoreError> {
        store.close()
    }

    #[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
    pub fn file_sizes(dir: &Path) -> Result<collabview_store::FileSizes, StoreError> {
        collabview_store::file_sizes_in(dir)
    }

    /// Plan de la suppression complète : fichiers de la base (listés par
    /// `collabview-store`), journaux, configuration, verrou.
    #[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
    pub fn wipe_plan(config_dir: &Path, data_dir: &Path) -> Result<WipePlan, String> {
        let files = collabview_store::store_files(data_dir).map_err(|e| e.to_string())?;
        let files: Vec<(bool, std::path::PathBuf)> =
            files.into_iter().map(|f| (f.backup, f.path)).collect();
        collabview_engine::wipe::plan(config_dir, data_dir, &files).map_err(|e| e.to_string())
    }

    #[expect(clippy::disallowed_methods, reason = "appelé dans spawn_blocking")]
    pub fn wipe(plan: &WipePlan) -> WipeReport {
        collabview_engine::wipe::execute(plan)
    }
}

/// Ligne `database` de `doctor` en CLI : tailles lues sans ouvrir la base
/// (EXF-DAT-025) ; l'intégrité est contrôlée par l'application après son
/// premier rendu (ENF-RES-006), jamais supposée « OK » ici.
async fn database_line(data_dir: &Path) -> (doctor::CheckStatus, String) {
    let dir = data_dir.to_path_buf();
    let sizes = match tokio::task::spawn_blocking(move || blocking::file_sizes(&dir)).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(e) => Err(format!("lecture interrompue : {e}")),
    };
    match sizes {
        Ok(s) => (
            doctor::CheckStatus::Info,
            format!(
                "collabview.sqlite3 {} o, outputs.sqlite3 {} o, sauvegardes {} o ; intégrité contrôlée par l'application",
                s.main_bytes, s.outputs_bytes, s.backups_bytes
            ),
        ),
        Err(e) => (
            doctor::CheckStatus::Error,
            format!("tailles illisibles : {e}"),
        ),
    }
}

/// `export --out <DOSSIER>` (EXF-DAT-024) : base ouverte (migrée au
/// besoin), export dans un nouveau dossier de `out`, base fermée.
async fn export(data_dir: &Path, out: &Path) -> Result<u8, String> {
    let dir = data_dir.to_path_buf();
    let clock: Arc<dyn collabview_core::ports::Clock> = Arc::new(SystemClock::new());
    let (store, _) = tokio::task::spawn_blocking(move || blocking::open_store(&dir, clock))
        .await
        .map_err(|e| format!("ouverture de la base interrompue : {e}"))?
        .map_err(|e| format!("{} : {e}", store_code(&e)))?;
    let result = store.export_to(out, env!("CARGO_PKG_VERSION")).await;
    tokio::task::spawn_blocking(move || blocking::close_store(store))
        .await
        .map_err(|e| format!("fermeture de la base interrompue : {e}"))?
        .map_err(|e| format!("fermeture de la base : {e}"))?;
    let report = result.map_err(|e| format!("{} : {e}", store_code(&e)))?;
    let name = report
        .dir
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    println!("export écrit : {name}");
    for (table, n) in &report.rows {
        println!("  {table} : {n} ligne(s)");
    }
    println!(
        "  prompts : {} fichier(s), {} octets au total",
        report.prompt_files, report.bytes
    );
    tracing::info!(
        op = "cli_export",
        prompt_files = report.prompt_files,
        bytes = report.bytes,
        "export écrit"
    );
    Ok(0)
}

/// Code stable d'une erreur de la base (registre de 02 §4).
fn store_code(e: &collabview_core::repo::StoreError) -> &'static str {
    use collabview_core::repo::StoreError as E;
    match e {
        E::TooNew { .. } => "DB_TOO_NEW",
        E::Corrupt { .. } => "DB_CORRUPT",
        E::Locked => "DB_LOCKED",
        E::ReadOnly { .. } => "DB_READ_ONLY",
        E::DiskFull => "DB_DISK_FULL",
        E::Io { .. } => "DB_IO",
        _ => "DB_ERROR",
    }
}

/// Refus `RUNTIMES_ACTIVE` de `delete-all` (EXF-DAT-024, 03 §7) : la CLI
/// tient le verrou d'instance, le pilotage ne tourne donc pas ; même règle
/// et même code que l'application
/// ([`collabview_engine::wipe::active_app_runtimes`]) : runtimes `app` non
/// terminés enregistrés en base, lue en **lecture seule**
/// ([`collabview_store::Storage::open_read_only`], `outputs.sqlite3` non
/// requis). Pas de base, ou base sans schéma : aucun runtime connu. Base
/// lisible d'un schéma plus ancien : refus `DB_MIGRATION_REQUIRED` (code 2,
/// lancer l'application une fois). Base illisible (corrompue) : rien ne
/// peut être su, la suppression reste possible (`WARN`), comme dans
/// l'application (03 §7).
async fn refuse_if_runtimes_active(data_dir: &Path) -> Result<(), String> {
    let dir = data_dir.to_path_buf();
    let exists = tokio::task::spawn_blocking(move || blocking::main_base_exists(&dir))
        .await
        .map_err(|e| format!("lecture du dossier de données interrompue : {e}"))?
        .map_err(|e| format!("DB_IO : présence de la base illisible : {e}"))?;
    if !exists {
        return Ok(());
    }
    let dir = data_dir.to_path_buf();
    let clock: Arc<dyn collabview_core::ports::Clock> = Arc::new(SystemClock::new());
    let now = clock.now();
    // Lecture seule : la base est seulement inspectée avant d'être
    // supprimée (ni migration ni sauvegarde de pré-migration).
    let opened = tokio::task::spawn_blocking(move || blocking::open_store_read_only(&dir, clock))
        .await
        .map_err(|e| format!("ouverture de la base interrompue : {e}"))?;
    let store = match opened {
        Ok(collabview_store::ReadOnlyOpening::Opened(store)) => *store,
        // Aucun schéma (fichier vide) : aucun runtime n'a pu y être écrit.
        Ok(collabview_store::ReadOnlyOpening::NoSchema) => return Ok(()),
        // Lisible mais d'un schéma plus ancien : elle peut lister des
        // runtimes payants encore actifs, que ce schéma ne permet pas de
        // lire ici sans risque. Refus (décision du 2026-12-12) : la
        // supprimer effacerait leur seule trace locale.
        Ok(collabview_store::ReadOnlyOpening::NeedsMigration { found, supported }) => {
            tracing::warn!(
                op = "cli_delete_all",
                error_code = "DB_MIGRATION_REQUIRED",
                found,
                supported,
                "suppression des données refusée : base à mettre à jour"
            );
            return Err(format!(
                "DB_MIGRATION_REQUIRED : base en version {found}, cette version attend {supported} ;                  lancez l'application une fois pour mettre la base à jour, puis recommencez"
            ));
        }
        Err(e) => {
            tracing::warn!(
                op = "cli_delete_all",
                error_code = store_code(&e),
                "base illisible : runtimes actifs inconnus"
            );
            eprintln!(
                "avertissement : base illisible ({}) : runtimes actifs inconnus",
                store_code(&e)
            );
            return Ok(());
        }
    };
    let counted = collabview_engine::wipe::active_app_runtimes(&store, now).await;
    tokio::task::spawn_blocking(move || blocking::close_store(store))
        .await
        .map_err(|e| format!("fermeture de la base interrompue : {e}"))?
        .map_err(|e| format!("fermeture de la base : {e}"))?;
    let active = counted.map_err(|e| format!("{} : {e}", store_code(&e)))?;
    if active > 0 {
        tracing::info!(
            op = "cli_delete_all",
            error_code = "RUNTIMES_ACTIVE",
            count = active,
            "suppression des données refusée : runtimes actifs"
        );
        return Err(format!(
            "RUNTIMES_ACTIVE : {active} runtime(s) créé(s) par l'application encore actif(s) :              les arrêter avant de supprimer les données"
        ));
    }
    Ok(())
}

/// `delete-all [--yes]` (EXF-DAT-024) : refus `RUNTIMES_ACTIVE` si un
/// runtime `app` est actif ; plan (volumes connus), puis, avec `--yes`
/// seulement, entrées du coffre et fichiers de l'application supprimés ;
/// chaque élément retiré est listé. Sans `--yes` : plan affiché, rien
/// n'est supprimé, code 1.
async fn delete_all(
    config_dir: &Path,
    data_dir: &Path,
    test: &TestOptions,
    yes: bool,
) -> Result<u8, String> {
    refuse_if_runtimes_active(data_dir).await?;
    let plan_of = |c: PathBuf, d: PathBuf| async move {
        tokio::task::spawn_blocking(move || blocking::wipe_plan(&c, &d))
            .await
            .map_err(|e| format!("plan interrompu : {e}"))?
            .map_err(|e| format!("DATA_DELETE_FAILED : {e}"))
    };
    let (vault, _) = open_adapters(test).await.map_err(|f| f.message())?;
    let vault = collabview_auth::VaultService::new(vault, collabview_auth::VAULT_TIMEOUT);
    let mut present = Vec::new();
    for key in collabview_auth::APP_VAULT_KEYS {
        if vault.get(key).await.map_err(|e| e.to_string())?.is_some() {
            present.push(key);
        }
    }
    let plan = plan_of(config_dir.to_path_buf(), data_dir.to_path_buf()).await?;
    use collabview_engine::wipe::WipeKind as K;
    for (label, kind) in [
        ("bases", K::Database),
        ("sauvegardes", K::Backup),
        ("journaux", K::Log),
        ("configuration", K::Config),
        ("verrou", K::Lock),
    ] {
        let (n, bytes) = plan.volume(kind);
        println!("{label} : {n} fichier(s), {bytes} octets");
    }
    println!("coffre : {} entrée(s)", present.len());
    if !yes {
        println!("rien n'a été supprimé : relancer avec --yes pour confirmer");
        return Ok(EXIT_WARNING);
    }
    let mut failed = 0_usize;
    for key in &present {
        match vault.delete(key).await {
            Ok(()) => println!("supprimé : {key} (coffre)"),
            Err(e) => {
                failed += 1;
                eprintln!("non supprimé : {key} (coffre) : {e}");
            }
        }
    }
    let report = tokio::task::spawn_blocking(move || blocking::wipe(&plan))
        .await
        .map_err(|e| format!("suppression interrompue : {e}"))?;
    let name = |p: &Path| {
        p.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    };
    for i in &report.removed {
        println!("supprimé : {} ({})", name(&i.path), i.kind.as_str());
    }
    for (i, why) in &report.failed {
        eprintln!(
            "non supprimé : {} ({}) : {why}",
            name(&i.path),
            i.kind.as_str()
        );
    }
    failed += report.failed.len();
    Ok(if failed == 0 { 0 } else { EXIT_ERROR })
}
