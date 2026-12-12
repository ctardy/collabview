//! Banc de démarrage et de mesures du squelette (11 §1, ENF-PERF-001,
//! ENF-PERF-011), sur l'artefact « release instrumenté » (ENF-TST-010),
//! le faux Colab avec 100 ms de latence simulée et le faux OAuth
//! (`collabview-testkit`, dans le processus du banc, 127.0.0.1), coffre de
//! test et dossiers temporaires. Jamais le vrai Google, le vrai Colab ni
//! `%APPDATA%\collabview`.
//!
//! Par lancement (5, médiane retenue) :
//! - jalons de démarrage (ENF-PERF-001) : heure de création du processus
//!   (Windows, `Win32_Process.CreationDate`), début de navigation de la
//!   page (`performance.timeOrigin`), puis les marques posées par
//!   l'interface après peinture (`ui/src/perf.ts`) : premier écran
//!   interactif avec les données locales, puis données distantes
//!   affichées. Le journal de l'application donne en plus `startup_ms`
//!   (entrée de `run` → page chargée) ;
//! - aller-retour IPC (ENF-PERF-004, hors écriture de sortie soutenue,
//!   qui arrive au jalon 5) : `performance.now()` autour de `invoke` dans la
//!   webview, commandes locales et commandes vers le faux Colab ;
//! - repos de 60 s, puis mémoire (ENF-PERF-002, au repos après 60 s et non
//!   après 1 h) : ensemble de travail et octets privés du processus
//!   principal et de ses descendants (processus WebView2) ; appels
//!   `runtimes.list` reçus par le faux Colab pendant le repos (ENF-PERF-010).
//!
//! Chaque lancement est imprimé en une ligne JSON (`"perf_run"`), le
//! résumé aussi (`"perf_summary"`) ; avec `PERF_OUT=<fichier>`, les mêmes
//! lignes y sont ajoutées. Le banc échoue si une médiane dépasse son budget
//! de plus de 10 % (11 §1), si une marque n'arrive pas en 30 s, ou si les
//! horloges sont incohérentes (marque antérieure à la création du
//! processus).
//!
//! Exécution (ignoré par défaut : pilotes externes nécessaires), mêmes
//! variables que `tests/e2e.rs` (`E2E_COLLABVIEW_APP`, `E2E_TAURI_DRIVER`,
//! `E2E_MSEDGEDRIVER`) :
//! `cargo test --locked -p collabview-app --test startup_perf -- --ignored --nocapture --test-threads=1`
//!
//! Le client WebDriver et le pilote reprennent ceux de `tests/e2e.rs`
//! (sous-ensemble) : un fichier de test d'intégration ne peut pas importer
//! un autre ; à factoriser dans un module commun quand `e2e.rs` sera
//! stabilisé.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::io::Write as _;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use collabview_engine::config::{self, ConfigEdit};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{FakeColab, Route};
use collabview_testkit::oauth::{FAKE_CLIENT_ID, FAKE_CLIENT_SECRET, FakeOAuth};
use serde_json::{Value, json};

/// Lancements (11 §1).
const RUNS: usize = 5;
/// Latence simulée du faux Colab (11 §1).
const COLAB_LATENCY: Duration = Duration::from_millis(100);
/// Repos avant la mesure de mémoire et le comptage des appels.
const REST: Duration = Duration::from_secs(60);
/// Délai d'arrivée des marques de démarrage.
const MARKS_TIMEOUT: Duration = Duration::from_secs(30);
/// Budgets de 11 §2 (ms) et tolérance de 11 §1.
const LOCAL_BUDGET_MS: f64 = 2000.0;
const REMOTE_BUDGET_MS: f64 = 4000.0;
const IPC_P95_BUDGET_MS: f64 = 50.0;
const TOLERANCE: f64 = 1.10;
/// Commandes locales (sans appel réseau) soumises au budget d'ENF-PERF-004.
const LOCAL_IPC: [&str; 5] = [
    "notice_list",
    "settings_get",
    "auth_status",
    "project_list",
    "data_status",
];

// Ports distincts de ceux des e2e (47 444, 47 445).
const DRIVER_PORT: u16 = 47_454;
const NATIVE_PORT: u16 = 47_455;
const PORTS: [u16; 2] = [DRIVER_PORT, NATIVE_PORT];
const SESSION_TIMEOUT: Duration = Duration::from_secs(150);
const REFRESH_TOKEN: &str = "1//perf-refresh-token-0001";

// ------------------------------------------------------------ WebDriver

/// Client WebDriver W3C minimal (sous-ensemble de `tests/e2e.rs`).
struct Client {
    http: reqwest::Client,
    base: String,
    session: String,
}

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
async fn send(req: reqwest::RequestBuilder) -> Result<Value, String> {
    let resp = req
        .header("content-type", "application/json; charset=utf-8")
        .send()
        .await
        .map_err(|e| format!("requête WebDriver : {}", causes(&e)))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("lecture de la réponse WebDriver : {}", causes(&e)))?;
    let body: Value = serde_json::from_str(&text)
        .map_err(|e| format!("réponse WebDriver non JSON ({status}) : {e} : {text}"))?;
    let value = body
        .get("value")
        .cloned()
        .ok_or_else(|| format!("réponse WebDriver sans `value` ({status}) : {text}"))?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        let message = value["message"].as_str().unwrap_or_default();
        return Err(format!("{error} ({status}) : {message}"));
    }
    if !status.is_success() {
        return Err(format!("statut WebDriver {status} : {text}"));
    }
    Ok(value)
}

impl Client {
    async fn new_session(caps: Value) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap();
        let base = format!("http://127.0.0.1:{DRIVER_PORT}");
        let value = send(
            http.post(format!("{base}/session"))
                .timeout(SESSION_TIMEOUT)
                .body(json!({"capabilities": {"alwaysMatch": caps}}).to_string()),
        )
        .await
        .expect("session WebDriver");
        let session = value["sessionId"]
            .as_str()
            .unwrap_or_else(|| panic!("réponse de session sans sessionId : {value}"))
            .to_owned();
        Self {
            http,
            base,
            session,
        }
    }

    /// Script (`POST /execute/sync`) ; une promesse rendue est attendue.
    async fn js(&self, script: &str) -> Value {
        let url = format!("{}/session/{}/execute/sync", self.base, self.session);
        send(
            self.http
                .post(url)
                .body(json!({"script": script, "args": []}).to_string()),
        )
        .await
        .unwrap_or_else(|e| panic!("{script} : {e}"))
    }

    async fn close(self) {
        let url = format!("{}/session/{}", self.base, self.session);
        send(self.http.delete(url))
            .await
            .expect("fermeture de la session");
    }
}

// --------------------------------------------------------------- pilote

fn required_file(var: &str) -> PathBuf {
    let value = std::env::var_os(var)
        .unwrap_or_else(|| panic!("variable {var} absente : banc impossible (voir l'en-tête)"));
    let path = PathBuf::from(value);
    assert!(
        path.is_file(),
        "{var} = {} : fichier absent",
        path.display()
    );
    path
}

fn port_free(port: u16) -> bool {
    let timeout = Duration::from_millis(300);
    ["127.0.0.1", "::1"].into_iter().all(|host| {
        let addr = std::net::SocketAddr::new(host.parse().unwrap(), port);
        TcpStream::connect_timeout(&addr, timeout).is_err()
    })
}

fn wait_ports_free(when: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let busy: Vec<u16> = PORTS.into_iter().filter(|p| !port_free(*p)).collect();
        if busy.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{when} : ports {busy:?} encore tenus"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `tauri-driver` et son enfant `msedgedriver`, arrêtés ensemble
/// (`taskkill /T /F`) ; sortie imprimée si le banc échoue.
struct Driver {
    child: Child,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

impl Driver {
    fn start() -> Self {
        let tauri_driver = required_file("E2E_TAURI_DRIVER");
        let msedgedriver = required_file("E2E_MSEDGEDRIVER");
        wait_ports_free("début du lancement");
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
        let driver = Self {
            child,
            log,
            _dir: dir,
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        while TcpStream::connect(("127.0.0.1", DRIVER_PORT)).is_err() {
            assert!(Instant::now() < deadline, "tauri-driver n'écoute pas");
            std::thread::sleep(Duration::from_millis(100));
        }
        driver
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let failed = std::thread::panicking();
        let pid = self.child.id().to_string();
        let killed = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .output();
        let waited = self.child.wait();
        if failed {
            // Un échec est déjà en cours : diagnostic seulement, pas de
            // seconde panique.
            eprintln!("arrêt du pilote : {killed:?} ; attente : {waited:?}");
            match std::fs::read(&self.log) {
                Ok(b) => eprintln!("----- pilote -----\n{}", String::from_utf8_lossy(&b)),
                Err(e) => eprintln!("journal du pilote illisible : {e}"),
            }
            return;
        }
        killed.expect("taskkill");
        waited.expect("attente de tauri-driver");
        wait_ports_free("fin du lancement");
    }
}

// ------------------------------------------------------- mesures Windows

/// Sortie de PowerShell (Windows PowerShell 5.1), échec explicite sinon.
fn powershell(script: &str) -> String {
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env_remove("PSModulePath")
        .output()
        .expect("lancement de PowerShell");
    assert!(
        out.status.success(),
        "PowerShell : {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("sortie de PowerShell en UTF-8")
}

/// PID et heure de création (ms Unix) du seul processus de l'application.
fn app_process(app: &Path) -> (u32, i64) {
    let name = app.file_name().unwrap().to_string_lossy().into_owned();
    let script = format!(
        "$p = @(Get-CimInstance Win32_Process -Filter \"Name='{name}'\"); \
         if ($p.Count -ne 1) {{ throw \"processus {name} : $($p.Count)\" }}; \
         \"$($p[0].ProcessId) $(([DateTimeOffset]$p[0].CreationDate).ToUnixTimeMilliseconds())\""
    );
    let text = powershell(&script);
    let mut parts = text.split_whitespace();
    let pid = parts.next().unwrap().parse().unwrap();
    let created = parts.next().unwrap().parse().unwrap();
    (pid, created)
}

/// Mémoire du processus `pid` et de ses descendants (processus WebView2).
fn memory(pid: u32) -> Value {
    let script = format!(
        "$all = @(Get-CimInstance Win32_Process); $ids = @({pid}); $i = 0; \
         while ($i -lt $ids.Count) {{ foreach ($c in $all) {{ if ($c.ParentProcessId -eq $ids[$i] -and $ids -notcontains $c.ProcessId) {{ $ids += $c.ProcessId }} }}; $i++ }}; \
         $tree = @($all | Where-Object {{ $ids -contains $_.ProcessId }}); \
         $main = @($tree | Where-Object {{ $_.ProcessId -eq {pid} }}); \
         if ($main.Count -ne 1) {{ throw 'processus principal absent' }}; \
         $udf = @($tree | Where-Object {{ $_.Name -eq 'msedgewebview2.exe' -and $_.CommandLine -notmatch '--type=' }} | ForEach-Object {{ if ($_.CommandLine -match '--user-data-dir=\"?([^\" ]+)') {{ $Matches[1] }} }}); \
         [pscustomobject]@{{ main_ws = [int64]$main[0].WorkingSetSize; main_private = [int64]$main[0].PrivatePageCount; \
           tree_ws = [int64]($tree | Measure-Object WorkingSetSize -Sum).Sum; tree_private = [int64]($tree | Measure-Object PrivatePageCount -Sum).Sum; \
           processes = $tree.Count; webview_user_data = $udf }} | ConvertTo-Json -Compress"
    );
    serde_json::from_str(powershell(&script).trim()).expect("mémoire en JSON")
}

// ------------------------------------------------------------- doublures

/// Client configuré et jeton au coffre de test : état `connected` dès le
/// démarrage, comme un utilisateur qui relance l'application.
fn connected(dirs: &Path, oauth: &FakeOAuth) -> PathBuf {
    let cfg = dirs.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    let config_file = cfg.join("config.toml");
    std::fs::write(&config_file, config::DEFAULT_CONFIG_TOML).unwrap();
    config::save_edits(
        &config_file,
        &[ConfigEdit::ClientId(FAKE_CLIENT_ID.to_owned())],
        Vec::new(),
    )
    .unwrap();
    let vault = dirs.join("coffre.txt");
    std::fs::write(
        &vault,
        format!(
            "{}\t{FAKE_CLIENT_SECRET}\n{}\t{REFRESH_TOKEN}\n",
            collabview_auth::CLIENT_SECRET_KEY,
            collabview_auth::REFRESH_TOKEN_KEY
        ),
    )
    .unwrap();
    oauth.register_refresh_token(REFRESH_TOKEN, collabview_auth::SCOPE_COLAB);
    vault
}

/// Heure `ts` du journal (`AAAA-MM-JJTHH:MM:SS.mmmZ`) : (date, ms du jour).
fn log_time(v: &Value) -> (String, u64) {
    let ts = v["ts"]
        .as_str()
        .unwrap_or_else(|| panic!("ts absent : {v}"));
    let (date, rest) = ts
        .split_once('T')
        .unwrap_or_else(|| panic!("ts illisible : {ts}"));
    let rest = rest
        .strip_suffix('Z')
        .unwrap_or_else(|| panic!("ts non UTC : {ts}"));
    let (hms, millis) = rest
        .split_once('.')
        .unwrap_or_else(|| panic!("ts sans ms : {ts}"));
    let parts: Vec<u64> = hms.split(':').map(|x| x.parse().unwrap()).collect();
    assert_eq!(parts.len(), 3, "ts illisible : {ts}");
    let ms = ((parts[0] * 60 + parts[1]) * 60 + parts[2]) * 1000 + millis.parse::<u64>().unwrap();
    (date.to_owned(), ms)
}

/// Journal de l'application : `startup_ms` de la ligne « interface
/// chargée » (entrée de `run` → page chargée), et l'écart entre la ligne
/// « démarrage de l'application » (journaux prêts, après le dossier de
/// données privé) et la page chargée.
fn logged_startup(dirs: &Path) -> (u64, u64) {
    let logs = dirs.join("data").join("logs");
    let mut boot = None;
    let mut loaded = None;
    for entry in std::fs::read_dir(&logs).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        for line in text.lines() {
            let v: Value = serde_json::from_str(line).unwrap();
            if v["msg"] == "démarrage de l'application" && boot.is_none() {
                boot = Some(log_time(&v));
            }
            if v["msg"] == "interface chargée" && loaded.is_none() {
                let startup = v["startup_ms"].as_u64().expect("startup_ms entier");
                loaded = Some((startup, log_time(&v)));
            }
        }
    }
    let boot = boot.unwrap_or_else(|| panic!("« démarrage » absent de {}", logs.display()));
    let (startup, at) =
        loaded.unwrap_or_else(|| panic!("« interface chargée » absente de {}", logs.display()));
    assert_eq!(
        boot.0, at.0,
        "journal à cheval sur minuit : mesure à refaire"
    );
    (startup, at.1 - boot.1)
}

// ------------------------------------------------------------- calculs

/// Quantile par rang le plus proche (`q` dans ]0, 1]) d'un échantillon non vide.
fn quantile(samples: &[f64], q: f64) -> f64 {
    assert!(!samples.is_empty(), "échantillon vide");
    let mut s = samples.to_vec();
    s.sort_by(f64::total_cmp);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let rank = ((q * s.len() as f64).ceil() as usize).clamp(1, s.len());
    s[rank - 1]
}

fn median(samples: &[f64]) -> f64 {
    let mut s = samples.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    assert!(n > 0, "échantillon vide");
    if n % 2 == 1 {
        s[n / 2]
    } else {
        f64::midpoint(s[n / 2 - 1], s[n / 2])
    }
}

fn numbers(v: &Value) -> Vec<f64> {
    v.as_array()
        .unwrap_or_else(|| panic!("tableau attendu : {v}"))
        .iter()
        .map(|x| x.as_f64().unwrap_or_else(|| panic!("nombre attendu : {x}")))
        .collect()
}

/// Commandes mesurées : (nom, arguments JS, répétitions, pause entre deux
/// appels en ms). Locales d'abord (sans réseau), puis vers le faux Colab
/// (latence simulée comprise). Les appels distants sont espacés de 4 s :
/// 5 `runtime_list` (1 requête) et 5 `catalog_get` (2 requêtes) font
/// 15 requêtes en 40 s, sous le débit du limiteur (ENF-COL-005 : 30 par
/// minute) ; en rafale, on mesurerait l'attente du limiteur, pas l'appel.
const IPC_BENCH: [(&str, &str, u32, u32); 7] = [
    ("notice_list", "{}", 200, 0),
    ("settings_get", "{}", 200, 0),
    ("auth_status", "{}", 100, 0),
    // Jalon 4 (ENF-PERF-004, critère découpé le 2026-12-12) : commandes
    // locales qui lisent la base.
    (
        "project_list",
        "{ cursor: null, limit: 50, include_archived: false }",
        200,
        0,
    ),
    ("data_status", "{}", 200, 0),
    ("runtime_list", "{}", 5, 4000),
    ("catalog_get", "{ refresh: true }", 5, 4000),
];

fn emit(out: &mut Option<std::fs::File>, line: &Value) {
    println!("{line}");
    if let Some(f) = out {
        writeln!(f, "{line}").expect("écriture de PERF_OUT");
    }
}

// ----------------------------------------------------------------- banc

#[allow(clippy::cast_precision_loss)]
async fn one_launch(app: &Path, index: usize) -> Value {
    let dirs = tempfile::tempdir().unwrap();
    let clock = SimClock::following_real_time(time::UtcDateTime::now());
    let colab = FakeColab::start(clock).await;
    colab.accept_fake_oauth_tokens();
    colab.set_rest_latency(Some(COLAB_LATENCY));
    let oauth = FakeOAuth::start().await;
    let vault = connected(dirs.path(), &oauth);
    std::fs::create_dir_all(dirs.path().join("data")).unwrap();
    let args = [
        format!("--config-dir={}", dirs.path().join("cfg").display()),
        format!("--data-dir={}", dirs.path().join("data").display()),
        format!("--test-colab-url={}", colab.base_url()),
        format!("--test-oauth-url={}", oauth.base_url()),
        format!("--test-vault={}", vault.display()),
    ];
    let caps = json!({"tauri:options": {"application": app, "args": args}});
    let requested = Instant::now();
    let client = Client::new_session(caps).await;
    let session_ms = requested.elapsed().as_secs_f64() * 1000.0;

    // Marques de démarrage (ui/src/perf.ts).
    let script = "const l = performance.getEntriesByName('collabview:local-ready'); \
                  const r = performance.getEntriesByName('collabview:remote-ready'); \
                  return l.length === 1 && r.length === 1 \
                    ? [performance.timeOrigin, l[0].startTime, r[0].startTime] : false;";
    let deadline = Instant::now() + MARKS_TIMEOUT;
    let marks = loop {
        let v = client.js(script).await;
        if v != json!(false) {
            break numbers(&v);
        }
        if Instant::now() >= deadline {
            let page = client
                .js("return [location.hash, document.querySelector('main')?.textContent ?? null];")
                .await;
            panic!("marques de démarrage absentes après {MARKS_TIMEOUT:?} ; page : {page}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let (pid, created_ms) = app_process(app);
    let time_origin = marks[0];
    let navigation_ms = time_origin - created_ms as f64;
    let local_ms = navigation_ms + marks[1];
    let remote_ms = navigation_ms + marks[2];
    assert!(
        navigation_ms >= 0.0 && marks[1] > 0.0 && marks[2] >= marks[1],
        "horloges incohérentes : création {created_ms}, marques {marks:?}"
    );

    // Aller-retour IPC dans la webview.
    let mut ipc = serde_json::Map::new();
    for (cmd, input, n, pause) in IPC_BENCH {
        let script = format!(
            "return (async () => {{ const inv = window.__TAURI_INTERNALS__.invoke; const out = []; \
             for (let i = 0; i < {n}; i++) {{ \
             if (i > 0 && {pause} > 0) {{ await new Promise((r) => setTimeout(r, {pause})); }} \
             const t = performance.now(); await inv('{cmd}', {input}); \
             out.push(performance.now() - t); }} return out; }})();"
        );
        let samples = numbers(&client.js(&script).await);
        ipc.insert(
            cmd.to_owned(),
            json!({"n": samples.len(), "p50": quantile(&samples, 0.5), "p95": quantile(&samples, 0.95), "max": quantile(&samples, 1.0)}),
        );
    }

    // Repos, puis mémoire et appels `runtimes.list` pendant le repos.
    let lists_before = colab.requests_for(Route::ListRuntimes).len();
    tokio::time::sleep(REST).await;
    let lists_during_rest = colab.requests_for(Route::ListRuntimes).len() - lists_before;
    let mem = memory(pid);

    client.close().await;
    assert_eq!(colab.take_violations(), Vec::<String>::new());
    assert_eq!(oauth.take_violations(), Vec::<String>::new());
    for route in [Route::CreateRuntime, Route::DeleteRuntime] {
        assert!(
            colab.requests_for(route).is_empty(),
            "écriture sur Colab : {route:?}"
        );
    }
    let (startup_ms, boot_log_to_page_ms) = logged_startup(dirs.path());
    json!({
        "perf_run": index,
        "session_request_to_response_ms": session_ms,
        "process_created_to_navigation_ms": navigation_ms,
        "process_created_to_local_ready_ms": local_ms,
        "process_created_to_remote_ready_ms": remote_ms,
        "log_run_entry_to_page_loaded_ms": startup_ms,
        "log_boot_line_to_page_loaded_ms": boot_log_to_page_ms,
        "ipc_ms": ipc,
        "rest_s": REST.as_secs(),
        "runtimes_list_calls_during_rest": lists_during_rest,
        "memory_bytes_after_rest": mem,
    })
}

#[test]
#[ignore = "mesure : tauri-driver, msedgedriver et binaire instrumenté requis"]
fn enf_perf_001_startup_median_of_five_launches_within_budget() {
    let app = required_file("E2E_COLLABVIEW_APP");
    let mut out = std::env::var_os("PERF_OUT").map(|p| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .unwrap_or_else(|e| panic!("PERF_OUT {} : {e}", PathBuf::from(&p).display()))
    });
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut runs = Vec::new();
    for i in 1..=RUNS {
        let _driver = Driver::start();
        let run = rt.block_on(one_launch(&app, i));
        emit(&mut out, &run);
        runs.push(run);
    }
    let col = |key: &str| -> Vec<f64> {
        runs.iter()
            .map(|r| r[key].as_f64().unwrap_or_else(|| panic!("{key} : {r}")))
            .collect()
    };
    let ipc_p95 = |cmd: &str| -> Vec<f64> {
        runs.iter()
            .map(|r| r["ipc_ms"][cmd]["p95"].as_f64().unwrap())
            .collect()
    };
    let local = col("process_created_to_local_ready_ms");
    let remote = col("process_created_to_remote_ready_ms");
    let local_ipc: Vec<f64> = LOCAL_IPC.iter().map(|c| median(&ipc_p95(c))).collect();
    let summary = json!({
        "perf_summary": "ENF-PERF-001",
        "runs": RUNS,
        "median_local_ready_ms": median(&local),
        "median_remote_ready_ms": median(&remote),
        "median_navigation_ms": median(&col("process_created_to_navigation_ms")),
        "median_log_startup_ms": median(&col("log_run_entry_to_page_loaded_ms")),
        "median_log_boot_line_to_page_loaded_ms": median(&col("log_boot_line_to_page_loaded_ms")),
        "median_ipc_p95_ms": IPC_BENCH.iter().map(|(c, _, _, _)| (c.to_string(), json!(median(&ipc_p95(c))))).collect::<serde_json::Map<_, _>>(),
    });
    emit(&mut out, &summary);
    assert!(
        median(&local) <= LOCAL_BUDGET_MS * TOLERANCE,
        "données locales : {local:?}"
    );
    assert!(
        median(&remote) <= REMOTE_BUDGET_MS * TOLERANCE,
        "données distantes : {remote:?}"
    );
    for (c, p95) in LOCAL_IPC.iter().zip(&local_ipc) {
        assert!(*p95 <= IPC_P95_BUDGET_MS * TOLERANCE, "IPC {c} p95 : {p95}");
    }
}
