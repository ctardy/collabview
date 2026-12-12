//! Tests de bout en bout sur le vrai binaire de l'application (12 §1 :
//! WebDriver par `tauri-driver`, client W3C minimal ci-dessous, sur `reqwest`) :
//! - ENF-UIS-001 : la CSP s'applique dans la webview (script en ligne,
//!   gestionnaire d'événement en ligne et script distant bloqués, violation
//!   constatée) ;
//! - ENF-UIS-004 : la navigation vers une URL externe, ou vers
//!   `https://tauri.localhost`, est bloquée ; la page reste l'interface
//!   embarquée ; `window.open` n'ouvre aucune fenêtre ;
//! - ENF-ACC-005 : reflow à 320 px CSS, et 200 % (fenêtre de 640 px CSS,
//!   soit 1280 px à 200 %, texte doublé) sans défilement horizontal.
//! - Lot 2b-2b, écrans en lecture seule, sur faux Colab et faux OAuth
//!   (`collabview-testkit`, dans le processus du test, 127.0.0.1) injectés
//!   par `--test-colab-url`, `--test-oauth-url` et `--test-vault` (fichier
//!   du coffre de test dans le dossier temporaire) : barre supérieure
//!   (EXF-UI-001), GPU (EXF-RTM-001, EXF-CST-001), bandeaux (EXF-UI-004),
//!   assistant (EXF-AUTH-008), absence de fuite (EXF-UI-008), Paramètres
//!   (EXF-AUTH-012, EXF-CFG-005), Diagnostic (EXF-DIAG-001), hors ligne
//!   (ENF-RES-001, partie du jalon 2 : critère découpé). Jamais le vrai
//!   Google ni le vrai Colab.
//! - Jalon 3, pilotage sur les mêmes doublures (runtimes de cette
//!   installation reclassés `app`) : arrêt d'urgence (EXF-CST-014) et son
//!   raccourci (EXF-UI-010) ; avec les vraies boîtes natives, pilotées par
//!   UI Automation (`native_dialog.ps1`, décision du 2026-12-12) :
//!   fermeture avec choix (ENF-CNC-002), rappel du coût horaire
//!   (EXF-RTM-030), arrêt d'un `discovered` (EXF-UI-005, partie du jalon
//!   3), réutilisation proposée (EXF-RTM-006) ; et première réconciliation
//!   lente (EXF-RTM-021).
//!
//! Exécution (ignorés par défaut : pilotes externes nécessaires) :
//! `cargo test -p collabview-app --test e2e -- --ignored --test-threads=1`
//! avec les variables `E2E_COLLABVIEW_APP` (binaire de test, construit avec
//! `--features test-fakes` : dossiers injectés, jamais le vrai profil),
//! `E2E_TAURI_DRIVER` et `E2E_MSEDGEDRIVER` (noms hors du préfixe
//! `COLLABVIEW_`, que la configuration de l'application refuserait). Une
//! variable absente fait échouer le test (jamais de succès silencieux).
//! L'application hérite de l'environnement du pilote : les variables
//! `COLLABVIEW_*` en sont retirées (surcharges de configuration, EXF-CFG-003).
//! Aucun accès réseau : les URL externes visées sont en `.invalid`
//! (RFC 2606, jamais résolues).
//!
//! Diagnostic (échec CI du 2026-12-11, `error sending request` sans
//! cause) : une erreur WebDriver cite toute sa chaîne de causes ; la sortie
//! de `tauri-driver` et de `msedgedriver` (qui en hérite) est écrite dans un
//! fichier, imprimé si le test échoue ; en fin de test tout l'arbre de
//! processus est arrêté (`taskkill /T /F`) et les deux ports doivent être
//! libres, au début comme à la fin.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Client WebDriver W3C minimal (12 §1) : seules les commandes utiles aux
/// e2e. HTTP sur 127.0.0.1 (aucun TLS). Toute réponse d'erreur WebDriver
/// (statut non 2xx ou champ `value.error`) devient une erreur explicite,
/// sans repli.
struct Client {
    http: reqwest::Client,
    base: String,
    session: String,
}

/// Échec d'une commande WebDriver.
#[derive(Debug)]
struct WdError(String);

impl std::fmt::Display for WdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Client {
    /// Nouvelle session (`POST /session`) avec les capacités `caps`.
    async fn new_session(base: &str, caps: Value) -> Result<Self, WdError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| WdError(format!("client HTTP : {}", causes(&e))))?;
        // Délai propre à la création de session, au-delà de celui de
        // msedgedriver pour lancer l'application (60 s) : son erreur
        // (« session not created… ») doit parvenir au test, jamais être
        // masquée par le délai du client.
        let value = send(
            http.post(format!("{base}/session"))
                .timeout(SESSION_TIMEOUT)
                .body(json!({"capabilities": {"alwaysMatch": caps}}).to_string()),
        )
        .await?;
        let session = value["sessionId"]
            .as_str()
            .ok_or_else(|| WdError(format!("réponse de session sans sessionId : {value}")))?
            .to_owned();
        Ok(Self {
            http,
            base: base.to_owned(),
            session,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/session/{}{path}", self.base, self.session)
    }

    async fn get(&self, path: &str) -> Result<Value, WdError> {
        send(self.http.get(self.url(path))).await
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, WdError> {
        send(self.http.post(self.url(path)).body(body.to_string())).await
    }

    /// Exécution de script synchrone (`POST /execute/sync`).
    async fn execute(&self, script: &str, args: Vec<Value>) -> Result<Value, WdError> {
        self.post("/execute/sync", &json!({"script": script, "args": args}))
            .await
    }

    /// URL du document (`GET /url`).
    async fn current_url(&self) -> Result<String, WdError> {
        let v = self.get("/url").await?;
        v.as_str()
            .map(str::to_owned)
            .ok_or_else(|| WdError(format!("URL attendue : {v}")))
    }

    /// Navigation (`POST /url`).
    async fn goto(&self, url: &str) -> Result<(), WdError> {
        self.post("/url", &json!({"url": url})).await.map(|_| ())
    }

    /// Premier élément du sélecteur CSS (`POST /element`) ; erreur
    /// `no such element` s'il n'existe pas.
    async fn find(&self, css: &str) -> Result<Value, WdError> {
        self.post("/element", &json!({"using": "css selector", "value": css}))
            .await
    }

    /// Attend un élément, au plus `max`.
    async fn wait_for(&self, css: &str, max: Duration) -> Result<Value, WdError> {
        let deadline = Instant::now() + max;
        loop {
            match self.find(css).await {
                Ok(v) => return Ok(v),
                Err(e) if e.0.starts_with("no such element") && Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Poignées des fenêtres (`GET /window/handles`).
    async fn windows(&self) -> Result<Vec<Value>, WdError> {
        let v = self.get("/window/handles").await?;
        v.as_array()
            .cloned()
            .ok_or_else(|| WdError(format!("liste de fenêtres attendue : {v}")))
    }

    /// Largeur extérieure de la fenêtre (`GET /window/rect`).
    async fn window_width(&self) -> Result<u64, WdError> {
        let v = self.get("/window/rect").await?;
        v["width"]
            .as_u64()
            .ok_or_else(|| WdError(format!("rectangle de fenêtre attendu : {v}")))
    }

    /// Taille de la fenêtre (`POST /window/rect`).
    async fn set_window_size(&self, width: u64, height: u64) -> Result<(), WdError> {
        self.post("/window/rect", &json!({"width": width, "height": height}))
            .await
            .map(|_| ())
    }

    /// Fin de session (`DELETE /session/{id}`) : ferme l'application.
    async fn close(self) -> Result<(), WdError> {
        self.quit().await
    }

    /// Ferme la session sans consommer le client (session ouverte par le
    /// banc de test, voir `AppEnd::ClosedByTest`) : le pilote arrête
    /// l'application sans passer par sa fermeture (comme un arrêt brutal).
    async fn quit(&self) -> Result<(), WdError> {
        send(self.http.delete(self.url(""))).await.map(|_| ())
    }
}

/// Erreur et toute sa chaîne de causes (`source()`) : `reqwest` n'affiche
/// que le premier maillon (« error sending request »), sans la cause
/// réelle (connexion refusée, fermée, délai…).
fn causes(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut next = e.source();
    while let Some(cause) = next {
        text.push_str(" : ");
        text.push_str(&cause.to_string());
        next = cause.source();
    }
    text
}

/// Envoie une commande et rend `value`, ou l'erreur WebDriver explicite.
async fn send(req: reqwest::RequestBuilder) -> Result<Value, WdError> {
    let resp = req
        .header("content-type", "application/json; charset=utf-8")
        .send()
        .await
        .map_err(|e| WdError(format!("requête WebDriver : {}", causes(&e))))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| WdError(format!("lecture de la réponse WebDriver : {}", causes(&e))))?;
    let body: Value = serde_json::from_str(&text).map_err(|e| {
        WdError(format!(
            "réponse WebDriver non JSON ({status}) : {e} : {text}"
        ))
    })?;
    let value = body.get("value").cloned().ok_or_else(|| {
        WdError(format!(
            "réponse WebDriver sans `value` ({status}) : {text}"
        ))
    })?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        let message = value["message"].as_str().unwrap_or_default();
        return Err(WdError(format!("{error} ({status}) : {message}")));
    }
    if !status.is_success() {
        return Err(WdError(format!("statut WebDriver {status} : {text}")));
    }
    Ok(value)
}

/// Une seule application à la fois : la seconde instance se fermerait
/// (plugin single-instance, ENF-SEC-009).
static SERIAL: Mutex<()> = Mutex::new(());

/// Délai de `POST /session` (voir `Client::new_session`).
const SESSION_TIMEOUT: Duration = Duration::from_secs(150);

const DRIVER_PORT: u16 = 47_444;
const NATIVE_PORT: u16 = 47_445;
const APP_ORIGIN: &str = "http://tauri.localhost/";

fn required_file(var: &str) -> PathBuf {
    let value = std::env::var_os(var).unwrap_or_else(|| {
        panic!("variable {var} absente : e2e impossible (voir l'en-tête du fichier)")
    });
    let path = PathBuf::from(value);
    assert!(
        path.is_file(),
        "{var} = {} : fichier absent",
        path.display()
    );
    path
}

/// Pilote `tauri-driver` et son enfant `msedgedriver`, arrêtés ensemble à
/// la fin du test. Leurs sorties (héritées par `msedgedriver`) vont dans
/// `log`, imprimé si le test échoue.
struct Driver {
    child: Child,
    log: PathBuf,
    /// Garde le dossier du journal jusqu'à l'impression.
    _dir: tempfile::TempDir,
}

/// Ports du pilote et du pilote natif : un port encore tenu au début d'un
/// test signale un processus d'un test précédent qui a survécu.
const PORTS: [u16; 2] = [DRIVER_PORT, NATIVE_PORT];

/// Vrai si personne n'écoute sur `port` (IPv4 et IPv6 de bouclage) : la
/// connexion est refusée. Une écoute d'essai (`bind`) ne convient pas : sous
/// Windows, des connexions en `TIME_WAIT` sur le port la feraient échouer
/// alors qu'aucun processus ne survit.
fn port_free(port: u16) -> bool {
    let timeout = Duration::from_millis(300);
    ["127.0.0.1", "::1"].into_iter().all(|host| {
        let addr = std::net::SocketAddr::new(host.parse().unwrap(), port);
        TcpStream::connect_timeout(&addr, timeout).is_err()
    })
}

/// Attend que les deux ports soient libres, ou échoue en les nommant.
fn wait_ports_free(when: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let busy: Vec<u16> = PORTS.into_iter().filter(|p| !port_free(*p)).collect();
        if busy.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{when} : ports {busy:?} encore tenus (tauri-driver ou msedgedriver d'un test précédent ?)"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

impl Driver {
    /// Arrête tout l'arbre de processus (`taskkill /T /F` : `Child::kill`
    /// ne tue que `tauri-driver`, et `msedgedriver` garderait le port
    /// natif au test suivant).
    fn kill_tree(&mut self) -> Result<(), String> {
        let pid = self.child.id().to_string();
        let out = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .output()
            .map_err(|e| format!("taskkill : {e}"))?;
        // Déjà terminé : taskkill échoue, mais `try_wait` le confirme.
        let exited = self
            .child
            .try_wait()
            .map_err(|e| format!("état de tauri-driver : {e}"))?
            .is_some();
        if !out.status.success() && !exited {
            return Err(format!(
                "taskkill {pid} : {} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        self.child
            .wait()
            .map_err(|e| format!("attente de tauri-driver : {e}"))?;
        Ok(())
    }

    fn print_log(&self) {
        // Octets bruts : la console écrit dans la page de code du système,
        // pas forcément en UTF-8.
        match std::fs::read(&self.log) {
            Ok(bytes) => eprintln!(
                "----- sortie de tauri-driver et msedgedriver ({}) -----\n{}\n-----",
                self.log.display(),
                String::from_utf8_lossy(&bytes)
            ),
            Err(e) => eprintln!("journal du pilote illisible ({}) : {e}", self.log.display()),
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let failed = std::thread::panicking();
        let killed = self.kill_tree();
        if failed || killed.is_err() {
            self.print_log();
        }
        if let Err(e) = killed {
            if failed {
                eprintln!("arrêt du pilote : {e}");
            } else {
                panic!("arrêt du pilote : {e}");
            }
        }
        // Un échec du test est déjà en cours : pas de seconde panique.
        if !failed {
            wait_ports_free("fin du test");
        }
    }
}

fn start_driver() -> Driver {
    let tauri_driver = required_file("E2E_TAURI_DRIVER");
    let msedgedriver = required_file("E2E_MSEDGEDRIVER");
    wait_ports_free("début du test");
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("driver.log");
    let out = std::fs::File::create(&log).unwrap();
    let err = out.try_clone().unwrap();
    let mut cmd = Command::new(tauri_driver);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("COLLABVIEW_") {
            cmd.env_remove(name);
        }
    }
    let child = cmd
        .args(["--port", &DRIVER_PORT.to_string()])
        .args(["--native-port", &NATIVE_PORT.to_string()])
        .arg("--native-driver")
        .arg(msedgedriver)
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("lancement de tauri-driver");
    let driver = Driver {
        child,
        log,
        _dir: dir,
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(("127.0.0.1", DRIVER_PORT)).is_err() {
        assert!(
            Instant::now() < deadline,
            "tauri-driver n'écoute pas sur {DRIVER_PORT}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    driver
}

/// Session WebDriver sur l'application, dossiers injectés dans `dirs`.
async fn open_app(dirs: &Path) -> Client {
    open_app_with(dirs, &[]).await
}

/// Comme [`open_app`], avec des arguments de plus (forme `--opt=valeur`).
async fn open_app_with(dirs: &Path, extra: &[String]) -> Client {
    let app = required_file("E2E_COLLABVIEW_APP");
    // Forme `--opt=valeur` : msedgedriver réécrit les arguments en options
    // Chromium (valeur isolée préfixée de `--`, tri), voir `startup.rs`.
    let cfg = format!("--config-dir={}", dirs.join("cfg").display());
    let data = format!("--data-dir={}", dirs.join("data").display());
    let mut args = vec![cfg, data];
    args.extend(extra.iter().cloned());
    let caps = json!({
        "tauri:options": {
            "application": app,
            "args": args,
        }
    });
    snapshot("avant POST /session");
    let started = Instant::now();
    let session = Client::new_session(&format!("http://127.0.0.1:{DRIVER_PORT}"), caps).await;
    eprintln!("POST /session : {} ms", started.elapsed().as_millis());
    if session.is_err() {
        snapshot("après l'échec de POST /session");
    }
    let client = session.expect("session WebDriver");
    // Interface montée : la navigation de la coque est présente.
    client
        .wait_for("nav a", Duration::from_secs(20))
        .await
        .expect("interface embarquée non montée");
    // Dossiers bien injectés : le journal est dans le dossier de test (le
    // build de test refuse de démarrer avec un seul dossier injecté).
    let logs = dirs.join("data").join("logs");
    assert!(
        logs.is_dir(),
        "journal absent de {} : dossiers non injectés",
        logs.display()
    );
    client
}

/// Processus utiles (pilotes, application, WebView2) et écoutes TCP sur
/// les ports des e2e. Imprimé sur la sortie d'erreur, que le banc de test
/// ne montre que si le test échoue.
fn snapshot(when: &str) {
    let tasks = command_text("tasklist", &["/FO", "CSV", "/NH"]);
    let tasks: Vec<&str> = tasks
        .lines()
        .filter(|l| {
            let l = l.to_ascii_lowercase();
            ["collabview", "msedge", "tauri-driver"]
                .iter()
                .any(|n| l.contains(n))
        })
        .collect();
    let net = command_text("netstat", &["-ano", "-p", "TCP"]);
    let ports: Vec<&str> = net
        .lines()
        .filter(|l| PORTS.iter().any(|p| l.contains(&format!(":{p} "))))
        .collect();
    eprintln!(
        "----- {when} : processus -----\n{}\n----- {when} : ports {PORTS:?} -----\n{}\n-----",
        tasks.join("\n"),
        ports.join("\n")
    );
}

/// Sortie d'une commande de diagnostic, ou la cause de son échec.
fn command_text(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(out) => format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(e) => format!("{program} : {e}"),
    }
}

/// Dossiers injectés dans l'application ; si le test échoue, leur contenu
/// et le journal de l'application sont imprimés.
struct AppDirs(tempfile::TempDir);

impl Drop for AppDirs {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let root = self.0.path();
        let mut stack = vec![root.to_path_buf()];
        let mut files = Vec::new();
        while let Some(dir) = stack.pop() {
            match std::fs::read_dir(&dir) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.is_dir() {
                            stack.push(path);
                        } else {
                            files.push(path);
                        }
                    }
                }
                Err(e) => eprintln!("{} illisible : {e}", dir.display()),
            }
        }
        eprintln!("----- dossiers de l'application ({}) -----", root.display());
        for file in &files {
            eprintln!("{}", file.display());
        }
        for file in files
            .iter()
            .filter(|f| f.starts_with(root.join("data").join("logs")))
        {
            match std::fs::read(file) {
                Ok(bytes) => eprintln!(
                    "----- journal {} -----\n{}",
                    file.display(),
                    String::from_utf8_lossy(&bytes)
                ),
                Err(e) => eprintln!("journal {} illisible : {e}", file.display()),
            }
        }
        eprintln!("-----");
    }
}

fn run(body: impl AsyncFnOnce(&Client, &Path)) {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let _driver = start_driver();
    // Déclarés après le pilote : imprimés avant son arrêt (ordre inverse).
    let app_dirs = AppDirs(tempfile::tempdir().unwrap());
    let dirs = &app_dirs.0;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let client = open_app(dirs.path()).await;
        body(&client, dirs.path()).await;
        client.close().await.expect("fermeture de la session");
    });
}

async fn js(client: &Client, script: &str) -> Value {
    client
        .execute(script, vec![])
        .await
        .unwrap_or_else(|e| panic!("{script} : {e}"))
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// Lignes du journal de l'application (dossier de données injecté).
fn app_log(dirs: &Path) -> Vec<Value> {
    let logs = dirs.join("data").join("logs");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&logs).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        out.extend(
            text.lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap()),
        );
    }
    out
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn enf_uis_001_e2e_injected_inline_and_remote_scripts_are_blocked_by_csp() {
    run(async |client, _dirs| {
        let setup = r#"
            window.__csp = [];
            document.addEventListener('securitypolicyviolation',
                (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI));
            window.__pwned = [];
            const s = document.createElement('script');
            s.textContent = 'window.__pwned.push("inline-script")';
            document.head.append(s);
            const i = document.createElement('img');
            i.setAttribute('onerror', 'window.__pwned.push("inline-handler")');
            i.src = 'data:,pas-une-image';
            document.body.append(i);
            const r = document.createElement('script');
            r.src = 'https://example.invalid/x.js';
            r.onload = () => window.__pwned.push('remote-script');
            document.head.append(r);
            return true;
        "#;
        assert_eq!(js(client, setup).await, json!(true));
        pause(1_500).await;
        let pwned = js(client, "return window.__pwned;").await;
        assert_eq!(pwned, json!([]), "code injecté exécuté : {pwned}");
        let violations = js(client, "return window.__csp;").await;
        let list: Vec<String> = violations
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        for expected in [
            "script-src-elem inline",
            "script-src-attr inline",
            "script-src-elem https://example.invalid/x.js",
        ] {
            assert!(
                list.iter().any(|v| v == expected),
                "violation « {expected} » absente : {list:?}"
            );
        }
    });
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn enf_uis_004_e2e_external_and_https_navigation_is_blocked() {
    run(async |client, dirs| {
        for target in [
            "https://example.invalid/",
            "https://tauri.localhost/",
            "http://example.invalid/",
        ] {
            js(client, "window.__marker = 42; return true;").await;
            let script = format!("window.location.href = '{target}'; return true;");
            js(client, &script).await;
            pause(1_500).await;
            let url = client.current_url().await.unwrap();
            assert!(
                url.as_str().starts_with(APP_ORIGIN),
                "{target} : page quittée ({url})"
            );
            // Même document (aucun rechargement) : le marqueur est intact.
            assert_eq!(
                js(client, "return window.__marker;").await,
                json!(42),
                "{target}"
            );
            client.find("nav a").await.expect("coque absente");
        }
        // Navigation commandée par WebDriver (`POST /url`) : refusée aussi.
        // Le résultat de la commande est journalisé ; seul compte l'état
        // constaté ensuite (page inchangée).
        js(client, "window.__marker = 43; return true;").await;
        let nav = client.goto("https://example.invalid/").await;
        eprintln!("POST /url vers example.invalid : {nav:?}");
        pause(1_000).await;
        let url = client.current_url().await.unwrap();
        assert!(
            url.starts_with(APP_ORIGIN),
            "WebDriver : page quittée ({url})"
        );
        assert_eq!(js(client, "return window.__marker;").await, json!(43));
        // `window.open` : aucune nouvelle fenêtre.
        let opened = js(
            client,
            "return window.open('https://example.invalid/') === null;",
        )
        .await;
        pause(1_000).await;
        assert_eq!(opened, json!(true));
        assert_eq!(client.windows().await.unwrap().len(), 1);
        // Le garde de l'application a refusé (et non une erreur réseau).
        let refused: Vec<Value> = app_log(dirs)
            .into_iter()
            .filter(|l| {
                l["level"] == "WARN" && l["msg"].as_str().is_some_and(|m| m.contains("navigation"))
            })
            .collect();
        assert!(
            refused.len() >= 4,
            "refus de navigation non journalisés : {refused:?}"
        );
        for line in &refused {
            assert_ne!(line["host"], "", "{line}");
        }
    });
}

/// Largeur visible, largeur du document et éléments qui débordent à droite.
const OVERFLOW: &str = r"
    const w = document.documentElement.clientWidth;
    const out = [...document.querySelectorAll('body *')]
        .filter((e) => e.getClientRects().length > 0 && e.getBoundingClientRect().right > w + 1)
        .map((e) => e.tagName + '.' + e.className);
    return [window.innerWidth, w, document.documentElement.scrollWidth, out];
";

/// Donne à la zone d'affichage la largeur `inner` (px CSS) : la largeur
/// extérieure compense le cadre de la fenêtre.
async fn resize_inner(client: &Client, inner: u64) -> Value {
    let outer = client.window_width().await.unwrap();
    let current = js(client, "return window.innerWidth;")
        .await
        .as_u64()
        .unwrap();
    let frame = outer.saturating_sub(current);
    client.set_window_size(inner + frame, 700).await.unwrap();
    pause(500).await;
    js(client, OVERFLOW).await
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn enf_acc_005_e2e_reflow_at_320_px_and_200_percent_without_horizontal_scroll() {
    run(async |client, _dirs| {
        // 320 px CSS (WCAG 1.4.10).
        let m = resize_inner(client, 320).await;
        assert!(m[0].as_u64().unwrap() <= 330, "largeur non atteinte : {m}");
        assert!(
            m[2].as_u64().unwrap() <= m[1].as_u64().unwrap(),
            "défilement horizontal à 320 px : {m}"
        );
        assert_eq!(m[3], json!([]), "éléments hors champ à 320 px : {m}");
        // 200 % d'une fenêtre de 1280 px = 640 px CSS, texte doublé (1.4.4).
        js(
            client,
            "document.documentElement.style.fontSize = '200%'; return true;",
        )
        .await;
        let m = resize_inner(client, 640).await;
        assert!(
            m[2].as_u64().unwrap() <= m[1].as_u64().unwrap(),
            "défilement horizontal à 200 % : {m}"
        );
        assert_eq!(m[3], json!([]), "éléments hors champ à 200 % : {m}");
    });
}

// --- Lot 2b-2b : écrans en lecture seule, sur faux Colab et faux OAuth ---

use collabview_engine::config::{self, ConfigEdit};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{FakeColab, Fault, Route};
use collabview_testkit::oauth::{FAKE_CLIENT_ID, FAKE_CLIENT_SECRET, FakeOAuth};

/// Jeton de rafraîchissement « déjà au coffre » (session précédente).
const REFRESH_TOKEN: &str = "1//e2e-refresh-token-0001";

/// Doublures et fichiers d'un test : faux Colab, faux OAuth, coffre de
/// test et configuration, tous dans le dossier temporaire.
struct World {
    colab: FakeColab,
    oauth: FakeOAuth,
    vault: PathBuf,
    config: PathBuf,
}

impl World {
    /// `config.toml` par défaut, avec le faux client si `client`.
    fn write_config(&self, client: bool) {
        std::fs::write(&self.config, config::DEFAULT_CONFIG_TOML).unwrap();
        if client {
            config::save_edits(
                &self.config,
                &[ConfigEdit::ClientId(FAKE_CLIENT_ID.to_owned())],
                Vec::new(),
            )
            .unwrap();
        }
    }

    /// Client configuré, jeton au coffre et connu du faux OAuth : état
    /// `connected` dès le démarrage (connexion faite avant, e-mail inconnu).
    fn connected(&self) {
        self.write_config(true);
        std::fs::write(
            &self.vault,
            format!(
                "{}\t{FAKE_CLIENT_SECRET}\n{}\t{REFRESH_TOKEN}\n",
                collabview_auth::CLIENT_SECRET_KEY,
                collabview_auth::REFRESH_TOKEN_KEY
            ),
        )
        .unwrap();
        self.oauth
            .register_refresh_token(REFRESH_TOKEN, collabview_auth::SCOPE_COLAB);
    }

    /// Témoin de panne du coffre de test (`<coffre>.absent`, voir
    /// `TestVault::ABSENT_MARKER_SUFFIX`, compilé seulement avec
    /// `test-fakes`, absent de ce binaire de test) : EXF-UI-004.
    fn vault_marker(&self) -> PathBuf {
        let mut name = self.vault.as_os_str().to_owned();
        name.push(".absent");
        PathBuf::from(name)
    }
}

/// Trois types, dont un non éligible (`eligible` absent, CONNAISSANCES).
fn three_specs() -> Vec<Value> {
    vec![
        json!({"key": {"variant": "VARIANT_GPU", "accelerator": "T4", "shape": "SHAPE_STANDARD"}, "eligible": true}),
        json!({"key": {"variant": "VARIANT_GPU", "accelerator": "A100", "shape": "SHAPE_HIGHMEM"}, "eligible": true}),
        json!({"key": {"variant": "VARIANT_TPU", "accelerator": "V5E1", "shape": "SHAPE_STANDARD"}}),
    ]
}

/// Comme [`run`], avec les doublures : `prepare` écrit la configuration et
/// le coffre avant le lancement. Exécuteur multi-fil : les doublures
/// répondent pendant que le test attend WebDriver. À la fin, aucune
/// requête hors contrat ni écriture sur Colab (jalon 2 : lecture seule).
fn run_world(prepare: impl FnOnce(&World), body: impl AsyncFnOnce(&Client, &Path, &World)) {
    run_world_with(false, prepare, body);
}

/// Comme [`run_world`] ; `writes` : écritures sur Colab permises (jalon 3,
/// pilotage), sinon refusées en fin de test (jalon 2).
fn run_world_with(
    writes: bool,
    prepare: impl FnOnce(&World),
    body: impl AsyncFnOnce(&Client, &Path, &World),
) {
    run_world_until(writes, AppEnd::SessionClosed, prepare, body);
}

/// Fin de l'application dans un test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppEnd {
    /// Le test ferme la session WebDriver (l'application est arrêtée par
    /// le pilote).
    SessionClosed,
    /// L'application s'est terminée d'elle-même (fermeture menée à son
    /// terme, ENF-CNC-002) : la session n'existe plus, le test vérifie que
    /// le processus est bien fini.
    AppExited,
    /// Le test a lui-même fermé ses sessions (plusieurs lancements).
    ClosedByTest,
}

/// Lance l'application sur les doublures de `world` (dossiers injectés
/// dans `dirs`), interface en français (textes attendus des catalogues fr).
async fn launch(dirs: &Path, world: &World) -> Client {
    let extra = [
        format!("--test-colab-url={}", world.colab.base_url()),
        format!("--test-oauth-url={}", world.oauth.base_url()),
        format!("--test-vault={}", world.vault.display()),
    ];
    let client = open_app_with(dirs, &extra).await;
    js(
        &client,
        "const s = document.querySelector('#pref-lang'); s.value = 'fr'; \
         s.dispatchEvent(new Event('change')); return true;",
    )
    .await;
    client
}

/// Comme [`run_world_with`] ; `end` : qui termine l'application.
fn run_world_until(
    writes: bool,
    end: AppEnd,
    prepare: impl FnOnce(&World),
    body: impl AsyncFnOnce(&Client, &Path, &World),
) {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let _driver = start_driver();
    let app_dirs = AppDirs(tempfile::tempdir().unwrap());
    let dirs = app_dirs.0.path();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let clock = SimClock::following_real_time(time::UtcDateTime::now());
        let colab = FakeColab::start(clock).await;
        colab.accept_fake_oauth_tokens();
        let oauth = FakeOAuth::start().await;
        std::fs::create_dir_all(dirs.join("cfg")).unwrap();
        let world = World {
            colab,
            oauth,
            vault: dirs.join("coffre.txt"),
            config: dirs.join("cfg").join("config.toml"),
        };
        prepare(&world);
        let client = launch(dirs, &world).await;
        body(&client, dirs, &world).await;
        match end {
            AppEnd::SessionClosed => client.close().await.expect("fermeture de la session"),
            AppEnd::AppExited => {
                native(NativeOp::Gone, LONG).await;
            }
            AppEnd::ClosedByTest => {}
        }
        assert_eq!(world.colab.take_violations(), Vec::<String>::new());
        assert_eq!(world.oauth.take_violations(), Vec::<String>::new());
        for route in [Route::CreateRuntime, Route::DeleteRuntime] {
            assert!(
                writes || world.colab.requests_for(route).is_empty(),
                "écriture sur Colab au jalon 2 : {route:?}"
            );
        }
    });
}

/// Attend que `script` rende une valeur ni `false` ni `null`, au plus `max`.
async fn wait_js(client: &Client, script: &str, max: Duration) -> Value {
    let deadline = Instant::now() + max;
    loop {
        let v = js(client, script).await;
        if v != json!(false) && !v.is_null() {
            return v;
        }
        assert!(Instant::now() < deadline, "délai dépassé : {script} → {v}");
        pause(200).await;
    }
}

/// Va à l'écran `path` et attend son montage (`data-screen`).
async fn goto_screen(client: &Client, path: &str, screen: &str) {
    js(client, &format!("location.hash = '#/{path}'; return true;")).await;
    let found = client
        .wait_for(
            &format!("[data-screen='{screen}']"),
            Duration::from_secs(10),
        )
        .await;
    if let Err(e) = found {
        // État de la page pour le diagnostic : adresse, contenu, erreurs.
        let page = client
            .execute(
                "return [location.hash, document.querySelector('main').textContent, window.__errors];",
                vec![],
            )
            .await;
        panic!("écran {screen} non monté : {e} ; page : {page:?}");
    }
}

/// Codes des bandeaux, dans l'ordre affiché.
const BANNER_CODES: &str =
    "return [...document.querySelectorAll('.banners .banner')].map((b) => b.dataset.code);";

/// Valeur d'un indicateur de la barre supérieure.
fn indicator(name: &str) -> String {
    format!(
        "const v = document.querySelector('[data-indicator=\"{name}\"] .indicator__value'); \
         return v === null || v.textContent === 'Chargement…' ? false : v.textContent;"
    )
}

const LONG: Duration = Duration::from_secs(20);

/// Vrai quand l'indicateur de connexion affiche `label` (texte du badge,
/// sans son icône).
fn auth_state_is(label: &str) -> String {
    format!(
        "const v = document.querySelector('[data-indicator=\"auth\"] .badge__label');          return v !== null && v.textContent === '{label}';"
    )
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_ui_001_exf_cst_001_e2e_top_bar_on_every_screen_with_cap_and_stop_button() {
    run_world(
        |w| {
            w.connected();
            w.colab.add_runtime("rt-e2e-1");
        },
        async |client, _dirs, _w| {
            for (path, screen) in [
                ("", Some("home")),
                ("gpu", Some("gpu")),
                ("runtimes", Some("runtimes")),
                ("settings", Some("settings")),
                ("diagnostic", Some("diagnostic")),
                ("setup", Some("setup")),
                ("inexistant", None),
            ] {
                match screen {
                    Some(s) => goto_screen(client, path, s).await,
                    None => {
                        js(client, &format!("location.hash = '#/{path}'; return true;")).await;
                        pause(300).await;
                    }
                }
                wait_js(client, &auth_state_is("Connecté"), LONG).await;
                let runtimes = wait_js(client, &indicator("runtimes"), LONG).await;
                assert_eq!(runtimes, json!("1"), "{path}");
                let cost = wait_js(client, &indicator("cost"), LONG).await;
                let cost = cost.as_str().unwrap();
                // EXF-CST-001 : « estimé » et source du taux ; minimum « ≥ ».
                assert!(cost.starts_with("≥ "), "{path} : {cost}");
                assert!(cost.contains("CU estimés"), "{path} : {cost}");
                assert!(cost.contains("(défaut non vérifié)"), "{path} : {cost}");
                // Jalon 3 : coût du jour / plafond, le bouton d'arrêt
                // d'urgence (EXF-CST-014) et l'aide `?` (EXF-UI-010).
                assert!(cost.contains("/ plafond "), "{path} : {cost}");
                let buttons = js(
                    client,
                    "return [...document.querySelectorAll('.topbar button')].map((b) => [b.dataset.action, b.textContent]);",
                )
                .await;
                assert_eq!(
                    buttons,
                    json!([["emergency-stop", "Arrêt d'urgence"], ["help", "?"]]),
                    "{path}"
                );
            }
            // Échéance à 7 jours (valeur observée) : pas de bandeau
            // d'échéance (EXF-AUTH-012) ; le runtime du faux Colab n'a pas
            // été créé par l'application : bandeau `RUNTIME_DISCOVERED`
            // (EXF-RTM-008) après la réconciliation du démarrage.
            let codes = wait_js(
                client,
                &format!(
                    "const c = (() => {{ {BANNER_CODES} }})(); return c.length === 2 ? c : false;"
                ),
                LONG,
            )
            .await;
            assert_eq!(codes, json!(["TEST_BUILD", "RUNTIME_DISCOVERED"]));
        },
    );
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_rtm_001_e2e_gpu_screen_three_types_one_not_eligible_visible_not_selectable() {
    run_world(
        |w| {
            w.connected();
            w.colab.set_specs(three_specs());
        },
        async |client, _dirs, _w| {
            goto_screen(client, "gpu", "gpu").await;
            let rows = wait_js(
                client,
                "const li = [...document.querySelectorAll('li.spec')]; \
                 return li.length === 3 ? li.map((l) => [l.dataset.accelerator, \
                 l.querySelector('input').disabled, l.querySelector('.spec__name').textContent, \
                 l.querySelector('.spec__rate').textContent, \
                 l.querySelector('.spec__eligibility').textContent]) : false;",
                LONG,
            )
            .await;
            assert_eq!(
                rows,
                json!([
                    [
                        "T4",
                        false,
                        "T4 · VARIANT_GPU · SHAPE_STANDARD",
                        "1,24 CU/h (estimé ; défaut non vérifié)",
                        "Éligible"
                    ],
                    [
                        "A100",
                        false,
                        "A100 · VARIANT_GPU · SHAPE_HIGHMEM",
                        "8,16 CU/h (estimé ; défaut non vérifié)",
                        "Éligible"
                    ],
                    [
                        "V5E1",
                        true,
                        "V5E1 · VARIANT_TPU · SHAPE_STANDARD",
                        "coût inconnu (aucun taux pour cet accélérateur)",
                        "Non éligible pour ce compte"
                    ]
                ])
            );
            // Non sélectionnable : un clic ne le coche pas ; un type éligible, si.
            let checked = js(
                client,
                "const i = [...document.querySelectorAll('li.spec input')]; \
                 i[2].click(); i[0].click(); return i.map((x) => x.checked);",
            )
            .await;
            assert_eq!(checked, json!([true, false, false]));
        },
    );
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn enf_res_001_e2e_offline_banner_shown_with_data_age_then_removed() {
    run_world(
        |w| {
            w.connected();
            w.colab.set_specs(three_specs());
        },
        async |client, _dirs, w| {
            goto_screen(client, "gpu", "gpu").await;
            wait_js(
                client,
                "return document.querySelectorAll('li.spec').length === 3;",
                LONG,
            )
            .await;
            // Réseau coupé pour toutes les tentatives d'une relecture (6,
            // ENF-COL-001) : connexion fermée sans réponse.
            w.colab
                .inject(Route::Subscription, Fault::CloseConnection, 6);
            js(
                client,
                "document.querySelector('[data-action=\"action.refresh\"]').click(); return true;",
            )
            .await;
            let codes = wait_js(
                client,
                "const c = [...document.querySelectorAll('.banners .banner')].map((b) => b.dataset.code); \
                 return c.includes('COLAB_UNAVAILABLE') ? c : false;",
                Duration::from_secs(120),
            )
            .await;
            assert_eq!(codes, json!(["TEST_BUILD", "COLAB_UNAVAILABLE"]));
            // Données gardées, avec leur âge et la raison.
            let stale = wait_js(
                client,
                "const a = document.querySelector('.age--stale'); return a === null ? false : a.textContent;",
                LONG,
            )
            .await;
            let stale = stale.as_str().unwrap();
            assert!(stale.contains("Hors ligne"), "{stale}");
            assert!(stale.contains("COLAB_UNAVAILABLE"), "{stale}");
            assert!(stale.contains("Lu le "), "{stale}");
            assert_eq!(
                js(
                    client,
                    "return document.querySelectorAll('li.spec').length;"
                )
                .await,
                json!(3)
            );
            // Réseau revenu : relecture réussie, bandeau et mention retirés.
            js(
                client,
                "document.querySelector('[data-action=\"action.refresh\"]').click(); return true;",
            )
            .await;
            wait_js(
                client,
                "return document.querySelector('.age--stale') === null && \
                 ![...document.querySelectorAll('.banners .banner')].some((b) => b.dataset.code === 'COLAB_UNAVAILABLE');",
                Duration::from_secs(60),
            )
            .await;
        },
    );
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_ui_004_e2e_vault_banner_not_dismissible_stacked_in_order_and_removed_when_lifted() {
    run_world(
        |w| {
            w.write_config(true);
            std::fs::write(
                &w.vault,
                format!(
                    "{}\t{FAKE_CLIENT_SECRET}\n",
                    collabview_auth::CLIENT_SECRET_KEY
                ),
            )
            .unwrap();
            std::fs::write(w.vault_marker(), "").unwrap();
        },
        async |client, _dirs, w| {
            // Deux bandeaux, empilés dans l'ordre d'apparition.
            let codes = wait_js(
                client,
                "const c = [...document.querySelectorAll('.banners .banner')].map((b) => b.dataset.code); \
                 return c.length === 2 ? c : false;",
                LONG,
            )
            .await;
            assert_eq!(codes, json!(["TEST_BUILD", "VAULT_UNAVAILABLE"]));
            // Non masquable : aucun bouton (de fermeture ou autre) dans les bandeaux.
            assert_eq!(
                js(
                    client,
                    "return document.querySelectorAll('.banners button').length;"
                )
                .await,
                json!(0)
            );
            let text = js(
                client,
                "return document.querySelector('[data-code=\"VAULT_UNAVAILABLE\"]').textContent;",
            )
            .await;
            assert!(
                text.as_str().unwrap().contains("Coffre du système absent"),
                "{text}"
            );
            goto_screen(client, "settings", "settings").await;
            client
                .wait_for("[data-action='auth.recheck']", LONG)
                .await
                .expect("bouton « vérifier à nouveau » absent");
            pause(500).await;
            assert_eq!(
                js(client, BANNER_CODES).await,
                json!(["TEST_BUILD", "VAULT_UNAVAILABLE"]),
                "bandeau retiré alors que la cause dure"
            );
            // Cause levée (composant revenu), nouvelle vérification.
            std::fs::remove_file(w.vault_marker()).unwrap();
            js(
                client,
                "document.querySelector('[data-action=\"auth.recheck\"]').click(); return true;",
            )
            .await;
            let codes = wait_js(
                client,
                "const c = [...document.querySelectorAll('.banners .banner')].map((b) => b.dataset.code); \
                 return c.length === 1 ? c : false;",
                LONG,
            )
            .await;
            assert_eq!(codes, json!(["TEST_BUILD"]));
            wait_js(client, &auth_state_is("Déconnecté"), LONG).await;
        },
    );
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_auth_008_e2e_first_launch_shows_the_seven_steps_in_order() {
    run_world(
        |w| {
            // Premier lancement : aucun fichier de configuration, coffre vide.
            std::fs::write(&w.vault, "").unwrap();
        },
        async |client, _dirs, _w| {
            client
                .wait_for("[data-screen='setup']", LONG)
                .await
                .expect("assistant non affiché au premier lancement");
            assert!(client.current_url().await.unwrap().ends_with("#/setup"));
            let steps = wait_js(
                client,
                "const li = [...document.querySelectorAll('ol.steps > li')]; \
                 return li.length === 7 ? li.map((l) => [l.dataset.step, \
                 l.querySelector('.step__text').textContent]) : false;",
                LONG,
            )
            .await;
            assert_eq!(
                steps,
                json!([
                    ["1", "Créez un projet Google Cloud."],
                    ["2", "Activez l'API Colab dans ce projet."],
                    [
                        "3",
                        "Configurez l'écran de consentement OAuth, de type « externe »."
                    ],
                    [
                        "4",
                        "Ajoutez votre compte Google comme utilisateur test : sans cela, Google refuse la connexion d'un projet en « Testing »."
                    ],
                    [
                        "5",
                        "Créez un client OAuth de type « Application de bureau » (Desktop)."
                    ],
                    [
                        "6",
                        "Téléchargez le fichier JSON de ce client, puis importez-le ici."
                    ],
                    ["7", "Indiquez si votre projet est en « Testing »."]
                ])
            );
            let state = wait_js(
                client,
                "const s = document.querySelector('.login-state'); return s === null ? false : s.textContent;",
                LONG,
            )
            .await;
            assert_eq!(
                state,
                json!("Importez d'abord le fichier du client (étape 6).")
            );
            // Le secret ne se saisit jamais : aucun champ de texte, import natif.
            assert_eq!(
                js(
                    client,
                    "return document.querySelectorAll('input[type=text], input[type=password], textarea').length;"
                )
                .await,
                json!(0)
            );
            assert_eq!(
                js(
                    client,
                    "return document.querySelector('li[data-step=\"6\"] [data-action=\"settings.client.import\"]') !== null;"
                )
                .await,
                json!(true)
            );
        },
    );
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_ui_008_e2e_hundred_round_trips_leave_subscriptions_and_listeners_unchanged() {
    run_world(
        |w| {
            w.connected();
            w.colab.add_runtime("rt-e2e-1");
        },
        async |client, _dirs, _w| {
            const COUNTERS: &str = "return window.__collabviewCounters();";
            // Erreurs de la page, rendues par `goto_screen` en cas d'échec.
            js(
                client,
                "window.__errors = [];                  window.addEventListener('error', (e) => window.__errors.push(e.message));                  window.addEventListener('unhandledrejection', (e) => window.__errors.push(String(e.reason)));                  return true;",
            )
            .await;
            goto_screen(client, "runtimes", "runtimes").await;
            goto_screen(client, "", "home").await;
            pause(1_000).await;
            let before = js(client, COUNTERS).await;
            // Coque : `app://notice`, `auth://state` et, depuis le jalon 3,
            // `guard://alert` (barre supérieure) et `runtime://state`
            // (annonces de la coque, ENF-ACC-003).
            assert_eq!(before["tauriListeners"], json!(4), "{before}");
            assert_eq!(before["outputChannels"], json!(0), "{before}");
            // L'écran Runtimes écoute `auth://state` et `runtime://state` :
            // deux écouteurs de plus tant qu'il est monté.
            goto_screen(client, "runtimes", "runtimes").await;
            pause(500).await;
            let on_runtimes = js(client, COUNTERS).await;
            assert_eq!(on_runtimes["tauriListeners"], json!(6), "{on_runtimes}");
            goto_screen(client, "", "home").await;
            // Sans pause, la 200e navigation (100e aller-retour) en moins de
            // 10 s est ignorée par la webview (constaté le 2026-12-11, deux
            // fois ; hypothèse : limitation des navigations de Chromium) :
            // 60 ms de pause par navigation gardent le rythme en deçà.
            for _ in 0..100 {
                goto_screen(client, "runtimes", "runtimes").await;
                pause(60).await;
                goto_screen(client, "", "home").await;
                pause(60).await;
            }
            pause(1_500).await;
            let after = js(client, COUNTERS).await;
            assert_eq!(after, before);
        },
    );
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_auth_012_exf_cfg_005_e2e_expiry_banner_24_hours_before_and_testing_box_saved_to_config() {
    run_world(
        |w| {
            w.connected();
            // Google annonce une échéance dans 23 h : moins de 24 h.
            w.oauth.set_refresh_token_expires_in(Some(23 * 3600));
        },
        async |client, dirs, w| {
            // Premier appel à Colab : rafraîchissement, échéance connue.
            wait_js(client, &indicator("runtimes"), LONG).await;
            goto_screen(client, "settings", "settings").await;
            let banner = wait_js(
                client,
                "const b = document.querySelector('[data-code=\"AUTH_EXPIRY\"]'); \
                 return b === null ? false : b.textContent;",
                LONG,
            )
            .await;
            assert!(banner.as_str().unwrap().contains("expire le"), "{banner}");
            let expiry = wait_js(
                client,
                "const dt = [...document.querySelectorAll('dt')].find((d) => d.textContent === 'Échéance de la connexion'); \
                 return dt === undefined ? false : dt.nextElementSibling.textContent;",
                LONG,
            )
            .await;
            assert!(
                expiry.as_str().unwrap().ends_with("(donnée par Google)"),
                "{expiry}"
            );
            // EXF-CFG-005, côté écran : la case « Testing » est enregistrée.
            js(
                client,
                "const b = document.querySelector('#testing-project'); b.click(); return true;",
            )
            .await;
            wait_js(
                client,
                "return document.body.textContent.includes('Enregistré.') && \
                 document.querySelector('#testing-project').checked;",
                LONG,
            )
            .await;
            let saved = std::fs::read_to_string(&w.config).unwrap();
            assert!(
                saved.contains("testing_project = true"),
                "config.toml non enregistré : {saved}"
            );
            // Aucun fichier temporaire laissé (l'atomicité elle-même est
            // prouvée par les tests du moteur, pas ici).
            // installation-id : identifiant d'installation (EXF-DAT-008),
            // écrit au démarrage dans le dossier de configuration.
            let mut names: Vec<String> = std::fs::read_dir(dirs.join("cfg"))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            assert_eq!(
                names,
                vec!["config.toml".to_owned(), "installation-id".to_owned()]
            );
        },
    );
}

#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_diag_001_e2e_diagnostic_screen_shows_each_line_with_its_status() {
    run_world(
        |w| {
            w.connected();
            w.colab.add_runtime("rt-e2e-1");
        },
        async |client, _dirs, _w| {
            goto_screen(client, "diagnostic", "diagnostic").await;
            let rows = wait_js(
                client,
                "const r = [...document.querySelectorAll('tr[data-check]')]; \
                 return r.length > 0 ? r.map((x) => [x.dataset.check, x.dataset.status, \
                 x.querySelector('.badge__label').textContent, x.querySelector('.detail').textContent]) : false;",
                Duration::from_secs(60),
            )
            .await;
            let rows = rows.as_array().unwrap();
            let get = |id: &str| -> &Value {
                rows.iter()
                    .find(|r| r[0] == id)
                    .unwrap_or_else(|| panic!("ligne {id} absente : {rows:?}"))
            };
            // `version` est informative (10 §3).
            assert_eq!(get("version")[1], "info", "{:?}", get("version"));
            // Lignes exigibles au jalon 2, sur faux Colab connecté : OK.
            for id in [
                "config",
                "vault",
                "oauth",
                "subscription",
                "runtime_specs",
                "runtimes",
            ] {
                assert_eq!(get(id)[1], "ok", "{id} : {:?}", get(id));
                assert_eq!(get(id)[2], "OK", "{id}");
            }
            // Version de la webview lue par l'application (lot 2b-2).
            let version = get("version")[3].as_str().unwrap();
            assert!(version.contains("webview"), "{version}");
            assert!(!version.contains("webview inconnue"), "{version}");
            // Jalon 4 (lot B) : la ligne base est examinée (intégrité,
            // tailles) ; base neuve et saine : OK.
            assert_eq!(get("database")[1], "ok", "{:?}", get("database"));
            assert_eq!(get("database")[2], "OK");
            // Pas encore exigible : « sans objet », jamais OK.
            assert_eq!(get("updates")[1], "not_applicable");
        },
    );
}

// --- Jalon 3 : pilotage (faux Colab, runtimes reclassés `app`) ---

/// Identifiant d'installation écrit avant le lancement : les runtimes
/// `cv-<installation>-…` du faux Colab sont reclassés `app` par la
/// première réconciliation (EXF-RTM-009), sans création ni boîte native.
const INSTALLATION: &str = "e2etest1";

fn app_runtime(n: char) -> String {
    format!("cv-{INSTALLATION}-01jz00000000000000000000{n}{n}")
}

impl World {
    /// Connecté, installation connue, et ces runtimes de cette
    /// installation actifs chez le faux Colab.
    fn with_app_runtimes(&self, ids: &[String]) {
        self.connected();
        let cfg = self.config.parent().unwrap();
        std::fs::write(cfg.join("installation-id"), INSTALLATION).unwrap();
        for id in ids {
            self.colab.add_runtime(id);
        }
    }
}

/// Attend que l'écran Runtimes montre `n` runtimes d'origine `app`
/// (réconciliation faite, plus de « vérification en cours »).
async fn wait_app_runtimes(client: &Client, n: usize) {
    goto_screen(client, "runtimes", "runtimes").await;
    wait_js(
        client,
        &format!(
            "if (document.querySelector('.verifying') !== null) return false; \
             const dd = [...document.querySelectorAll('[data-screen=\"runtimes\"] dd')]; \
             return dd.filter((d) => d.textContent === 'créé par collabview').length === {n};"
        ),
        LONG,
    )
    .await;
}

/// Appuie sur Ctrl+Alt+Maj+S (actions clavier WebDriver), puis relâche.
async fn press_emergency_shortcut(client: &Client) {
    let down = |k: &str| json!({"type": "keyDown", "value": k});
    let up = |k: &str| json!({"type": "keyUp", "value": k});
    // Control, Alt, Shift (codes WebDriver), puis « s ».
    let (ctrl, alt, shift) = ("\u{E009}", "\u{E00A}", "\u{E008}");
    client
        .post(
            "/actions",
            &json!({"actions": [{"type": "key", "id": "clavier", "actions": [
                down(ctrl), down(alt), down(shift), down("s"),
                up("s"), up(shift), up(alt), up(ctrl)
            ]}]}),
        )
        .await
        .expect("actions clavier");
}

/// EXF-CST-014 : trois runtimes `app` ; le bouton d'arrêt d'urgence (barre
/// supérieure, sans confirmation) fait partir les 3 `delete` en moins de
/// 2 s ; l'un échoue (403, non relancé) → résultat par runtime, l'échec
/// affiché en erreur avec son code, nouvelle tentative proposée ; la
/// nouvelle tentative arrête le runtime restant.
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_cst_014_e2e_emergency_button_three_deletes_under_two_seconds_failure_shown_and_retry() {
    let ids: Vec<String> = ['a', 'b', 'c'].into_iter().map(app_runtime).collect();
    run_world_with(
        true,
        |w| w.with_app_runtimes(&ids),
        async |client, _dirs, w| {
            wait_app_runtimes(client, 3).await;
            w.colab.inject(
                Route::DeleteRuntime,
                Fault::Status {
                    http: 403,
                    status: "PERMISSION_DENIED",
                    retry_after: None,
                },
                1,
            );
            let started = Instant::now();
            js(
                client,
                "document.querySelector('[data-action=\"emergency-stop\"]').click(); return true;",
            )
            .await;
            while w.colab.requests_for(Route::DeleteRuntime).len() < 3 {
                assert!(
                    started.elapsed() < Duration::from_secs(2),
                    "{} delete en 2 s",
                    w.colab.requests_for(Route::DeleteRuntime).len()
                );
                pause(20).await;
            }
            // Borne stricte : la boucle peut sortir jusqu'à 20 ms après 2 s.
            let elapsed = started.elapsed();
            assert!(elapsed < Duration::from_secs(2), "3 delete en {elapsed:?}");
            eprintln!("3 delete en {} ms", elapsed.as_millis());
            // Résultat par runtime : un échec, affiché avec son code.
            let report = wait_js(
                client,
                "const li = [...document.querySelectorAll('.emergency__results li')]; \
                 return li.length === 3 ? li.map((l) => [l.dataset.runtime, l.dataset.outcome, \
                 l.querySelector('.error-view') !== null]) : false;",
                LONG,
            )
            .await;
            let rows = report.as_array().unwrap();
            let failed: Vec<&Value> = rows.iter().filter(|r| r[1] == "failed").collect();
            assert_eq!(failed.len(), 1, "{report}");
            assert_eq!(
                failed[0][2],
                json!(true),
                "échec non affiché en erreur : {report}"
            );
            let mut seen: Vec<String> = rows
                .iter()
                .map(|r| r[0].as_str().unwrap().to_owned())
                .collect();
            seen.sort();
            assert_eq!(seen, ids);
            let summary = js(
                client,
                "return document.querySelector('.emergency__report p').textContent;",
            )
            .await;
            assert_eq!(
                summary,
                json!("Arrêt d'urgence : 3 runtime(s), 1 échec(s).")
            );
            // Nouvelle tentative proposée, puis faite : le runtime restant
            // reçoit un nouveau `delete`, sans échec cette fois.
            let failed_id = failed[0][0].as_str().unwrap().to_owned();
            js(
                client,
                "document.querySelector('.emergency__report [data-action=\"emergency.retry\"]').click(); return true;",
            )
            .await;
            wait_js(
                client,
                "const p = document.querySelector('.emergency__report p'); \
                 return p !== null && p.textContent.endsWith(' 0 échec(s).') \
                 && document.querySelector('.emergency__report [data-action=\"emergency.retry\"]') === null;",
                LONG,
            )
            .await;
            let deletes = w.colab.requests_for(Route::DeleteRuntime);
            assert!(
                deletes
                    .iter()
                    .filter(|r| r.path.contains(&failed_id)
                        || r.query.iter().any(|(_, v)| v.contains(&failed_id))
                        || String::from_utf8_lossy(&r.body).contains(&failed_id))
                    .count()
                    >= 2,
                "nouvelle tentative sans delete du runtime en échec : {} delete",
                deletes.len()
            );
        },
    );
}

/// EXF-UI-010 : Ctrl+Alt+Maj+S tapé dans un champ de saisie (formulaire du
/// solde, accueil) → aucun arrêt ; même combinaison hors champ → arrêt
/// d'urgence (`delete` du runtime `app`). Sa présence dans l'aide est
/// prouvée par le test de composant
/// `partial_ui_010_help_lists_the_emergency_shortcut_and_is_keyboard_accessible`.
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_ui_010_e2e_shortcut_inactive_in_a_field_and_stops_outside() {
    let ids = vec![app_runtime('d')];
    run_world_with(
        true,
        |w| w.with_app_runtimes(&ids),
        async |client, _dirs, w| {
            wait_app_runtimes(client, 1).await;
            goto_screen(client, "", "home").await;
            wait_js(
                client,
                "const i = document.querySelector('#balance-cu'); \
                 if (i === null) return false; i.focus(); \
                 return document.activeElement === i;",
                LONG,
            )
            .await;
            press_emergency_shortcut(client).await;
            pause(2000).await;
            assert!(
                w.colab.requests_for(Route::DeleteRuntime).is_empty(),
                "arrêt depuis un champ de saisie"
            );
            let report = js(
                client,
                "return document.querySelector('.emergency__report').textContent;",
            )
            .await;
            assert_eq!(report, json!(""));
            // Hors champ : focus rendu au document.
            js(
                client,
                "document.activeElement.blur(); return document.activeElement === document.body;",
            )
            .await;
            press_emergency_shortcut(client).await;
            let started = Instant::now();
            while w.colab.requests_for(Route::DeleteRuntime).is_empty() {
                assert!(started.elapsed() < LONG, "aucun arrêt hors champ");
                pause(50).await;
            }
            wait_js(
                client,
                "const li = document.querySelector('.emergency__results li'); \
                 return li !== null && li.dataset.outcome !== 'failed';",
                LONG,
            )
            .await;
            let deletes = w.colab.requests_for(Route::DeleteRuntime);
            assert_eq!(deletes.len(), 1, "un seul delete attendu");
        },
    );
}

// --- Boîtes natives (UI Automation, décision du 2026-12-12) ---
//
// Le binaire instrumenté ouvre les vraies boîtes de Tauri (TaskDialog de
// Windows, `TauriPresenter`), que WebDriver ne pilote pas. Le test les
// pilote par UI Automation, avec le script `native_dialog.ps1` (Windows
// PowerShell 5.1 et son .NET : aucune dépendance ajoutée). Le script est
// embarqué dans le binaire des e2e et écrit dans un dossier temporaire à
// chaque appel (en CI, ce binaire tourne hors du dépôt, sous un autre
// utilisateur). Aucun code livré n'est modifié pour ces tests.

const NATIVE_DIALOG_SCRIPT: &str = include_str!("native_dialog.ps1");

/// Délai d'apparition d'une boîte native.
const DIALOG_WAIT: Duration = Duration::from_secs(20);

/// Titre de la fenêtre principale (`main_window`).
const MAIN_TITLE: &str = "collabview";

/// Opération du script sur les boîtes natives (voir son en-tête).
enum NativeOp<'a> {
    /// Attend la boîte de ce titre et la décrit.
    Wait(&'a str),
    /// Échoue si une boîte de ce titre est ouverte.
    Absent(&'a str),
    /// Clique ce bouton (titre, bouton).
    Click(&'a str, &'a str),
    /// Ferme la boîte sans choix (croix, Échap).
    Dismiss(&'a str),
    /// Demande la fermeture de la fenêtre de ce titre (croix).
    Close(&'a str),
    /// Attend la fin du processus de l'application.
    Gone,
}

/// Nom du processus de l'application (nom du binaire de test).
fn app_process() -> String {
    required_file("E2E_COLLABVIEW_APP")
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// Lance le script ; tout échec (boîte absente au bout de `timeout`,
/// bouton introuvable…) fait échouer le test avec la sortie du script.
async fn native(op: NativeOp<'_>, timeout: Duration) -> Value {
    let mut args: Vec<String> = Vec::new();
    let mut push = |k: &str, v: &str| {
        args.push(format!("-{k}"));
        args.push(v.to_owned());
    };
    match op {
        NativeOp::Wait(t) => {
            push("Op", "wait");
            push("Title", t);
        }
        NativeOp::Absent(t) => {
            push("Op", "absent");
            push("Title", t);
        }
        NativeOp::Click(t, b) => {
            push("Op", "click");
            push("Title", t);
            push("Button", b);
        }
        NativeOp::Dismiss(t) => {
            push("Op", "dismiss");
            push("Title", t);
        }
        NativeOp::Close(t) => {
            push("Op", "close");
            push("Title", t);
        }
        NativeOp::Gone => push("Op", "gone"),
    }
    push("Process", &app_process());
    push("TimeoutMs", &timeout.as_millis().to_string());
    tokio::task::spawn_blocking(move || {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("native_dialog.ps1");
        std::fs::write(&script, NATIVE_DIALOG_SCRIPT).unwrap();
        let out = Command::new("powershell.exe")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive"])
            .args(["-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .args(&args)
            .output()
            .expect("lancement de powershell.exe");
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        assert!(
            out.status.success(),
            "boîte native {args:?} : {}\n{stdout}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_str::<Value>(&stdout)
            .unwrap_or_else(|e| panic!("sortie du script {args:?} non JSON : {e} : {stdout}"))
    })
    .await
    .unwrap()
}

/// Boîte native vue : message et boutons (dans l'ordre affiché).
#[derive(Debug, PartialEq, Eq)]
struct NativeDialog {
    message: String,
    buttons: Vec<String>,
}

/// Attend la boîte `title` et vérifie son message et ses boutons.
async fn expect_dialog(title: &str, message: &str, buttons: &[String]) {
    let v = native(NativeOp::Wait(title), DIALOG_WAIT).await;
    let seen = NativeDialog {
        message: v["message"]
            .as_str()
            .unwrap_or_else(|| panic!("message absent : {v}"))
            .to_owned(),
        buttons: v["buttons"]
            .as_array()
            .unwrap_or_else(|| panic!("boutons absents : {v}"))
            .iter()
            .map(|b| b.as_str().unwrap_or_default().to_owned())
            .collect(),
    };
    let expected = NativeDialog {
        message: message.to_owned(),
        buttons: buttons.to_vec(),
    };
    assert_eq!(seen, expected, "boîte native {title:?}");
}

/// Texte des catalogues de l'interface (comme les boîtes natives).
fn tr(lang: DialogLang, key: &str, params: &[(&str, &str)]) -> String {
    let params: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    pilot_host::translate(lang, key, &params).unwrap()
}

/// Lignes complètes du journal de l'application (une ligne en cours
/// d'écriture, sans fin de ligne, est laissée pour la lecture suivante).
fn app_log_lines(dirs: &Path) -> Vec<Value> {
    let logs = dirs.join("data").join("logs");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&logs).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let complete = match text.rfind('\n') {
            Some(end) => &text[..=end],
            None => "",
        };
        out.extend(
            complete
                .lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap()),
        );
    }
    out
}

/// Attend une ligne du journal qui vérifie `pred` (au plus `max`).
async fn wait_log(dirs: &Path, what: &str, max: Duration, pred: impl Fn(&Value) -> bool) {
    let deadline = Instant::now() + max;
    while !app_log_lines(dirs).iter().any(&pred) {
        assert!(
            Instant::now() < deadline,
            "journal : {what} absent après {max:?}"
        );
        pause(100).await;
    }
}

/// Change la langue de l'interface, puis attend que Rust l'ait reçue
/// (`ui_set_lang`, journal) : les boîtes natives suivent.
async fn set_lang(client: &Client, dirs: &Path, lang: DialogLang) {
    js(
        client,
        &format!(
            "const s = document.querySelector('#pref-lang'); s.value = '{}'; \
             s.dispatchEvent(new Event('change')); return true;",
            lang.code()
        ),
    )
    .await;
    let code = lang.code();
    wait_log(dirs, &format!("ui_set_lang {code}"), LONG, |l| {
        l["op"] == "ui_set_lang" && l["lang"] == code
    })
    .await;
}

use collabview_app::pilot_host::{self, DialogLang};

/// Runtime d'un notebook ouvert ailleurs : `discovered` (hors préfixe de
/// cette installation).
const DISCOVERED: &str = "notebook-ouvert-ailleurs-e2e";

/// Attend que le runtime `id` soit affiché avec son état vu par le
/// pilotage (réconciliation faite) et son bouton d'arrêt.
async fn wait_runtime_stop_button(client: &Client, id: &str) {
    goto_screen(client, "runtimes", "runtimes").await;
    wait_js(
        client,
        &format!(
            "if (document.querySelector('.verifying') !== null) return false; \
             const li = document.querySelector('[data-runtime=\"{id}\"]'); \
             return li !== null && li.querySelector('[data-action=\"runtimes.stop\"]') !== null;"
        ),
        LONG,
    )
    .await;
}

/// EXF-UI-005, partie du jalon 3 (critère découpé le 2026-12-12) : arrêter
/// un runtime `discovered` ouvre la vraie boîte native de confirmation, qui
/// contient l'identifiant du runtime et la conséquence (notebook peut-être
/// ouvert ailleurs) ; « Annuler » → aucune commande envoyée à Colab, le
/// runtime reste actif. Suppression de projet et des données : jalon 4.
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_ui_005_e2e_stopping_a_discovered_names_it_and_its_consequence_cancel_sends_nothing() {
    run_world_with(
        true,
        |w| {
            w.with_app_runtimes(&[]);
            w.colab.add_runtime(DISCOVERED);
        },
        async |client, dirs, w| {
            wait_runtime_stop_button(client, DISCOVERED).await;
            let origin = js(
                client,
                &format!(
                    "return [...document.querySelectorAll('[data-runtime=\"{DISCOVERED}\"] dd')].map((d) => d.textContent);"
                ),
            )
            .await;
            assert!(
                origin.as_array().unwrap().contains(&json!(tr(
                    DialogLang::Fr,
                    "runtime.origin.discovered",
                    &[]
                ))),
                "{origin}"
            );
            let before = w.colab.requests().len();
            js(
                client,
                &format!(
                    "document.querySelector('[data-runtime=\"{DISCOVERED}\"] [data-action=\"runtimes.stop\"]').click(); return true;"
                ),
            )
            .await;
            let fr = DialogLang::Fr;
            let title = tr(fr, "confirm.title", &[]);
            let message = tr(
                fr,
                "confirm.runtime_stop_discovered",
                &[("runtime_id", DISCOVERED)],
            );
            // Critère, indépendamment du catalogue : l'identifiant et la
            // conséquence (notebook peut-être ouvert ailleurs).
            assert!(
                message.contains(DISCOVERED) && message.contains("notebook ouvert ailleurs"),
                "{message}"
            );
            expect_dialog(
                &title,
                &message,
                &[tr(fr, "confirm.accept", &[]), tr(fr, "confirm.refuse", &[])],
            )
            .await;
            native(
                NativeOp::Click(&title, &tr(fr, "confirm.refuse", &[])),
                DIALOG_WAIT,
            )
            .await;
            // Fin de la commande : refus rendu à l'interface.
            wait_log(dirs, "runtime_stop refusé (NOT_CONFIRMED)", LONG, |l| {
                l["op"] == "runtime_stop" && l["error_code"] == "NOT_CONFIRMED"
            })
            .await;
            native(NativeOp::Absent(&title), DIALOG_WAIT).await;
            let sent: Vec<Route> = w.colab.requests()[before..]
                .iter()
                .map(|r| r.route)
                .filter(|r| *r != Route::ListRuntimes)
                .collect();
            assert_eq!(
                sent,
                Vec::<Route>::new(),
                "commande envoyée malgré l'annulation"
            );
            assert!(w.colab.has_runtime(DISCOVERED));
        },
    );
}

impl World {
    /// Connecté, installation connue, et ce runtime de cette installation
    /// actif chez le faux Colab, avec ce type.
    fn with_app_runtime_of(&self, id: &str, variant: &str, accelerator: &str, shape: &str) {
        self.with_app_runtimes(&[]);
        self.colab.add_runtime_of(id, variant, accelerator, shape);
    }
}

/// Boutons de la boîte de fermeture, dans l'ordre affiché.
fn exit_buttons(lang: DialogLang) -> Vec<String> {
    ["exit.stop", "exit.leave", "exit.cancel"]
        .iter()
        .map(|k| tr(lang, k, &[]))
        .collect()
}

/// Nombre de lignes du journal qui vérifient `pred`.
fn log_count(dirs: &Path, pred: impl Fn(&Value) -> bool) -> usize {
    app_log_lines(dirs).iter().filter(|l| pred(l)).count()
}

fn exit_cancelled(l: &Value) -> bool {
    l["op"] == "app_exit" && l["msg"] == "fermeture annulée par l'utilisateur"
}

/// Attend la `n`-ième annulation de la fermeture (fin du choix, la
/// fenêtre reste ouverte).
async fn wait_exit_cancelled(dirs: &Path, n: usize) {
    let deadline = Instant::now() + LONG;
    while log_count(dirs, exit_cancelled) < n {
        assert!(
            Instant::now() < deadline,
            "annulation n° {n} de la fermeture absente du journal"
        );
        pause(100).await;
    }
}

/// ENF-CNC-002 : fermeture de la fenêtre (croix, `WM_CLOSE`) avec un
/// runtime `app` actif → la vraie boîte native de choix s'ouvre (arrêter,
/// laisser tourner, annuler), dans la langue de l'interface (fr puis en).
/// Aucun choix par défaut silencieux : tant qu'elle est ouverte, rien n'est
/// arrêté ni fermé ; fermée sans choix (croix de la boîte) → fermeture
/// annulée ; « Annuler » → fermeture annulée ; « Stop the runtimes » →
/// `delete` du runtime, puis l'application se termine.
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn enf_cnc_002_e2e_close_with_active_runtime_asks_and_never_chooses_silently() {
    let id = app_runtime('e');
    let ids = vec![id.clone()];
    run_world_until(
        true,
        AppEnd::AppExited,
        |w| w.with_app_runtimes(&ids),
        async |client, dirs, w| {
            wait_app_runtimes(client, 1).await;
            let fr = DialogLang::Fr;
            let title = tr(fr, "exit.title", &[]);
            let question = tr(fr, "exit.question", &[("count", "1")]);
            // 1. Croix de la fenêtre → choix affiché.
            native(NativeOp::Close(MAIN_TITLE), DIALOG_WAIT).await;
            expect_dialog(&title, &question, &exit_buttons(fr)).await;
            // Aucun choix par défaut : observée ouverte 3 s (absence
            // d'action, seule une durée la montre), rien n'est arrêté ni
            // fermé, la boîte est toujours là.
            pause(3000).await;
            expect_dialog(&title, &question, &exit_buttons(fr)).await;
            assert!(w.colab.requests_for(Route::DeleteRuntime).is_empty());
            assert_eq!(log_count(dirs, exit_cancelled), 0);
            // 2. Boîte fermée sans choix → fermeture annulée.
            native(NativeOp::Dismiss(&title), DIALOG_WAIT).await;
            wait_exit_cancelled(dirs, 1).await;
            wait_app_runtimes(client, 1).await;
            // 3. « Annuler » → fermeture annulée.
            native(NativeOp::Close(MAIN_TITLE), DIALOG_WAIT).await;
            expect_dialog(&title, &question, &exit_buttons(fr)).await;
            native(
                NativeOp::Click(&title, &tr(fr, "exit.cancel", &[])),
                DIALOG_WAIT,
            )
            .await;
            wait_exit_cancelled(dirs, 2).await;
            wait_app_runtimes(client, 1).await;
            assert!(w.colab.requests_for(Route::DeleteRuntime).is_empty());
            // 4. Interface en anglais : la boîte suit ; « arrêter » → delete,
            // puis fin de l'application (vérifiée par le banc de test).
            let en = DialogLang::En;
            set_lang(client, dirs, en).await;
            native(NativeOp::Close(MAIN_TITLE), DIALOG_WAIT).await;
            let title_en = tr(en, "exit.title", &[]);
            expect_dialog(
                &title_en,
                &tr(en, "exit.question", &[("count", "1")]),
                &exit_buttons(en),
            )
            .await;
            native(
                NativeOp::Click(&title_en, &tr(en, "exit.stop", &[])),
                DIALOG_WAIT,
            )
            .await;
            native(NativeOp::Gone, LONG).await;
            let deletes = w.colab.requests_for(Route::DeleteRuntime);
            assert_eq!(deletes.len(), 1, "un delete attendu");
            assert!(deletes[0].path.ends_with(&id), "{}", deletes[0].path);
            assert!(!w.colab.has_runtime(&id));
        },
    );
}

/// EXF-RTM-030 : fermeture avec un runtime `app` actif (T4, 1,24 CU/h par
/// défaut) → choix ; « Les laisser tourner » → vraie boîte native du rappel
/// du coût horaire estimé ; « OK » → l'application se termine, le runtime
/// reste actif chez Colab (aucun `delete`).
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_rtm_030_e2e_leave_running_shows_the_hourly_cost_reminder() {
    let id = app_runtime('f');
    run_world_until(
        true,
        AppEnd::AppExited,
        |w| w.with_app_runtime_of(&id, "VARIANT_GPU", "T4", "SHAPE_STANDARD"),
        async |client, _dirs, w| {
            wait_app_runtimes(client, 1).await;
            let fr = DialogLang::Fr;
            let title = tr(fr, "exit.title", &[]);
            native(NativeOp::Close(MAIN_TITLE), DIALOG_WAIT).await;
            expect_dialog(
                &title,
                &tr(fr, "exit.question", &[("count", "1")]),
                &exit_buttons(fr),
            )
            .await;
            native(
                NativeOp::Click(&title, &tr(fr, "exit.leave", &[])),
                DIALOG_WAIT,
            )
            .await;
            // Taux par défaut de T4 (`[rates]` de la configuration par
            // défaut), aucun runtime au coût inconnu.
            let rate = config::load(&w.config, Vec::new()).unwrap().config.rates["T4"];
            expect_dialog(
                &title,
                &tr(
                    fr,
                    "exit.leave_reminder",
                    &[("cu_per_hour", &format!("{rate:.2}")), ("unknown", "")],
                ),
                &[tr(fr, "exit.ok", &[])],
            )
            .await;
            native(
                NativeOp::Click(&title, &tr(fr, "exit.ok", &[])),
                DIALOG_WAIT,
            )
            .await;
            native(NativeOp::Gone, LONG).await;
            assert!(w.colab.requests_for(Route::DeleteRuntime).is_empty());
            assert!(w.colab.has_runtime(&id));
        },
    );
}

/// Choisit le type `key` (`variant|accelerator|shape`) sur l'écran GPU et
/// clique « créer ».
async fn create_from_gpu(client: &Client, key: &str) {
    goto_screen(client, "gpu", "gpu").await;
    wait_js(
        client,
        &format!(
            "const i = document.querySelector('input[name=\"runtime-spec\"][data-key=\"{key}\"]'); \
             if (i === null || i.disabled) return false; i.click(); return i.checked;"
        ),
        LONG,
    )
    .await;
    js(
        client,
        "document.querySelector('[data-screen=\"gpu\"] [data-action=\"gpu.create\"]').click(); return true;",
    )
    .await;
}

/// Attend l'annonce du résultat de la création sur l'écran GPU, et la rend.
async fn wait_gpu_status(client: &Client, expected: &str) {
    wait_js(
        client,
        &format!(
            "const p = document.querySelector('[data-screen=\"gpu\"] .form-status p'); \
             return p !== null && p.textContent === {};",
            json!(expected)
        ),
        LONG,
    )
    .await;
}

/// EXF-RTM-006 : un runtime T4 d'origine `app` prêt ; créer un T4 depuis
/// l'écran GPU → vraie boîte native `confirm.runtime_reuse` qui le nomme ;
/// acceptée → aucun `create`, ce runtime est rendu ; refusée → création ;
/// créer un CPU standard alors qu'un runtime `discovered` de ce type existe
/// (et que le seul runtime `app` est d'un autre type) → aucune proposition,
/// création directe. Limite de runtimes simultanés portée à 3 (EXF-RTM-007
/// n'est pas l'objet du test).
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_rtm_006_e2e_reuse_proposed_accepted_reuses_refused_creates_never_for_discovered_or_other_type()
 {
    let t4 = app_runtime('g');
    run_world_with(
        true,
        |w| {
            w.with_app_runtime_of(&t4, "VARIANT_GPU", "T4", "SHAPE_STANDARD");
            w.colab.add_runtime(DISCOVERED);
            let text = std::fs::read_to_string(&w.config).unwrap();
            let edited = text.replace("max_app_runtimes = 1\n", "max_app_runtimes = 3\n");
            assert_ne!(text, edited, "max_app_runtimes absent de la configuration");
            std::fs::write(&w.config, edited).unwrap();
        },
        async |client, _dirs, w| {
            wait_app_runtimes(client, 1).await;
            let fr = DialogLang::Fr;
            let title = tr(fr, "confirm.title", &[]);
            let buttons = [tr(fr, "confirm.accept", &[]), tr(fr, "confirm.refuse", &[])];
            let proposal = tr(
                fr,
                "confirm.runtime_reuse",
                &[
                    ("runtime_id", t4.as_str()),
                    ("variant", "VARIANT_GPU"),
                    ("accelerator", "T4"),
                    ("shape", "SHAPE_STANDARD"),
                ],
            );
            // Acceptée : ce runtime est rendu, aucun `create`.
            create_from_gpu(client, "VARIANT_GPU|T4|SHAPE_STANDARD").await;
            expect_dialog(&title, &proposal, &buttons).await;
            native(NativeOp::Click(&title, &buttons[0]), DIALOG_WAIT).await;
            wait_gpu_status(client, &tr(fr, "gpu.created", &[("id", t4.as_str())])).await;
            assert!(w.colab.requests_for(Route::CreateRuntime).is_empty());
            // Refusée : création normale (un `create`).
            create_from_gpu(client, "VARIANT_GPU|T4|SHAPE_STANDARD").await;
            expect_dialog(&title, &proposal, &buttons).await;
            native(NativeOp::Click(&title, &buttons[1]), DIALOG_WAIT).await;
            let created = wait_js(
                client,
                "const p = document.querySelector('[data-screen=\"gpu\"] .form-status p'); \
                 return p === null ? false : p.textContent;",
                LONG,
            )
            .await;
            let creates = w.colab.requests_for(Route::CreateRuntime);
            assert_eq!(
                creates.len(),
                1,
                "un create attendu après le refus ; {created}"
            );
            let new_id = creates[0].param("runtimeId").unwrap_or_default().to_owned();
            assert!(
                new_id.starts_with(&format!("cv-{INSTALLATION}-")),
                "{new_id}"
            );
            assert_ne!(new_id, t4);
            assert_eq!(
                created,
                json!(tr(fr, "gpu.created", &[("id", new_id.as_str())]))
            );
            // Même type qu'un `discovered`, autre type que le runtime `app` :
            // aucune proposition, création directe (aucune boîte).
            create_from_gpu(client, "VARIANT_CPU|NONE|SHAPE_STANDARD").await;
            let deadline = Instant::now() + LONG;
            while w.colab.requests_for(Route::CreateRuntime).len() < 2 {
                assert!(Instant::now() < deadline, "aucune création du CPU standard");
                pause(50).await;
            }
            native(NativeOp::Absent(&title), DIALOG_WAIT).await;
        },
    );
}

/// Retard de la première réconciliation (« faux Colab lent »).
const RECONCILE_DELAY: Duration = Duration::from_secs(15);

fn first_reconcile(l: &Value) -> bool {
    l["op"] == "reconcile" && l["msg"] == "première réconciliation faite"
}

/// Textes des `dd` du runtime `id` à l'écran Runtimes, ou `false` s'il
/// n'est pas affiché.
fn runtime_dd(id: &str) -> String {
    format!(
        "const li = document.querySelector('[data-runtime=\"{id}\"]'); \
         return li === null ? false : [...li.querySelectorAll('dd')].map((d) => d.textContent);"
    )
}

/// EXF-RTM-021 : la base garde un runtime `app` `ready` (premier lancement,
/// puis arrêt brutal) ; il est supprimé hors de l'application ; au
/// lancement suivant, la première réconciliation est lente (faux Colab :
/// premier `runtimes.list` retardé de 15 s). Pendant ce temps, l'écran
/// Runtimes affiche « vérification en cours » et n'affiche pas l'état relu
/// en base (« prêt ») ; après la réconciliation, le bandeau disparaît et le
/// runtime, perdu, n'est plus montré actif.
///
/// Ordre des deux lectures (réconciliation, première lecture de
/// l'interface) : la réconciliation est lancée au `setup`, avant la
/// création de la fenêtre ; le test ne le suppose pas, il le vérifie par
/// des signaux réels : le `runtimes.list` retardé est reçu par le faux
/// Colab, l'écran est rendu avec « vérification en cours » alors que le
/// journal n'a pas encore « première réconciliation faite », et cette
/// ligne suit la réponse retardée (durée ≥ 15 s) dans le journal.
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_rtm_021_e2e_slow_first_reconciliation_shows_verifying_and_hides_stored_state() {
    let id = app_runtime('h');
    let ids = vec![id.clone()];
    run_world_until(
        true,
        AppEnd::ClosedByTest,
        |w| w.with_app_runtimes(&ids),
        async |first, dirs, w| {
            let fr = DialogLang::Fr;
            let ready = json!(tr(fr, "runtime.state.ready", &[]));
            // Premier lancement : runtime reclassé `app`, `ready` en base.
            wait_app_runtimes(first, 1).await;
            let dd = wait_js(first, &runtime_dd(&id), LONG).await;
            assert!(dd.as_array().unwrap().contains(&ready), "{dd}");
            first.quit().await.expect("fin du premier lancement");
            native(NativeOp::Gone, LONG).await;
            // Supprimé hors de l'application ; Colab lent au lancement suivant.
            w.colab.remove_runtime(&id);
            let lists_before = w.colab.requests_for(Route::ListRuntimes).len();
            let reconciled_before = log_count(dirs, first_reconcile);
            w.colab
                .inject(Route::ListRuntimes, Fault::Delay(RECONCILE_DELAY), 1);
            let client = launch(dirs, w).await;
            // Signal : le `runtimes.list` retardé est reçu.
            let deadline = Instant::now() + LONG;
            while w.colab.requests_for(Route::ListRuntimes).len() <= lists_before {
                assert!(
                    Instant::now() < deadline,
                    "aucun runtimes.list au second lancement"
                );
                pause(50).await;
            }
            goto_screen(&client, "runtimes", "runtimes").await;
            let shown = wait_js(
                &client,
                &format!(
                    "if (document.querySelector('[data-screen=\"runtimes\"] .verifying') === null) return false; \
                     {}",
                    runtime_dd(&id)
                ),
                RECONCILE_DELAY,
            )
            .await;
            assert_eq!(
                log_count(dirs, first_reconcile),
                reconciled_before,
                "réconciliation déjà faite : le runtimes.list retardé n'était pas le sien"
            );
            let verifying = js(
                &client,
                "return document.querySelector('[data-screen=\"runtimes\"] .verifying').textContent;",
            )
            .await;
            assert_eq!(verifying, json!(tr(fr, "runtimes.verifying", &[])));
            // État relu en base non affiché comme actuel.
            assert!(!shown.as_array().unwrap().contains(&ready), "{shown}");
            let state_label = js(
                &client,
                &format!(
                    "return [...document.querySelectorAll('[data-runtime=\"{id}\"] dt')].map((d) => d.textContent);"
                ),
            )
            .await;
            assert!(
                !state_label
                    .as_array()
                    .unwrap()
                    .contains(&json!(tr(fr, "runtimes.state", &[]))),
                "{state_label}"
            );
            // Réconciliation faite : bandeau retiré, le runtime perdu n'est
            // plus montré actif.
            wait_js(
                &client,
                &format!(
                    "return document.querySelector('[data-screen=\"runtimes\"] .runtime-list, [data-screen=\"runtimes\"] .empty-state') !== null \
                     && document.querySelector('[data-screen=\"runtimes\"] .verifying') === null \
                     && document.querySelector('[data-runtime=\"{id}\"]') === null;"
                ),
                RECONCILE_DELAY + LONG,
            )
            .await;
            // Le journal confirme l'ordre : la réconciliation a suivi la
            // réponse retardée.
            let lines = app_log_lines(dirs);
            let done = lines
                .iter()
                .rposition(first_reconcile)
                .expect("première réconciliation absente du journal");
            let slow = lines[..done].iter().rposition(|l| {
                l["op"] == "list_runtimes"
                    && l["duration_ms"]
                        .as_u64()
                        .is_some_and(|d| d >= RECONCILE_DELAY.as_millis() as u64)
            });
            assert!(
                slow.is_some(),
                "aucune réponse retardée avant la réconciliation"
            );
            client.close().await.expect("fermeture de la session");
        },
    );
}

// --- Jalon 4 : projets et prompts ---

/// Crée un projet par le formulaire, puis un prompt `code` par l'éditeur ;
/// rend `(projet, prompt)`.
async fn create_project_and_prompt(client: &Client) -> (String, String) {
    goto_screen(client, "projects", "projects").await;
    wait_js(
        client,
        "const n = document.querySelector('#project-new-name'); \
         if (n === null || document.querySelector('[data-screen=projects] [aria-busy=true]') !== null) return false; \
         n.value = 'Projet e2e'; \
         document.querySelector('[data-action=\"project.create\"]').click(); return true;",
        LONG,
    )
    .await;
    let project = wait_js(
        client,
        "const s = location.hash.split('/'); \n         return s.length === 3 && s[1] === 'projects' && s[2].length === 26 ? s[2] : false;",
        LONG,
    )
    .await;
    let project = project.as_str().expect("identifiant du projet").to_owned();
    goto_screen(client, &format!("prompt/{project}/new"), "prompt").await;
    js(
        client,
        "document.querySelector('#prompt-title').value = 'maillage'; \
         document.querySelector('#prompt-body').value = 'print(1)'; \
         document.querySelector('[data-action=\"prompt.save\"]').click(); return true;",
    )
    .await;
    let prompt = wait_js(
        client,
        "const s = location.hash.split('/'); \n         return s.length === 4 && s[1] === 'prompt' && s[3].length === 26 ? s[3] : false;",
        LONG,
    )
    .await;
    (
        project,
        prompt.as_str().expect("identifiant du prompt").to_owned(),
    )
}

/// EXF-PRJ-003 : projet sans dossier de sortie → sur la fiche du projet, le
/// bouton « Lancer » de son prompt est désactivé et la raison (dossier de
/// sortie manquant) est affichée et reliée au bouton (`aria-describedby`).
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_prj_003_e2e_project_without_output_dir_launch_disabled_with_reason() {
    run_world(
        |_| {},
        async |client, _dirs, _w| {
            let (project, prompt) = create_project_and_prompt(client).await;
            goto_screen(client, &format!("projects/{project}"), "projects").await;
            let found = wait_js(
                client,
                &format!(
                    "const li = document.querySelector('[data-prompt=\"{prompt}\"]'); \
                     if (li === null) return false; \
                     const b = li.querySelector('[data-action=\"prompt.launch\"]'); \
                     const r = document.getElementById(b.getAttribute('aria-describedby')); \
                     return [b.disabled, r.textContent, \
                             [...r.querySelectorAll('li')].map((x) => x.dataset.code)];"
                ),
                LONG,
            )
            .await;
            assert_eq!(found[0], json!(true), "« Lancer » actif : {found}");
            let reasons = found[1].as_str().unwrap();
            assert!(
                reasons.contains("pas de dossier de sortie"),
                "raison absente : {reasons}"
            );
            assert_eq!(
                found[2],
                json!(["OUTPUT_DIR_MISSING", "RUNS_NOT_AVAILABLE"])
            );
        },
    );
}

/// EXF-UI-010, preuve refaite dans l'éditeur de prompt (jalon 4) :
/// Ctrl+Alt+Maj+S tapé dans le corps du prompt → aucun arrêt ; la même
/// combinaison hors champ → arrêt d'urgence.
#[test]
#[ignore = "e2e : tauri-driver, msedgedriver et binaire de test requis"]
fn exf_ui_010_e2e_shortcut_inactive_in_the_prompt_editor() {
    let ids = vec![app_runtime('e')];
    run_world_with(
        true,
        |w| w.with_app_runtimes(&ids),
        async |client, _dirs, w| {
            wait_app_runtimes(client, 1).await;
            let (_project, _prompt) = create_project_and_prompt(client).await;
            wait_js(
                client,
                "const b = document.querySelector('#prompt-body'); \
                 if (b === null) return false; b.focus(); \
                 return document.activeElement === b;",
                LONG,
            )
            .await;
            press_emergency_shortcut(client).await;
            pause(2000).await;
            assert!(
                w.colab.requests_for(Route::DeleteRuntime).is_empty(),
                "arrêt depuis l'éditeur de prompt"
            );
            js(
                client,
                "document.activeElement.blur(); return document.activeElement === document.body;",
            )
            .await;
            press_emergency_shortcut(client).await;
            let started = Instant::now();
            while w.colab.requests_for(Route::DeleteRuntime).is_empty() {
                assert!(started.elapsed() < LONG, "aucun arrêt hors champ");
                pause(50).await;
            }
        },
    );
}
