//! Bout en bout du vrai binaire `collabview-cli` (`CARGO_BIN_EXE`) : `login`
//! et `logout` contre le faux OAuth (127.0.0.1) et un coffre de test sur
//! fichier (options `--test-oauth-url` et `--test-vault`, compilées
//! seulement avec la fonctionnalité `test-fakes`, absente du binaire
//! release, ENF-TST-004).
//!
//! Codes de sortie : 0 succès, 1 succès avec avertissement, 2 erreur,
//! 3 `APP_RUNNING` (ENF-CNC-006).

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use collabview_auth::store_component;
use collabview_testkit::oauth::{
    FAKE_ACCOUNT_EMAIL, FAKE_CLIENT_ID, FAKE_CLIENT_SECRET, FakeOAuth, OAuthCall, RevokeFault,
    fake_id_token,
};

/// Dossiers et fichiers d'un essai.
struct Cli {
    _tmp: tempfile::TempDir,
    config: PathBuf,
    data: PathBuf,
    vault: PathBuf,
    client_file: PathBuf,
    oauth_url: String,
}

/// Sortie d'une exécution.
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Cli {
    fn new(oauth: &FakeOAuth, config_client_id: &str, file_client_id: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("config.toml"),
            format!("[oauth]\nclient_id = \"{config_client_id}\"\n"),
        )
        .unwrap();
        let client_file = tmp.path().join("client_secret_desktop.json");
        std::fs::write(
            &client_file,
            format!(
                r#"{{"installed":{{"client_id":"{file_client_id}","client_secret":"{FAKE_CLIENT_SECRET}","redirect_uris":["http://localhost"]}}}}"#
            ),
        )
        .unwrap();
        Self {
            data: tmp.path().join("data"),
            vault: tmp.path().join("coffre-de-test.txt"),
            config,
            client_file,
            oauth_url: oauth.base_url(),
            _tmp: tmp,
        }
    }

    fn command(&self, vault: &str, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_collabview-cli"));
        c.arg("--config-dir")
            .arg(&self.config)
            .arg("--data-dir")
            .arg(&self.data)
            .args(["--test-oauth-url", &self.oauth_url, "--test-vault", vault])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    fn vault_arg(&self) -> String {
        self.vault.to_str().unwrap().to_owned()
    }

    /// `login` complet : lit l'URL affichée, fait le parcours du
    /// navigateur (faux OAuth, redirection vers l'écoute de bouclage).
    async fn login(&self) -> Run {
        let client = self.client_file.to_str().unwrap().to_owned();
        let mut child = self
            .command(&self.vault_arg(), &["login", "--client-file", &client])
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let reader = std::thread::spawn(move || {
            let mut all = String::new();
            for line in BufReader::new(stdout).lines() {
                let line = line.unwrap();
                // Récepteur parti (délai dépassé) : la sortie reste lue
                // jusqu'au bout, le test échoue sur le code de sortie.
                if line.trim_start().starts_with("http://127.0.0.1")
                    && tx.send(line.trim().to_owned()).is_err()
                {
                    all.push_str("[URL non transmise au test]\n");
                }
                all.push_str(&line);
                all.push('\n');
            }
            all
        });
        let url = tokio::task::spawn_blocking(move || {
            rx.recv_timeout(std::time::Duration::from_secs(60)).ok()
        })
        .await
        .unwrap();
        if let Some(url) = url {
            browse(&url).await;
        }
        let mut run = finish(child).await;
        run.stdout = reader.join().unwrap();
        run
    }

    /// Commande sans interaction.
    async fn run(&self, vault: &str, args: &[&str]) -> Run {
        let child = self.command(vault, args).spawn().unwrap();
        finish(child).await
    }

    fn vault_value(&self, key: &str) -> Option<String> {
        let text = std::fs::read_to_string(&self.vault).ok()?;
        text.lines()
            .filter_map(|l| l.split_once('\t'))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.to_owned())
    }
}

async fn browse(auth_url: &str) {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let first = http.get(auth_url).send().await.unwrap();
    assert_eq!(first.status().as_u16(), 302);
    let location = first.headers()[reqwest::header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let second = http.get(location).send().await.unwrap();
    assert_eq!(second.status().as_u16(), 200);
}

/// Attend la fin du processus (entrée standard fermée) ; lit ce qui
/// reste de ses sorties.
async fn finish(mut child: Child) -> Run {
    drop(child.stdin.take());
    tokio::task::spawn_blocking(move || {
        let mut stdout = String::new();
        if let Some(mut out) = child.stdout.take() {
            out.read_to_string(&mut stdout).unwrap();
        }
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        let status = child.wait().unwrap();
        Run {
            code: status.code(),
            stdout,
            stderr,
        }
    })
    .await
    .unwrap()
}

fn all_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries {
        let p = e.unwrap().path();
        if p.is_dir() {
            all_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// Aucun secret dans les sorties ni dans le dossier de données.
fn assert_no_secret(oauth: &FakeOAuth, cli: &Cli, runs: &[&Run]) {
    let secrets = oauth.secrets_seen();
    assert!(secrets.len() > 1, "aucun secret émis : preuve vide");
    let mut files = Vec::new();
    all_files(&cli.data, &mut files);
    assert!(!files.is_empty());
    for secret in &secrets {
        for r in runs {
            assert!(!r.stdout.contains(secret.as_str()), "{secret} sur stdout");
            assert!(!r.stderr.contains(secret.as_str()), "{secret} sur stderr");
        }
        for f in &files {
            let bytes = std::fs::read(f).unwrap();
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "{secret} dans {}",
                f.display()
            );
        }
    }
}

const REFRESH: &str = "oauth.refresh_token";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_auth_013_enf_sec_001_cli_login_then_logout_exit_0_without_secret_in_outputs() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    let login = cli.login().await;
    assert_eq!(login.code, Some(0), "{}\n{}", login.stdout, login.stderr);
    assert!(login.stdout.contains("Connecté"), "{}", login.stdout);
    let rt = cli.vault_value(REFRESH).expect("jeton au coffre");
    let logout = cli.run(&cli.vault_arg(), &["logout"]).await;
    assert_eq!(logout.code, Some(0), "{}", logout.stderr);
    assert!(logout.stdout.contains("Déconnecté"));
    assert_eq!(oauth.revoked(), vec![rt]);
    assert!(cli.vault_value(REFRESH).is_none());
    assert_no_secret(&oauth, &cli, &[&login, &logout]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_auth_013_cli_logout_with_failed_revocation_exits_1_with_revoke_failed() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    assert_eq!(cli.login().await.code, Some(0));
    oauth.fail_revoke(RevokeFault::Server(503), 1);
    let logout = cli.run(&cli.vault_arg(), &["logout"]).await;
    assert_eq!(logout.code, Some(1), "{}", logout.stderr);
    assert!(logout.stderr.contains("REVOKE_FAILED"), "{}", logout.stderr);
    assert!(
        logout
            .stderr
            .contains("https://myaccount.google.com/permissions")
    );
    assert!(
        cli.vault_value(REFRESH).is_none(),
        "entrée locale supprimée quand même"
    );
    assert_no_secret(&oauth, &cli, &[&logout]);
}

/// Même cas que `logout` : un `login` qui n'a pas pu révoquer l'ancien
/// jeton rend 1 (succès avec avertissement), pas 0. La révocation est
/// tentée **avant** l'autorisation, jamais après l'obtention du nouveau
/// jeton (chez Google, elle le révoquerait aussi : CONNAISSANCES,
/// 2026-12-11), et le nouveau jeton reste valide.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_auth_014_cli_relogin_with_failed_revocation_of_previous_token_exits_1() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    assert_eq!(cli.login().await.code, Some(0));
    let before = oauth.calls().len();
    oauth.fail_revoke(RevokeFault::Server(503), 1);
    let second = cli.login().await;
    assert_eq!(
        oauth.calls()[before..].to_vec(),
        vec![
            OAuthCall::Revoke,
            OAuthCall::Authorize,
            OAuthCall::Token("authorization_code".to_owned()),
        ]
    );
    let rt = cli.vault_value(REFRESH).expect("nouveau jeton au coffre");
    assert!(
        oauth.live_refresh_tokens().contains(&rt),
        "nouveau jeton révoqué"
    );
    assert_eq!(second.code, Some(1), "{}\n{}", second.stdout, second.stderr);
    assert!(second.stderr.contains("REVOKE_FAILED"), "{}", second.stderr);
    assert!(
        second
            .stderr
            .contains("https://myaccount.google.com/permissions")
    );
    assert!(second.stdout.contains("Connecté"));
    assert_no_secret(&oauth, &cli, &[&second]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_login_with_client_file_of_another_client_exits_2_before_any_network_call() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(
        &oauth,
        FAKE_CLIENT_ID,
        "autre-client.apps.googleusercontent.com",
    );
    let run = cli.login().await;
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    assert!(run.stderr.contains("CLIENT_FILE_INVALID"), "{}", run.stderr);
    assert!(oauth.authorize_requests().is_empty());
    assert!(oauth.token_requests().is_empty());
    assert!(!run.stderr.contains(FAKE_CLIENT_SECRET) && !run.stdout.contains(FAKE_CLIENT_SECRET));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enf_auth_002_cli_absent_vault_exits_2_naming_the_component() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    let client = cli.client_file.to_str().unwrap().to_owned();
    let run = cli
        .run("absent", &["login", "--client-file", &client])
        .await;
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    assert!(run.stderr.contains("VAULT_UNAVAILABLE"), "{}", run.stderr);
    assert!(run.stderr.contains(store_component()), "{}", run.stderr);
    assert!(oauth.authorize_requests().is_empty());
    let logout = cli.run("absent", &["logout"]).await;
    assert_eq!(logout.code, Some(2));
    assert!(logout.stderr.contains("VAULT_UNAVAILABLE"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enf_auth_004_cli_locked_vault_exits_2_with_a_distinct_message() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    let run = cli.run("locked", &["logout"]).await;
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    assert!(run.stderr.contains("VAULT_LOCKED"), "{}", run.stderr);
    assert!(!run.stderr.contains("VAULT_UNAVAILABLE"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enf_cnc_006_cli_login_while_app_runs_exits_3_and_vault_is_unchanged() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    assert_eq!(cli.login().await.code, Some(0));
    let before = std::fs::read(&cli.vault).unwrap();
    let _app = collabview_engine::instance::acquire(&cli.data).unwrap();
    let client = cli.client_file.to_str().unwrap().to_owned();
    for args in [&["login", "--client-file", &client][..], &["logout"]] {
        let run = cli.run(&cli.vault_arg(), args).await;
        assert_eq!(run.code, Some(3), "{args:?} {}", run.stderr);
        assert!(run.stderr.contains("APP_RUNNING"));
    }
    assert_eq!(std::fs::read(&cli.vault).unwrap(), before, "coffre modifié");
}

/// ENF-PRIV-007 : l'adresse du compte (dans l'`id_token` rendu par le faux
/// Google, scopes `openid email`) n'est écrite ni dans les journaux (niveau
/// `debug` compris), ni dans la configuration, ni sur les sorties. Le lot
/// 1c ne lit pas encore l'adresse ; ce test garde la règle pour la suite.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enf_priv_007_account_email_is_never_written_to_logs_or_files() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    // Journaux au niveau le plus bavard.
    let config = cli.config.join("config.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(
        "[logging]
level = \"debug\"
",
    );
    std::fs::write(&config, text).unwrap();
    let login = cli.login().await;
    assert_eq!(login.code, Some(0), "{}", login.stderr);
    // Coffre de test (hors du dossier de données), relu tant qu'il contient
    // l'entrée de la connexion.
    let vault = std::fs::read(&cli.vault).unwrap();
    assert!(
        !vault
            .windows(FAKE_ACCOUNT_EMAIL.len())
            .any(|w| w == FAKE_ACCOUNT_EMAIL.as_bytes()),
        "e-mail dans le coffre de test"
    );
    let scope = oauth.authorize_requests()[0]["scope"].clone();
    assert!(scope.split(' ').any(|s| s == "openid") && scope.split(' ').any(|s| s == "email"));
    let logout = cli.run(&cli.vault_arg(), &["logout"]).await;
    assert_eq!(logout.code, Some(0));
    let id_token = fake_id_token();
    let mut files = Vec::new();
    // Tout le dossier de l'essai : données, configuration, coffre de test.
    all_files(cli.vault.parent().unwrap(), &mut files);
    assert!(files.contains(&cli.vault), "{files:?}");
    assert!(
        files.iter().any(|f| f.to_string_lossy().contains("logs")),
        "{files:?}"
    );
    for needle in [FAKE_ACCOUNT_EMAIL, id_token.as_str()] {
        for r in [&login, &logout] {
            assert!(
                !r.stdout.contains(needle) && !r.stderr.contains(needle),
                "{needle} sur une sortie"
            );
        }
        for f in &files {
            let bytes = std::fs::read(f).unwrap();
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
                "{needle} dans {}",
                f.display()
            );
        }
    }
}

/// ENF-SEC-005, constaté en CI le 2026-12-11 : lancé depuis PowerShell 7,
/// le processus hérite d'un `PSModulePath` qui fait charger à Windows
/// PowerShell 5.1 le module `Microsoft.PowerShell.Security` de la version 7,
/// incompatible (`Get-Acl` introuvable). Le contrôle des ACL ne doit pas
/// dépendre de l'environnement du terminal de l'utilisateur.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enf_sec_005_acl_check_ignores_a_foreign_psmodulepath() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    // Faux module de PowerShell 7 : même nom, édition « Core » seulement.
    let modules = cli._tmp.path().join("ps7-modules");
    let module = modules.join("Microsoft.PowerShell.Security");
    std::fs::create_dir_all(&module).unwrap();
    std::fs::write(
        module.join("Microsoft.PowerShell.Security.psd1"),
        "@{ ModuleVersion='7.0.0.0'; GUID='a94c8c7e-9810-47c0-b8af-65089c13a35a'; \
         PowerShellVersion='7.0'; CompatiblePSEditions=@('Core'); \
         NestedModules='Microsoft.PowerShell.Security.dll'; \
         CmdletsToExport='Get-Acl','Set-Acl' }\n",
    )
    .unwrap();
    let client = cli.client_file.to_str().unwrap().to_owned();
    let child = cli
        .command("absent", &["login", "--client-file", &client])
        .env("PSModulePath", &modules)
        .spawn()
        .unwrap();
    let run = finish(child).await;
    // Le dossier de données est créé et contrôlé ; l'échec attendu est le
    // coffre absent, pas les ACL.
    assert!(!run.stderr.contains("ACL"), "{}", run.stderr);
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    assert!(run.stderr.contains("VAULT_UNAVAILABLE"), "{}", run.stderr);
}

/// EXF-AUTH-005, part du jalon 1 : la CLI n'ouvre aucune fenêtre ; elle
/// affiche l'URL d'autorisation complète, à ouvrir dans le navigateur du
/// système. La seule requête d'autorisation reçue par le faux OAuth est celle
/// du « navigateur » du test, faite depuis l'URL affichée. (Absence de crate
/// de webview et de lancement de programme : `cargo xtask check-arch`, tests
/// `exf_auth_005_*` de xtask. Fenêtres Tauri : jalon 2.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_auth_005_cli_login_only_shows_the_url_for_the_system_browser() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    let login = cli.login().await;
    assert_eq!(login.code, Some(0), "{}\n{}", login.stdout, login.stderr);
    assert!(
        login.stdout.contains("navigateur du système"),
        "{}",
        login.stdout
    );
    let shown: Vec<&str> = login
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(&cli.oauth_url))
        .collect();
    assert_eq!(shown.len(), 1, "{}", login.stdout);
    assert!(
        shown[0].contains("code_challenge_method=S256"),
        "{}",
        shown[0]
    );
    assert_eq!(oauth.authorize_requests().len(), 1);
}

/// `doctor --json` du vrai binaire après une connexion : les 12 lignes du
/// tableau 10 §3, code de sortie du processus égal à celui du rapport,
/// aucun secret, ni création ni suppression. Partiel pour EXF-DIAG-001
/// (lignes sans objet au jalon 2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_diag_001_cli_doctor_json_after_login() {
    let oauth = FakeOAuth::start().await;
    let colab = collabview_testkit::fake::FakeColab::start(
        collabview_testkit::clock::SimClock::following_real_time(
            collabview_core::clock::UtcDateTime::now(),
        ),
    )
    .await;
    colab.accept_fake_oauth_tokens();
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    let login = cli.login().await;
    assert_eq!(login.code, Some(0), "{}", login.stderr);
    let url = colab.base_url();
    let run = cli
        .run(
            &cli.vault_arg(),
            &["--test-colab-url", &url, "doctor", "--json"],
        )
        .await;
    let v: serde_json::Value = serde_json::from_str(&run.stdout)
        .unwrap_or_else(|e| panic!("JSON illisible ({e}) :\n{}\n{}", run.stdout, run.stderr));
    let checks = v["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 12, "{}", run.stdout);
    let status = |id: &str| {
        checks
            .iter()
            .find(|c| c["id"] == id)
            .map(|c| c["status"].as_str().unwrap().to_owned())
    };
    assert_eq!(status("oauth").as_deref(), Some("ok"), "{}", run.stdout);
    assert_eq!(
        status("subscription").as_deref(),
        Some("ok"),
        "{}",
        run.stdout
    );
    assert_eq!(
        status("runtime_specs").as_deref(),
        Some("ok"),
        "{}",
        run.stdout
    );
    assert_eq!(run.code, v["exit_code"].as_i64().map(|c| c as i32));
    assert!(
        colab
            .requests_for(collabview_testkit::fake::Route::CreateRuntime)
            .is_empty()
    );
    assert!(
        colab
            .requests_for(collabview_testkit::fake::Route::DeleteRuntime)
            .is_empty()
    );
    assert_no_secret(&oauth, &cli, &[&login, &run]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_diag_001_cli_doctor_text_without_login_exits_2_and_names_the_action() {
    let oauth = FakeOAuth::start().await;
    let colab = collabview_testkit::fake::FakeColab::start(
        collabview_testkit::clock::SimClock::following_real_time(
            collabview_core::clock::UtcDateTime::now(),
        ),
    )
    .await;
    let cli = Cli::new(&oauth, "", FAKE_CLIENT_ID);
    let url = colab.base_url();
    let run = cli
        .run(&cli.vault_arg(), &["--test-colab-url", &url, "doctor"])
        .await;
    assert_eq!(run.code, Some(2), "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stdout
            .contains("[AVERTISSEMENT] oauth : NOT_CONFIGURED"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("[ERREUR] subscription"),
        "{}",
        run.stdout
    );
}

/// Base de la CLI avec un projet et un prompt (heure réelle, comme la CLI).
async fn seed_base(data: &Path) {
    use collabview_core::repo::{NewProject, NewPrompt, ProjectRepo, PromptKind, PromptRepo};
    let clock: std::sync::Arc<dyn collabview_core::ports::Clock> =
        std::sync::Arc::new(collabview_engine::clock::SystemClock::new());
    let dir = data.to_path_buf();
    let (store, _) =
        tokio::task::spawn_blocking(move || collabview_store::Storage::open(&dir, clock))
            .await
            .unwrap()
            .unwrap();
    let p = ProjectRepo::create(
        &store,
        NewProject {
            name: "Projet exporté".to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .unwrap();
    PromptRepo::create(
        &store,
        NewPrompt {
            project_id: p.id,
            title: "Prompt".to_owned(),
            kind: PromptKind::Code,
            body: "print(1)\n".to_owned(),
            params_schema: "{}".to_owned(),
        },
    )
    .await
    .unwrap();
    store.backup_if_due().await.unwrap().expect("sauvegarde");
    tokio::task::spawn_blocking(move || store.close())
        .await
        .unwrap()
        .unwrap();
}

/// EXF-DAT-024 par la CLI : `export --out` écrit un nouveau dossier (JSON
/// + prompts) sans aucun secret ; `delete-all` sans `--yes` montre le plan
/// et ne supprime rien (code 1) ; avec `--yes`, plus aucun fichier dans les
/// dossiers de l'application ni aucune entrée de coffre ; application
/// lancée → refus `APP_RUNNING` (code 3), rien n'est supprimé.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_dat_024_cli_export_then_delete_all_leaves_no_file_and_no_vault_entry() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    assert_eq!(cli.login().await.code, Some(0));
    assert!(cli.vault_value(REFRESH).is_some());
    seed_base(&cli.data).await;

    let out = cli.config.parent().unwrap().join("exports");
    std::fs::create_dir_all(&out).unwrap();
    let export = cli
        .run(
            &cli.vault_arg(),
            &["export", "--out", out.to_str().unwrap()],
        )
        .await;
    assert_eq!(export.code, Some(0), "{}", export.stderr);
    let mut written = Vec::new();
    all_files(&out, &mut written);
    assert!(
        written
            .iter()
            .any(|p| p.ends_with("collabview-export.json")),
        "{written:?}"
    );
    assert!(
        written
            .iter()
            .any(|p| p.extension().is_some_and(|e| e == "txt"))
    );
    for secret in oauth.secrets_seen() {
        for f in &written {
            let bytes = std::fs::read(f).unwrap();
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "{secret} dans l'export"
            );
        }
    }

    // Application lancée : refus, rien n'est supprimé.
    {
        let _app = collabview_engine::instance::acquire(&cli.data).unwrap();
        let run = cli.run(&cli.vault_arg(), &["delete-all", "--yes"]).await;
        assert_eq!(run.code, Some(3), "{}", run.stderr);
        assert!(run.stderr.contains("APP_RUNNING"));
    }
    let plan = cli.run(&cli.vault_arg(), &["delete-all"]).await;
    assert_eq!(plan.code, Some(1), "{}", plan.stderr);
    assert!(
        plan.stdout.contains("coffre : 2 entrée(s)"),
        "{}",
        plan.stdout
    );
    assert!(plan.stdout.contains("rien n'a été supprimé"));
    assert!(cli.data.join("collabview.sqlite3").exists());
    assert!(cli.vault_value(REFRESH).is_some());

    // Sonde du coffre laissée par un arrêt brutal pendant la sonde : retirée
    // aussi.
    let mut vault_text = std::fs::read_to_string(&cli.vault).unwrap();
    vault_text.push_str("vault.probe\tsonde\n");
    std::fs::write(&cli.vault, vault_text).unwrap();
    let run = cli.run(&cli.vault_arg(), &["delete-all", "--yes"]).await;
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    for removed in [
        "collabview.sqlite3 (database)",
        "config.toml (config)",
        "oauth.refresh_token (coffre)",
        "vault.probe (coffre)",
    ] {
        assert!(run.stdout.contains(removed), "{removed} : {}", run.stdout);
    }
    let mut left = Vec::new();
    all_files(&cli.data, &mut left);
    all_files(&cli.config, &mut left);
    assert!(left.is_empty(), "fichiers restants : {left:?}");
    assert!(!cli.data.exists() && !cli.config.exists());
    assert_eq!(cli.vault_value(REFRESH), None);
    assert_eq!(cli.vault_value("oauth.client_secret"), None);
    assert_eq!(cli.vault_value("vault.probe"), None);
    assert!(written.iter().all(|p| p.exists()), "exports intacts");
}

/// `delete-all --yes` avec un runtime `app` actif en base : refus attendu
/// (`RUNTIMES_ACTIVE`, 03 §7), rien n'est supprimé.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_dat_024_cli_delete_all_refused_with_active_app_runtime() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    assert_eq!(cli.login().await.code, Some(0));
    seed_base(&cli.data).await;
    insert_active_app_runtime(&cli.data).await;
    let run = cli.run(&cli.vault_arg(), &["delete-all", "--yes"]).await;
    assert_eq!(
        run.code,
        Some(2),
        "suppression faite malgré un runtime app actif :\n{}\n{}",
        run.stdout,
        run.stderr
    );
    assert!(run.stderr.contains("RUNTIMES_ACTIVE"), "{}", run.stderr);
    assert!(cli.data.join("collabview.sqlite3").exists());
    assert!(cli.vault_value(REFRESH).is_some(), "coffre inchangé");
}

/// Runtime `app` actif (`ready`) inséré dans la base de la CLI.
async fn insert_active_app_runtime(data: &Path) {
    use collabview_core::repo::{RuntimeRecord, RuntimeRepo};
    let clock: std::sync::Arc<dyn collabview_core::ports::Clock> =
        std::sync::Arc::new(collabview_engine::clock::SystemClock::new());
    let dir = data.to_path_buf();
    let (store, _) =
        tokio::task::spawn_blocking(move || collabview_store::Storage::open(&dir, clock.clone()))
            .await
            .unwrap()
            .unwrap();
    let now = collabview_engine::clock::SystemClock::new();
    let now = collabview_core::ports::Clock::now(&now);
    RuntimeRepo::insert(
        &store,
        RuntimeRecord {
            id: collabview_core::RuntimeId::parse("cv-abcdefgh-01kc0000000000000000000007")
                .unwrap(),
            origin: collabview_core::runtime::Origin::App,
            key: collabview_core::colab::RuntimeSpecKey {
                variant: collabview_core::colab::Variant::Gpu,
                accelerator: "T4".to_owned(),
                shape: collabview_core::colab::Shape::Standard,
            },
            request_id: None,
            operation_name: None,
            state: collabview_core::state::RuntimeState::Ready,
            stop_reason: None,
            requested_at: Some(now),
            first_seen_at: now,
            ready_at: Some(now),
            stopped_at: None,
            last_activity_at: now,
            rate: Some(collabview_core::cost::CuRate::new(1.24).unwrap()),
            confirmed_expensive: false,
            session_cap_cu: None,
            stopping_since: None,
        },
    )
    .await
    .unwrap();
    tokio::task::spawn_blocking(move || store.close())
        .await
        .unwrap()
        .unwrap();
}

/// 03 §7 (décision du 2026-12-12) : `outputs.sqlite3` absent, base
/// principale lisible et à jour → le contrôle des runtimes s'applique
/// normalement (refus `RUNTIMES_ACTIVE`, rien n'est supprimé ni recréé).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_dat_024_cli_delete_all_without_outputs_still_checks_runtimes() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    assert_eq!(cli.login().await.code, Some(0));
    seed_base(&cli.data).await;
    insert_active_app_runtime(&cli.data).await;
    std::fs::remove_file(cli.data.join("outputs.sqlite3")).unwrap();
    let run = cli.run(&cli.vault_arg(), &["delete-all", "--yes"]).await;
    assert_eq!(
        run.code,
        Some(2),
        "{}
{}",
        run.stdout,
        run.stderr
    );
    assert!(run.stderr.contains("RUNTIMES_ACTIVE"), "{}", run.stderr);
    assert!(cli.data.join("collabview.sqlite3").exists());
    assert!(!cli.data.join("outputs.sqlite3").exists(), "outputs recréé");
    assert!(cli.vault_value(REFRESH).is_some(), "coffre inchangé");
}

/// 03 §7 (décision du 2026-12-12) : base lisible d'un schéma plus ancien
/// (à migrer) → `delete-all` refuse (code 2, `DB_MIGRATION_REQUIRED`, lancer
/// l'application une fois) ; rien n'est supprimé, la base n'est pas migrée.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_dat_024_cli_delete_all_refuses_base_to_migrate() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    assert_eq!(cli.login().await.code, Some(0));
    seed_base(&cli.data).await;
    insert_active_app_runtime(&cli.data).await;
    // Schéma plus ancien que l'application : `user_version` (octets 60 à
    // 63 de l'en-tête SQLite, gros-boutiste) ramené à 0, tables présentes.
    let main = cli.data.join("collabview.sqlite3");
    let mut bytes = std::fs::read(&main).unwrap();
    bytes[60..64].copy_from_slice(&0_u32.to_be_bytes());
    std::fs::write(&main, &bytes).unwrap();
    let before = file_set(&cli.data);
    let run = cli.run(&cli.vault_arg(), &["delete-all", "--yes"]).await;
    assert_eq!(
        run.code,
        Some(2),
        "{}
{}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.stderr.contains("DB_MIGRATION_REQUIRED"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("lancez l'application une fois"),
        "{}",
        run.stderr
    );
    assert_eq!(std::fs::read(&main).unwrap(), bytes, "base réécrite");
    assert_eq!(file_set(&cli.data), before);
    assert!(cli.vault_value(REFRESH).is_some(), "coffre inchangé");
}

/// Fichiers d'un dossier et de ses sous-dossiers, triés, sans les
/// `-wal`/`-shm` que SQLite crée pour **tout** lecteur d'une base en WAL
/// (index partagé, aucune donnée de la base).
fn file_set(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    all_files(dir, &mut files);
    files.retain(|f| {
        let name = f.file_name().unwrap().to_string_lossy();
        !(name.ends_with("-wal") || name.ends_with("-shm"))
    });
    files.sort();
    files
}

/// EXF-DAT-024, ENF-RES-005 : `delete-all` lit la base en **lecture
/// seule** pour compter les runtimes actifs : ni migration, ni sauvegarde
/// de pré-migration, ni `outputs.sqlite3` recréé. Base de 0 octet (processus
/// tué à la création) : laissée telle quelle, aucun fichier ajouté. Base
/// saine : octets et fichiers inchangés.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exf_dat_024_cli_delete_all_plan_never_writes_the_base() {
    let oauth = FakeOAuth::start().await;
    let cli = Cli::new(&oauth, FAKE_CLIENT_ID, FAKE_CLIENT_ID);
    assert_eq!(cli.login().await.code, Some(0));
    std::fs::create_dir_all(&cli.data).unwrap();
    let main = cli.data.join("collabview.sqlite3");
    std::fs::write(&main, b"").unwrap();
    let before = file_set(&cli.data);
    let plan = cli.run(&cli.vault_arg(), &["delete-all"]).await;
    assert_eq!(plan.code, Some(1), "{}\n{}", plan.stdout, plan.stderr);
    assert_eq!(std::fs::metadata(&main).unwrap().len(), 0, "base migrée");
    assert_eq!(file_set(&cli.data), before, "fichiers ajoutés");

    std::fs::remove_file(&main).unwrap();
    seed_base(&cli.data).await;
    let before = file_set(&cli.data);
    let bytes = std::fs::read(&main).unwrap();
    let plan = cli.run(&cli.vault_arg(), &["delete-all"]).await;
    assert_eq!(plan.code, Some(1), "{}\n{}", plan.stdout, plan.stderr);
    assert!(
        !plan.stderr.contains("base illisible"),
        "base saine jugée illisible : {}",
        plan.stderr
    );
    assert_eq!(std::fs::read(&main).unwrap(), bytes, "base réécrite");
    assert_eq!(file_set(&cli.data), before, "fichiers ajoutés ou retirés");
}
