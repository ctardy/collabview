//! Runs par les services de l'application (jalon 5, lot D ; 07 §4, 08 §4),
//! sur une **vraie** base SQLite temporaire remplie par les repos :
//! lecture des runs et de leur sortie, abonnements, lancement (contrôles),
//! listes paginées. Aucun accès réseau (`Backend::NoServices`), rien
//! d'écrit hors d'un dossier temporaire (ENF-TST-004).
//!
//! Un test qui ne prouve que la part Rust d'un critère d'écran ou d'e2e est
//! nommé `partial_*` (12 §2).

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent les fichiers du test.
#![allow(clippy::disallowed_methods)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use collabview_app::error::ErrorCode;
use collabview_app::notices::Notices;
use collabview_app::output_hub::OutputSink;
use collabview_app::pilot_host::{
    DialogLang, DialogPresenter, DialogText, ExitChoice, NativeConfirm, SharedLang,
};
use collabview_app::run_views::{
    OutputBatch, PageInput, RunListFilter, RunListInput, RunOutputPageInput, RunOutputSearchInput,
    RunStartInput, RunStateView,
};
use collabview_app::services::{AppServices, Backend, PilotInit, ServicesInit};
use collabview_colab::ClientConfig;
use collabview_core::RuntimeId;
use collabview_core::colab::{RuntimeSpecKey, Shape, Variant};
use collabview_core::cost::CuRate;
use collabview_core::guard::{GuardEvent, GuardEventKind};
use collabview_core::ports::Clock;
use collabview_core::repo::{
    GuardEventRepo, NewProject, NewProjectFile, NewPrompt, NewRun, Project, ProjectPatch,
    ProjectRepo, Prompt, PromptKind, PromptRepo, RunId, RunKind, RunRepo, RunTransition,
    RuntimeRecord, RuntimeRepo,
};
use collabview_core::runtime::Origin;
use collabview_core::state::{RunState, RuntimeState};
use collabview_engine::config;
use collabview_store::{OutputCap, Storage};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use serde_json::{Value, json};

const INSTALLATION: &str = "runtest1";
const MIB: usize = 1024 * 1024;

/// Boîtes natives simulées : texte demandé, réponses programmées.
#[derive(Default)]
struct Dialogs {
    answers: Mutex<VecDeque<bool>>,
    asked: Mutex<Vec<DialogText>>,
}

#[async_trait]
impl DialogPresenter for Dialogs {
    async fn confirm(&self, text: DialogText) -> Result<bool, String> {
        self.asked.lock().unwrap().push(text);
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| "aucune réponse programmée".to_owned())
    }
    async fn choose_exit(&self, _: DialogText) -> Result<ExitChoice, String> {
        Err("hors sujet".to_owned())
    }
    async fn inform(&self, _: DialogText) -> Result<(), String> {
        Err("hors sujet".to_owned())
    }
}

/// Canal de fenêtre simulé : lots reçus ; `fail` : la fenêtre est fermée.
#[derive(Default)]
struct Sink {
    batches: Mutex<Vec<OutputBatch>>,
    fail: std::sync::atomic::AtomicBool,
}

impl OutputSink for Sink {
    fn send(&self, batch: &OutputBatch) -> Result<(), String> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("fenêtre fermée".to_owned());
        }
        self.batches.lock().unwrap().push(batch.clone());
        Ok(())
    }
}

impl Sink {
    fn len(&self) -> usize {
        self.batches.lock().unwrap().len()
    }
    fn text(&self) -> String {
        self.batches
            .lock()
            .unwrap()
            .iter()
            .flat_map(|b| b.lines.iter().map(|l| l.text.clone()))
            .collect::<Vec<_>>()
            .join("|")
    }
}

struct World {
    dir: tempfile::TempDir,
    clock: SimClock,
}

struct App {
    svc: Arc<AppServices>,
    dialogs: Arc<Dialogs>,
}

/// Ce que `seed` a préparé.
struct Seed {
    project: Project,
    code: Prompt,
    runtime: RuntimeId,
    run: RunId,
}

fn t4() -> RuntimeSpecKey {
    RuntimeSpecKey {
        variant: Variant::Gpu,
        accelerator: "T4".to_owned(),
        shape: Shape::Standard,
    }
}

fn runtime_id(installation: &str, n: u32) -> RuntimeId {
    RuntimeId::parse(&format!("cv-{installation}-01kc{n:022}")).unwrap()
}

impl World {
    fn new() -> Self {
        let w = Self {
            dir: tempfile::tempdir().unwrap(),
            clock: SimClock::new(test_epoch()),
        };
        std::fs::create_dir_all(w.config_dir()).unwrap();
        std::fs::create_dir_all(w.data_dir()).unwrap();
        std::fs::create_dir_all(w.user_dir()).unwrap();
        std::fs::write(
            w.config_dir().join("config.toml"),
            config::DEFAULT_CONFIG_TOML,
        )
        .unwrap();
        std::fs::write(w.config_dir().join("installation-id"), INSTALLATION).unwrap();
        w
    }

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config")
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn user_dir(&self) -> PathBuf {
        self.dir.path().join("utilisateur")
    }

    fn launch(&self) -> App {
        let dialogs = Arc::new(Dialogs::default());
        let lang = SharedLang::new(DialogLang::Fr);
        let path = self.config_dir().join("config.toml");
        let svc = AppServices::new(ServicesInit {
            config: config::load(&path, Vec::new()),
            config_path: path,
            data_dir: self.data_dir(),
            home: None,
            env: Vec::new,
            backend: Backend::NoServices,
            clock: Arc::new(self.clock.clone()),
            colab_config: ClientConfig::default(),
            doctor_timeout: Duration::from_secs(10),
            local_offset_at: |_| Ok(time::UtcOffset::UTC),
            config_rename: Arc::new(|from: &Path, to: &Path| std::fs::rename(from, to)),
            notices: Arc::new(Notices::new()),
            pilot: Some(PilotInit {
                config_dir: self.config_dir(),
                data_dir: self.data_dir(),
                confirm: Arc::new(NativeConfirm::new(
                    Arc::clone(&dialogs) as Arc<dyn DialogPresenter>,
                    lang.clone(),
                )),
                presenter: Arc::clone(&dialogs) as Arc<dyn DialogPresenter>,
                lang,
            }),
        });
        App { svc, dialogs }
    }

    async fn open_store(&self) -> Storage {
        let c: Arc<dyn Clock> = Arc::new(self.clock.clone());
        let d = self.data_dir();
        tokio::task::spawn_blocking(move || Storage::open(&d, c))
            .await
            .unwrap()
            .unwrap()
            .0
    }

    async fn close(store: Storage) {
        tokio::task::spawn_blocking(move || store.close())
            .await
            .unwrap()
            .unwrap();
    }

    async fn add_runtime(
        &self,
        store: &Storage,
        id: &RuntimeId,
        origin: Origin,
        state: RuntimeState,
    ) {
        let now = self.clock.now();
        RuntimeRepo::insert(
            store,
            RuntimeRecord {
                id: id.clone(),
                origin,
                key: t4(),
                request_id: Some(uuid::Uuid::from_u128(
                    u128::from(now.unix_timestamp().unsigned_abs()) + id.as_str().len() as u128,
                )),
                operation_name: None,
                state,
                stop_reason: None,
                requested_at: Some(now),
                first_seen_at: now,
                ready_at: Some(now),
                stopped_at: (state == RuntimeState::Stopped).then_some(now),
                last_activity_at: now,
                rate: Some(CuRate::new(1.24).unwrap()),
                confirmed_expensive: false,
                session_cap_cu: None,
                stopping_since: None,
            },
        )
        .await
        .unwrap();
    }

    /// Projet avec dossier de sortie, prompt `code` au schéma donné, runtime
    /// `ready` de cette installation, un run.
    async fn seed(&self, store: &Storage, schema: &str, body: &str) -> Seed {
        let project = ProjectRepo::create(
            store,
            NewProject {
                name: "Image vers 3D".to_owned(),
                description: String::new(),
                sensitive: false,
                output_dir: Some(self.user_dir().to_string_lossy().into_owned()),
            },
        )
        .await
        .unwrap();
        let (code, _) = PromptRepo::create(
            store,
            NewPrompt {
                project_id: project.id.clone(),
                title: "maillage".to_owned(),
                kind: PromptKind::Code,
                body: body.to_owned(),
                params_schema: schema.to_owned(),
            },
        )
        .await
        .unwrap();
        let runtime = runtime_id(INSTALLATION, 1);
        self.add_runtime(store, &runtime, Origin::App, RuntimeState::Ready)
            .await;
        let run = RunRepo::create(
            store,
            NewRun {
                project_id: project.id.clone(),
                prompt_id: code.id.clone(),
                prompt_version: 1,
                runtime_id: runtime.clone(),
                kind: RunKind::Main,
                executor: None,
                params_json: "{}".to_owned(),
                inputs: Vec::new(),
            },
        )
        .await
        .unwrap()
        .id;
        Seed {
            project,
            code,
            runtime,
            run,
        }
    }
}

/// Attend qu'une condition soit vraie (au plus 5 s).
async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("délai dépassé : {what}");
}

fn start(seed: &Seed, params: Value, file_ids: &[&str]) -> RunStartInput {
    RunStartInput {
        project_id: seed.project.id.as_str().to_owned(),
        prompt_id: seed.code.id.as_str().to_owned(),
        version: 1,
        params: params.as_object().unwrap().clone(),
        file_ids: file_ids.iter().map(|s| (*s).to_owned()).collect(),
        runtime_id: seed.runtime.as_str().to_owned(),
    }
}

// ------------------------------------------------------------ EXF-IPC-006
//
// Preuve partielle (`partial_ipc_006_*`) : la libération est appelée
// directement ; le branchement sur `WindowEvent::Destroyed` (`lib.rs`)
// n'est pas exercé sans webview (e2e).

#[tokio::test(flavor = "multi_thread")]
async fn partial_ipc_006_unsubscribe_stops_batches_and_closed_window_releases() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    let svc = &app.svc;

    let sink = Arc::new(Sink::default());
    let sub = svc
        .run_output_subscribe(s.run.as_str(), 0, "main", sink.clone(), "r")
        .await
        .unwrap();
    assert_eq!(svc.output_subscriptions(), 1);
    svc.record_output(&s.run, 0, b"bonjour\n".to_vec(), "r")
        .await
        .unwrap();
    until("premier lot", || sink.text().contains("bonjour")).await;

    // Désabonnement : plus aucun lot, même si la sortie avance.
    svc.run_output_unsubscribe(&sub.subscription_id, "main", "r")
        .unwrap();
    assert_eq!(svc.output_subscriptions(), 0);
    let before = sink.len();
    svc.record_output(&s.run, 8, b"apres\n".to_vec(), "r")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(sink.len(), before, "lot émis après désabonnement");
    // Second désabonnement : abonnement inconnu.
    assert_eq!(
        svc.run_output_unsubscribe(&sub.subscription_id, "main", "r")
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );

    // Fermeture de fenêtre : ses abonnements sont libérés, pas les autres.
    let a = Arc::new(Sink::default());
    let b = Arc::new(Sink::default());
    svc.run_output_subscribe(s.run.as_str(), 0, "main", a.clone(), "r")
        .await
        .unwrap();
    svc.run_output_subscribe(s.run.as_str(), 0, "autre", b.clone(), "r")
        .await
        .unwrap();
    assert_eq!(svc.output_subscriptions(), 2);
    svc.release_window_outputs("main");
    assert_eq!(svc.output_subscriptions(), 1);
    let a_before = a.len();
    svc.record_output(&s.run, 14, b"encore\n".to_vec(), "r")
        .await
        .unwrap();
    until("lot vers l'autre fenêtre", || b.text().contains("encore")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(a.len(), a_before, "lot émis vers une fenêtre fermée");
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_ipc_006_send_failure_releases_the_subscription() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    let sink = Arc::new(Sink::default());
    app.svc
        .run_output_subscribe(s.run.as_str(), 0, "main", sink.clone(), "r")
        .await
        .unwrap();
    until("lot initial", || sink.len() >= 1).await;
    // La fenêtre disparaît sans événement : l'envoi échoue, l'abonnement
    // est libéré côté Rust.
    sink.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    app.svc
        .record_output(&s.run, 0, b"x\n".to_vec(), "r")
        .await
        .unwrap();
    let svc = Arc::clone(&app.svc);
    until("abonnement libéré", move || {
        svc.output_subscriptions() == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_ipc_006_unknown_run_is_refused() {
    let w = World::new();
    let app = w.launch();
    let e = app
        .svc
        .run_output_subscribe(
            "01kc0000000000000000000000",
            0,
            "main",
            Arc::new(Sink::default()),
            "r",
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    assert_eq!(
        app.svc
            .run_output_unsubscribe("abc", "main", "r")
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(app.svc.output_subscriptions(), 0);
}

/// Un abonnement ne se ferme que depuis sa fenêtre : une autre fenêtre
/// reçoit `NOT_FOUND`, et rien n'est fermé.
#[tokio::test(flavor = "multi_thread")]
async fn partial_ipc_006_unsubscribe_from_another_window_is_not_found_and_closes_nothing() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    let sink = Arc::new(Sink::default());
    let sub = app
        .svc
        .run_output_subscribe(s.run.as_str(), 0, "main", sink.clone(), "r")
        .await
        .unwrap();
    let e = app
        .svc
        .run_output_unsubscribe(&sub.subscription_id, "autre", "r")
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    assert_eq!(app.svc.output_subscriptions(), 1);
    app.svc
        .record_output(&s.run, 0, b"encore\n".to_vec(), "r")
        .await
        .unwrap();
    until("lots toujours émis", || sink.text().contains("encore")).await;
    app.svc
        .run_output_unsubscribe(&sub.subscription_id, "main", "r")
        .unwrap();
    assert_eq!(app.svc.output_subscriptions(), 0);
}

/// Décision du lot D : une position au-delà de la fin de la sortie est
/// refusée (`INVALID_INPUT`), à l'abonnement comme à la lecture d'une
/// page ; la fin elle-même est admise (suite en direct).
#[tokio::test(flavor = "multi_thread")]
async fn partial_run_014_offset_beyond_the_end_is_invalid_input() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    app.svc
        .record_output(&s.run, 0, b"abc\n".to_vec(), "r")
        .await
        .unwrap();
    let page = |from_offset| RunOutputPageInput {
        run_id: s.run.as_str().to_owned(),
        from_offset,
        max_bytes: 1024,
    };
    assert_eq!(
        app.svc
            .run_output_page(&page(5), "r")
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let at_end = app.svc.run_output_page(&page(4), "r").await.unwrap();
    assert!(at_end.lines.is_empty());
    let e = app
        .svc
        .run_output_subscribe(s.run.as_str(), 5, "main", Arc::new(Sink::default()), "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert_eq!(app.svc.output_subscriptions(), 0);
    app.svc
        .run_output_subscribe(s.run.as_str(), 4, "main", Arc::new(Sink::default()), "r")
        .await
        .unwrap();
    assert_eq!(app.svc.output_subscriptions(), 1);
}

/// Fin d'un run terminé : la séquence UTF-8 incomplète finale est
/// remplacée par U+FFFD (segment fermé) ; sur un run actif, elle est
/// reportée (EXF-RUN-004, 07 §4.2 n° 5).
#[tokio::test(flavor = "multi_thread")]
async fn partial_run_004_finished_run_ending_with_a_cut_sequence_shows_the_replacement() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    let cap = OutputCap::from_mib(10).unwrap();
    store
        .append_output_capped(&s.run, 0, b"ab\xc3".to_vec(), cap)
        .await
        .unwrap();
    let active = RunRepo::create(
        &store,
        NewRun {
            project_id: s.project.id.clone(),
            prompt_id: s.code.id.clone(),
            prompt_version: 1,
            runtime_id: s.runtime.clone(),
            kind: RunKind::Main,
            executor: None,
            params_json: "{}".to_owned(),
            inputs: Vec::new(),
        },
    )
    .await
    .unwrap()
    .id;
    store
        .append_output_capped(&active, 0, b"ab\xc3".to_vec(), cap)
        .await
        .unwrap();
    RunRepo::transition(
        &store,
        &s.run,
        RunTransition {
            from: RunState::Pending,
            to: RunState::Cancelled,
            failure_reason: None,
            exit_code: None,
            started_at: None,
            ended_at: Some(w.clock.now()),
            estimated_cu: None,
        },
    )
    .await
    .unwrap();
    World::close(store).await;
    let app = w.launch();
    let read = |run: &RunId| RunOutputPageInput {
        run_id: run.as_str().to_owned(),
        from_offset: 0,
        max_bytes: 1024,
    };
    let done = app.svc.run_output_page(&read(&s.run), "r").await.unwrap();
    let texts: Vec<_> = done.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, ["ab\u{fffd}"]);
    assert_eq!(done.next_offset, 3);
    let open = app.svc.run_output_page(&read(&active), "r").await.unwrap();
    let texts: Vec<_> = open.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, ["ab"]);
    assert_eq!(open.next_offset, 2);
}

// ------------------------------------------------------------ ENF-PERF-005

/// Contre-pression : un abonné en retard reçoit des lots fusionnés (au
/// plus 1 Mio, marqués `accelerated`) et ne bloque pas l'écrivain ; le
/// `gap` lui fait sauter la sortie non conservée.
#[tokio::test(flavor = "multi_thread")]
async fn partial_perf_005_late_subscriber_gets_fused_batches_and_the_gap() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    let line = format!("{}\n", "y".repeat(1023));
    // 20 Mio écrits avant l'abonnement : plafond 10 Mio, un trou.
    let chunk: Vec<u8> = line.repeat(64).into_bytes();
    let mut off = 0u64;
    for _ in 0..(20 * MIB / chunk.len()) {
        app.svc
            .record_output(&s.run, off, chunk.clone(), "r")
            .await
            .unwrap();
        off += chunk.len() as u64;
    }
    let sink = Arc::new(Sink::default());
    app.svc
        .run_output_subscribe(s.run.as_str(), 0, "main", sink.clone(), "r")
        .await
        .unwrap();
    let probe = Arc::clone(&sink);
    until("sortie entière reçue", move || {
        probe
            .batches
            .lock()
            .unwrap()
            .last()
            .is_some_and(|b| b.next_offset == off)
    })
    .await;
    let batches = sink.batches.lock().unwrap().clone();
    assert!(batches.iter().any(|b| b.accelerated), "aucun lot fusionné");
    assert!(
        batches
            .iter()
            .all(|b| b.next_offset - b.offset <= 1024 * 1024)
    );
    let gap = batches.last().unwrap().gap.unwrap();
    assert_eq!(gap.from, 1024 * 1024);
    // Aucun lot ne porte d'octet du trou.
    assert!(
        batches
            .iter()
            .flat_map(|b| &b.lines)
            .all(|l| l.offset < gap.from || l.offset >= gap.to)
    );
    // Sortie conservée : 10 Mio au plus, reçue sans perte.
    let received: u64 = batches.iter().map(|b| b.next_offset - b.offset).sum();
    assert_eq!(received, (gap.from) + (off - gap.to));
    assert!(received <= 10 * 1024 * 1024);
}

// ------------------------------------------------------------ ENF-PERF-009

#[tokio::test(flavor = "multi_thread")]
async fn enf_perf_009_thirty_mib_run_reads_in_ten_pages_and_refuses_bigger_pages() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    let line = format!("{}\n", "z".repeat(1023));
    let chunk: Vec<u8> = line.repeat(256).into_bytes();
    let mut off = 0u64;
    for _ in 0..(30 * MIB / chunk.len()) {
        app.svc
            .record_output(&s.run, off, chunk.clone(), "r")
            .await
            .unwrap();
        off += chunk.len() as u64;
    }
    let detail = app.svc.run_get(s.run.as_str(), "r").await.unwrap();
    assert_eq!(detail.run.output_bytes_seen, 30 * MIB as u64);
    assert!(detail.run.output_truncated);

    let page = |from, max| RunOutputPageInput {
        run_id: s.run.as_str().to_owned(),
        from_offset: from,
        max_bytes: max,
    };
    let e = app
        .svc
        .run_output_page(&page(0, MIB as u64 + 1), "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert_eq!(
        app.svc
            .run_output_page(&page(0, 0), "r")
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );

    let mut from = 0;
    let mut pages = 0;
    let mut bytes = 0;
    loop {
        let b = app
            .svc
            .run_output_page(&page(from, MIB as u64), "r")
            .await
            .unwrap();
        if b.next_offset == b.offset {
            break;
        }
        pages += 1;
        bytes += b.next_offset - b.offset;
        assert!(b.next_offset - b.offset <= MIB as u64);
        from = b.next_offset;
    }
    assert_eq!(pages, 10, "lecture complète en 10 pages");
    assert_eq!(bytes, 10 * MIB as u64, "10 Mio conservés");
}

// ------------------------------------------------------------ EXF-UI-009

#[tokio::test(flavor = "multi_thread")]
async fn partial_ui_009_search_by_service_finds_line_ten_of_fifty_thousand() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    let mut text = String::new();
    for i in 0..50_000 {
        if i == 9 {
            text.push_str("ligne avec AIGUILLE\n");
        } else {
            text.push_str(&format!("ligne {i}\n"));
        }
    }
    app.svc
        .record_output(&s.run, 0, text.clone().into_bytes(), "r")
        .await
        .unwrap();
    let q = |query: &str, case_sensitive| RunOutputSearchInput {
        run_id: s.run.as_str().to_owned(),
        query: query.to_owned(),
        case_sensitive,
        cursor: None,
    };
    let hits = app
        .svc
        .run_output_search(&q("aiguille", false), "r")
        .await
        .unwrap();
    assert_eq!(hits.hits.len(), 1);
    let at = text.find("ligne avec").unwrap() as u64;
    assert_eq!(hits.hits[0].offset, at);
    assert_eq!(hits.hits[0].line, "ligne avec AIGUILLE");
    assert!(
        app.svc
            .run_output_search(&q("aiguille", true), "r")
            .await
            .unwrap()
            .hits
            .is_empty()
    );
    // La ligne trouvée se lit par une page qui commence à l'occurrence.
    let b = app
        .svc
        .run_output_page(
            &RunOutputPageInput {
                run_id: s.run.as_str().to_owned(),
                from_offset: at,
                max_bytes: 4096,
            },
            "r",
        )
        .await
        .unwrap();
    assert_eq!(b.lines[0].text, "ligne avec AIGUILLE");
    // Requêtes refusées : vide, trop longue, curseur illisible.
    for bad in [q("", false), q(&"x".repeat(201), false)] {
        assert_eq!(
            app.svc.run_output_search(&bad, "r").await.unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    let mut c = q("ligne", false);
    c.cursor = Some("pas un nombre".to_owned());
    assert_eq!(
        app.svc.run_output_search(&c, "r").await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

// ------------------------------------------------------------ EXF-RUN-004

#[tokio::test(flavor = "multi_thread")]
async fn partial_run_004_page_is_cleaned_text_never_markup() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    app.svc
        .record_output(
            &s.run,
            0,
            b"<script>alert(1)</script>\n\x1b[31mrouge\x1b[0m\n\xff\n".to_vec(),
            "r",
        )
        .await
        .unwrap();
    let b = app
        .svc
        .run_output_page(
            &RunOutputPageInput {
                run_id: s.run.as_str().to_owned(),
                from_offset: 0,
                max_bytes: 1024,
            },
            "r",
        )
        .await
        .unwrap();
    let texts: Vec<_> = b.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, ["<script>alert(1)</script>", "rouge", "\u{fffd}"]);
}

// ------------------------------------------------------------ EXF-IPC-004
//
// Preuve partielle (`partial_ipc_004_*`) : runs et `GuardEvent` paginés
// par les services ; le critère complet exige aussi les artefacts (lot C)
// et le service `runtime_list` sur un faux Colab (seul le découpage en
// pages est testé, `services/runs.rs`).

#[tokio::test(flavor = "multi_thread")]
async fn partial_ipc_004_run_list_250_runs_in_three_pages_filtered_and_bounded() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    let other = ProjectRepo::create(
        &store,
        NewProject {
            name: "Autre".to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .unwrap();
    let (other_prompt, _) = PromptRepo::create(
        &store,
        NewPrompt {
            project_id: other.id.clone(),
            title: "p".to_owned(),
            kind: PromptKind::Code,
            body: "print(2)".to_owned(),
            params_schema: "{}".to_owned(),
        },
    )
    .await
    .unwrap();
    // 249 runs de plus dans le projet (250 en tout), 10 dans l'autre.
    for i in 0..259 {
        w.clock.advance(Duration::from_secs(1));
        let (p, pr) = if i < 249 {
            (&s.project.id, &s.code.id)
        } else {
            (&other.id, &other_prompt.id)
        };
        RunRepo::create(
            &store,
            NewRun {
                project_id: p.clone(),
                prompt_id: pr.clone(),
                prompt_version: 1,
                runtime_id: s.runtime.clone(),
                kind: RunKind::Main,
                executor: None,
                params_json: "{}".to_owned(),
                inputs: Vec::new(),
            },
        )
        .await
        .unwrap();
    }
    World::close(store).await;
    let app = w.launch();
    let input = |cursor, limit| RunListInput {
        filter: RunListFilter {
            project_id: Some(s.project.id.as_str().to_owned()),
            state: Some(RunStateView::Pending),
        },
        cursor,
        limit,
    };
    let mut seen = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let p = app.svc.run_list(&input(cursor, 100), "r").await.unwrap();
        pages += 1;
        assert!(
            p.items
                .iter()
                .all(|r| r.project_id == s.project.id.as_str())
        );
        seen.extend(p.items.into_iter().map(|r| r.id));
        match p.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(seen.len(), 250);
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 250, "doublon");
    // Le plus récent d'abord.
    assert_eq!(seen.last().unwrap(), s.run.as_str());
    for bad in [101, 0] {
        assert_eq!(
            app.svc
                .run_list(&input(None, bad), "r")
                .await
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
    // Autre état : rien.
    let mut done = input(None, 100);
    done.filter.state = Some(RunStateView::Succeeded);
    assert!(app.svc.run_list(&done, "r").await.unwrap().items.is_empty());
    // `run_get` : titre du prompt et nom du projet.
    let d = app.svc.run_get(s.run.as_str(), "r").await.unwrap();
    assert_eq!(d.prompt_title, "maillage");
    assert_eq!(d.project_name, "Image vers 3D");
    assert_eq!(
        app.svc.run_get("pas-un-ulid", "r").await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_ipc_004_guard_event_list_250_events_in_three_pages() {
    let w = World::new();
    let store = w.open_store().await;
    for i in 0..250u32 {
        GuardEventRepo::record(
            &store,
            GuardEvent {
                at: w.clock.now(),
                runtime_id: None,
                kind: GuardEventKind::GuardsBlind,
                detail: vec![("reason", format!("n{i}"))],
            },
        )
        .await
        .unwrap();
    }
    World::close(store).await;
    let app = w.launch();
    let mut seen = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let p = app
            .svc
            .guard_event_list(&PageInput { cursor, limit: 100 }, "r")
            .await
            .unwrap();
        pages += 1;
        seen.extend(p.items.into_iter().map(|e| e.detail[0].1.clone()));
        match p.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    let expected: Vec<String> = (0..250).rev().map(|i| format!("n{i}")).collect();
    assert_eq!(
        seen, expected,
        "sans doublon ni manque, le plus récent d'abord"
    );
    assert_eq!(
        app.svc
            .guard_event_list(
                &PageInput {
                    cursor: None,
                    limit: 101
                },
                "r"
            )
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

// ------------------------------------------------ EXF-RUN-001, EXF-RUN-013

const SCHEMA: &str = r#"{
  "steps": {"type": "integer", "description": "Pas", "min": 1, "max": 50, "default": 20},
  "scale": {"type": "number", "description": "Échelle", "min": 0.5, "max": 2},
  "label": {"type": "string", "description": "Nom", "default": "x"},
  "fast": {"type": "boolean", "description": "Rapide", "default": false},
  "mode": {"type": "enum", "description": "Mode", "values": ["a", "b"], "default": "a"},
  "images": {"type": "files", "description": "Images", "min": 0, "max": 2}
}"#;

const BODY: &str = "steps = {{steps}}\nscale = {{scale}}\nlabel = {{label}}\nfast = {{fast}}\nmode = {{mode}}\nimages = {{images}}\n";

#[tokio::test(flavor = "multi_thread")]
async fn partial_run_001_valid_launch_is_checked_then_refused_without_engine() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, SCHEMA, BODY).await;
    World::close(store).await;
    let app = w.launch();
    let before = app
        .svc
        .run_list(
            &RunListInput {
                filter: RunListFilter {
                    project_id: None,
                    state: None,
                },
                cursor: None,
                limit: 100,
            },
            "r",
        )
        .await
        .unwrap()
        .items
        .len();
    let e = app
        .svc
        .run_launch(&start(&s, json!({"scale": 1.5, "images": []}), &[]), "r")
        .await
        .unwrap_err();
    // Jamais de faux succès : le moteur (lot B) n'est pas livré.
    assert_eq!(e.code, ErrorCode::RunsNotAvailable);
    let after = app
        .svc
        .run_list(
            &RunListInput {
                filter: RunListFilter {
                    project_id: None,
                    state: None,
                },
                cursor: None,
                limit: 100,
            },
            "r",
        )
        .await
        .unwrap()
        .items
        .len();
    assert_eq!(before, after, "un run a été créé");
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_run_013_out_of_bounds_or_unknown_values_are_refused() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, SCHEMA, BODY).await;
    World::close(store).await;
    let app = w.launch();
    for (params, why) in [
        (json!({"scale": 3.0}), "hors bornes"),
        (json!({}), "requis sans défaut"),
        (json!({"scale": 1.0, "steps": "dix"}), "mauvais type"),
        (json!({"scale": 1.0, "inconnu": 1}), "hors schéma"),
        (json!({"scale": 1.0, "mode": "c"}), "hors énuméré"),
        (
            json!({"scale": 1.0, "images": ["01KC0000000000000000000000"]}),
            "fichier absent",
        ),
    ] {
        let e = app
            .svc
            .run_launch(&start(&s, params, &[]), "r")
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput, "{why} : {e:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_run_001_runtime_must_be_ours_and_active() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    let stopped = runtime_id(INSTALLATION, 2);
    w.add_runtime(&store, &stopped, Origin::App, RuntimeState::Stopped)
        .await;
    let foreign = runtime_id("autreins", 3);
    w.add_runtime(&store, &foreign, Origin::App, RuntimeState::Ready)
        .await;
    let discovered = runtime_id(INSTALLATION, 4);
    w.add_runtime(&store, &discovered, Origin::Discovered, RuntimeState::Ready)
        .await;
    World::close(store).await;
    let app = w.launch();
    let with = |rt: &RuntimeId| {
        let mut i = start(&s, json!({}), &[]);
        rt.as_str().clone_into(&mut i.runtime_id);
        i
    };
    let code = |i| {
        let svc = Arc::clone(&app.svc);
        async move { svc.run_launch(&i, "r").await.unwrap_err().code }
    };
    assert_eq!(code(with(&stopped)).await, ErrorCode::RuntimeNotActive);
    assert_eq!(code(with(&foreign)).await, ErrorCode::RuntimeDiscovered);
    assert_eq!(code(with(&discovered)).await, ErrorCode::RuntimeDiscovered);
    assert_eq!(
        code(with(&runtime_id(INSTALLATION, 9))).await,
        ErrorCode::RuntimeUnknown
    );
    let mut bad = start(&s, json!({}), &[]);
    bad.runtime_id = "pas un runtime".to_owned();
    assert_eq!(code(bad).await, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_run_001_blockers_and_executor_defaults_are_checked() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    // Prompt `text` sans exécuteur → NO_EXECUTOR.
    let (text, _) = PromptRepo::create(
        &store,
        NewPrompt {
            project_id: s.project.id.clone(),
            title: "consigne".to_owned(),
            kind: PromptKind::Text,
            body: "Décris l'image.".to_owned(),
            params_schema: "{}".to_owned(),
        },
    )
    .await
    .unwrap();
    World::close(store).await;
    let app = w.launch();
    let mut i = start(&s, json!({}), &[]);
    i.prompt_id = text.id.as_str().to_owned();
    assert_eq!(
        app.svc.run_launch(&i, "r").await.unwrap_err().code,
        ErrorCode::NoExecutor
    );
    // Exécuteur dont un paramètre requis n'a pas de défaut (n° 6).
    let store_svc = app.svc.clone();
    drop(store_svc);
    let App { svc, .. } = app;
    shut(svc).await;
    let store = w.open_store().await;
    let (exec, _) = PromptRepo::create(
        &store,
        NewPrompt {
            project_id: s.project.id.clone(),
            title: "exécuteur".to_owned(),
            kind: PromptKind::Code,
            body: "seed = {{seed}}\n".to_owned(),
            params_schema: r#"{"seed": {"type": "integer", "description": "Graine"}}"#.to_owned(),
        },
    )
    .await
    .unwrap();
    ProjectRepo::update(
        &store,
        &s.project.id,
        ProjectPatch {
            executor_prompt_id: Some(Some(exec.id.clone())),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap();
    World::close(store).await;
    let app = w.launch();
    let e = app.svc.run_launch(&i, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ExecutorParamMissing);
    assert_eq!(e.params.get("param").map(String::as_str), Some("seed"));
    // Sans dossier de sortie → OUTPUT_DIR_MISSING.
    let App { svc, .. } = app;
    shut(svc).await;
    let store = w.open_store().await;
    ProjectRepo::update(
        &store,
        &s.project.id,
        ProjectPatch {
            output_dir: Some(None),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap();
    World::close(store).await;
    let app = w.launch();
    assert_eq!(
        app.svc
            .run_launch(&start(&s, json!({}), &[]), "r")
            .await
            .unwrap_err()
            .code,
        ErrorCode::OutputDirMissing
    );
}

/// ENF-PRIV-004 au lancement : premier envoi d'un projet `sensitive` →
/// confirmation native ; refus → rien d'enregistré ; accord → enregistré.
#[tokio::test(flavor = "multi_thread")]
async fn partial_run_001_sensitive_upload_asks_consent_once() {
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, SCHEMA, BODY).await;
    ProjectRepo::update(
        &store,
        &s.project.id,
        ProjectPatch {
            sensitive: Some(true),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap();
    let file = ProjectRepo::add_file(
        &store,
        &s.project.id,
        NewProjectFile {
            local_path: w
                .user_dir()
                .join("photo.png")
                .to_string_lossy()
                .into_owned(),
            size_bytes: 3,
            sha256: "a".repeat(64),
        },
    )
    .await
    .unwrap();
    World::close(store).await;
    let app = w.launch();
    let fid = file.id.as_str().to_owned();
    let input = start(&s, json!({"scale": 1.0, "images": [fid]}), &[&fid]);
    app.dialogs.answers.lock().unwrap().push_back(false);
    assert_eq!(
        app.svc.run_launch(&input, "r").await.unwrap_err().code,
        ErrorCode::NotConfirmed
    );
    app.dialogs.answers.lock().unwrap().push_back(true);
    assert_eq!(
        app.svc.run_launch(&input, "r").await.unwrap_err().code,
        ErrorCode::RunsNotAvailable
    );
    // Accord enregistré : plus de question.
    assert_eq!(
        app.svc.run_launch(&input, "r").await.unwrap_err().code,
        ErrorCode::RunsNotAvailable
    );
    let asked = app.dialogs.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2);
    assert!(asked[0].message.contains("Image vers 3D"), "{:?}", asked[0]);
    // `file_ids` doit lister exactement les fichiers des paramètres.
    let mut wrong = input;
    wrong.file_ids.clear();
    assert_eq!(
        app.svc.run_launch(&wrong, "r").await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

/// Ferme la base des services (libère le fichier) avant une réouverture.
async fn shut(svc: Arc<AppServices>) {
    for _ in 0..200 {
        if Arc::strong_count(&svc) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(svc);
    tokio::time::sleep(Duration::from_millis(100)).await;
}

// ------------------------------------------------ Bancs (ENF-PERF-005, 004)

/// Mémoire privée du processus (octets), lue par PowerShell (Windows).
fn private_bytes() -> u64 {
    let pid = std::process::id();
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("(Get-Process -Id {pid}).PrivateMemorySize64"),
        ])
        .env_remove("PSModulePath")
        .output()
        .expect("lancement de PowerShell");
    assert!(out.status.success(), "PowerShell en échec");
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .expect("taille mémoire")
}

/// Abonné lent : chaque lot lui coûte `delay` (affichage en retard).
struct SlowSink {
    delay: Duration,
    batches: Mutex<(u64, u64, u64)>,
}

impl OutputSink for SlowSink {
    fn send(&self, batch: &OutputBatch) -> Result<(), String> {
        std::thread::sleep(self.delay);
        let mut b = self.batches.lock().unwrap();
        b.0 += 1;
        if batch.accelerated {
            b.1 += 1;
        }
        b.2 = batch.next_offset;
        Ok(())
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn p95(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() as f64) * 0.95).ceil() as usize - 1]
}

/// ENF-PERF-005 (banc, `docs/evidence/ENF-PERF-005.partial.md`) : 120 Mio écrits
/// à 2 Mio/s pendant 60 s par l'écrivain de la sortie (`record_output`,
/// celui du suivi des runs du lot B), plafond de 10 Mio, un abonné lent →
/// 10 Mio conservés, un seul trou cohérent, lots fusionnés, mémoire stable
/// à ± 20 Mio. Mesure aussi le p95 des commandes locales pendant
/// l'écriture (ENF-PERF-004, au niveau des services). À lancer en release :
/// `cargo test --release -p collabview-app --test runs -- --ignored --nocapture bench_`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "banc de 60 s, en release"]
#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
async fn bench_perf_005_120_mib_at_2_mib_per_s_keeps_10_mib_one_gap_stable_memory() {
    const CHUNK: usize = 64 * 1024;
    const TOTAL: usize = 120 * MIB;
    let w = World::new();
    let store = w.open_store().await;
    let s = w.seed(&store, "{}", "print(1)").await;
    World::close(store).await;
    let app = w.launch();
    let sink = Arc::new(SlowSink {
        delay: Duration::from_millis(40),
        batches: Mutex::new((0, 0, 0)),
    });
    app.svc
        .run_output_subscribe(s.run.as_str(), 0, "main", sink.clone(), "bench")
        .await
        .unwrap();
    let line = format!("{}\n", "b".repeat(127));
    let chunk: Vec<u8> = line.repeat(CHUNK / line.len()).into_bytes();

    // Commandes locales pendant l'écriture (ENF-PERF-004).
    let reader = {
        let svc = Arc::clone(&app.svc);
        let run = s.run.clone();
        let project = s.project.id.as_str().to_owned();
        tokio::spawn(async move {
            let mut lat = Vec::new();
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(58) {
                for k in 0..3 {
                    let t0 = std::time::Instant::now();
                    match k {
                        0 => {
                            svc.run_list(
                                &RunListInput {
                                    filter: RunListFilter {
                                        project_id: Some(project.clone()),
                                        state: None,
                                    },
                                    cursor: None,
                                    limit: 50,
                                },
                                "bench",
                            )
                            .await
                            .unwrap();
                        }
                        1 => {
                            svc.run_get(run.as_str(), "bench").await.unwrap();
                        }
                        _ => {
                            svc.run_output_page(
                                &RunOutputPageInput {
                                    run_id: run.as_str().to_owned(),
                                    from_offset: 0,
                                    max_bytes: 64 * 1024,
                                },
                                "bench",
                            )
                            .await
                            .unwrap();
                        }
                    }
                    lat.push(t0.elapsed().as_secs_f64() * 1000.0);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            lat
        })
    };

    let mut mem = Vec::new();
    let start = std::time::Instant::now();
    let mut off = 0usize;
    let mut i = 0u64;
    while off < TOTAL {
        app.svc
            .record_output(&s.run, off as u64, chunk.clone(), "bench")
            .await
            .unwrap();
        off += chunk.len();
        i += 1;
        // 2 Mio/s : un morceau de 64 Kio toutes les 31,25 ms.
        let due = Duration::from_micros(31_250 * i);
        if let Some(wait) = due.checked_sub(start.elapsed()) {
            tokio::time::sleep(wait).await;
        }
        if i.is_multiple_of(320) {
            mem.push(tokio::task::spawn_blocking(private_bytes).await.unwrap());
        }
    }
    let wrote = start.elapsed();
    let lat = reader.await.unwrap();
    let caught = std::time::Instant::now();
    while sink.batches.lock().unwrap().2 < off as u64 && caught.elapsed() < Duration::from_secs(30)
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (batches, fused, last) = *sink.batches.lock().unwrap();
    let page = app
        .svc
        .run_output_page(
            &RunOutputPageInput {
                run_id: s.run.as_str().to_owned(),
                from_offset: 0,
                max_bytes: 1024,
            },
            "bench",
        )
        .await
        .unwrap();
    let gap = page.gap.unwrap();
    let retained = gap.from + (page.end - gap.to);
    let (lo, hi) = (*mem.iter().min().unwrap(), *mem.iter().max().unwrap());
    let local_p95 = p95(lat.clone());
    let report = json!({
        "written_mib": off / MIB,
        "write_seconds": wrote.as_secs_f64(),
        "rate_mib_s": (off as f64 / MIB as f64) / wrote.as_secs_f64(),
        "end": page.end,
        "gap": { "from": gap.from, "to": gap.to },
        "retained_bytes": retained,
        "batches": batches,
        "fused_batches": fused,
        "subscriber_caught_up_to": last,
        "private_bytes_samples": mem,
        "private_bytes_spread_mib": (hi - lo) as f64 / MIB as f64,
        "local_commands": lat.len(),
        "local_p95_ms": local_p95,
        "local_max_ms": lat.iter().copied().fold(0.0, f64::max),
    });
    println!("ENF-PERF-005 {report}");
    assert_eq!(page.end, TOTAL as u64);
    assert_eq!(gap.from, MIB as u64, "trou après la tête de 1 Mio");
    assert!(retained <= 10 * MIB as u64 && retained > 10 * MIB as u64 - 64 * 1024);
    assert_eq!(last, off as u64, "abonné jamais rattrapé");
    assert!(fused > 0, "aucun lot fusionné");
    assert!(hi - lo <= 20 * MIB as u64, "mémoire instable : {report}");
    assert!(
        local_p95 <= 50.0,
        "p95 des commandes locales > 50 ms : {report}"
    );
}
