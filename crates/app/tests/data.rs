//! Données locales par les services de l'application (jalon 4, lot B :
//! 03 §4, §5 et §7, 10 §1), sur une **vraie** base SQLite temporaire :
//! boîtes natives simulées, aucun accès réseau, rien d'écrit hors d'un
//! dossier temporaire (ENF-TST-004), horloge simulée seulement.
//!
//! Les tests qui ont besoin du faux coffre (`Backend::Live`) demandent la
//! fonctionnalité `test-fakes` (job « Tests d'intégration de
//! l'application » de la CI).

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use collabview_app::data_views::{IntegrityView, RecoveryActionView};
use collabview_app::error::{AppError, ErrorCode};
use collabview_app::notices::Notices;
use collabview_app::pilot_host::{
    DialogLang, DialogPresenter, DialogText, ExitChoice, NativeConfirm, SharedLang,
};
use collabview_app::project_views::{ProjectListInput, ProjectSaveInput};
use collabview_app::services::{AppServices, Backend, PilotInit, ServicesInit};
use collabview_app::views::CheckStatusView;
use collabview_colab::ClientConfig;
use collabview_core::colab::{RuntimeSpecKey, Shape, Variant};
use collabview_core::cost::CuRate;
use collabview_core::ports::Clock;
use collabview_core::repo::{
    NewProject, NewPrompt, NewRun, Project, ProjectRepo, PromptKind, PromptRepo, Run, RunRepo,
    RuntimeRecord, RuntimeRepo,
};
use collabview_core::runtime::Origin;
use collabview_core::state::RuntimeState;
use collabview_engine::config;
use collabview_store::{BACKUPS_KEPT, MAIN_FILE, OUTPUTS_FILE, Storage, list_backups};
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;

const DAY: Duration = Duration::from_secs(86_400);
const MIB: usize = 1024 * 1024;

/// Boîtes natives simulées : textes demandés, réponses programmées.
#[derive(Default)]
struct Dialogs {
    answers: Mutex<VecDeque<bool>>,
    asked: Mutex<Vec<DialogText>>,
    informed: Mutex<Vec<DialogText>>,
    /// Réfuteur, passe 2 : tient ouverte la prochaine boîte de confirmation.
    hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

#[async_trait]
impl DialogPresenter for Dialogs {
    async fn confirm(&self, text: DialogText) -> Result<bool, String> {
        self.asked.lock().unwrap().push(text);
        let hold = self.hold.lock().unwrap().take();
        if let Some(h) = hold {
            h.notified().await;
        }
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| "aucune réponse programmée".to_owned())
    }
    async fn choose_exit(&self, _: DialogText) -> Result<ExitChoice, String> {
        Err("hors sujet".to_owned())
    }
    async fn inform(&self, text: DialogText) -> Result<(), String> {
        self.informed.lock().unwrap().push(text);
        Ok(())
    }
}

impl Dialogs {
    fn answer(&self, yes: bool) {
        self.answers.lock().unwrap().push_back(yes);
    }

    fn last_question(&self) -> String {
        self.asked
            .lock()
            .unwrap()
            .last()
            .map(|t| t.message.clone())
            .expect("aucune confirmation demandée")
    }
}

struct World {
    dir: tempfile::TempDir,
    clock: SimClock,
}

struct App {
    svc: Arc<AppServices>,
    dialogs: Arc<Dialogs>,
    notices: Arc<Notices>,
}

impl App {
    fn notice_codes(&self) -> Vec<ErrorCode> {
        self.notices.snapshot().iter().map(|n| n.code).collect()
    }
}

impl World {
    fn new() -> Self {
        let w = Self {
            dir: tempfile::tempdir().unwrap(),
            clock: SimClock::new(test_epoch()),
        };
        std::fs::create_dir_all(w.config_dir()).unwrap();
        std::fs::create_dir_all(w.data_dir()).unwrap();
        std::fs::write(
            w.config_dir().join("config.toml"),
            config::DEFAULT_CONFIG_TOML,
        )
        .unwrap();
        w
    }

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config")
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    /// Dossiers de l'utilisateur (destination d'export, entrées).
    fn user_dir(&self) -> PathBuf {
        let d = self.dir.path().join("utilisateur");
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn launch(&self) -> App {
        self.launch_with(Backend::NoServices)
    }

    fn launch_with(&self, backend: Backend) -> App {
        let dialogs = Arc::new(Dialogs::default());
        let notices = Arc::new(Notices::new());
        let lang = SharedLang::new(DialogLang::Fr);
        let path = self.config_dir().join("config.toml");
        let svc = AppServices::new(ServicesInit {
            config: config::load(&path, Vec::new()),
            config_path: path,
            data_dir: self.data_dir(),
            home: None,
            env: Vec::new,
            backend,
            clock: Arc::new(self.clock.clone()),
            colab_config: ClientConfig::default(),
            doctor_timeout: Duration::from_secs(10),
            local_offset_at: |_| Ok(time::UtcOffset::UTC),
            config_rename: Arc::new(|from: &Path, to: &Path| std::fs::rename(from, to)),
            notices: Arc::clone(&notices),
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
        App {
            svc,
            dialogs,
            notices,
        }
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

    fn raw(&self, file: &str) -> rusqlite::Connection {
        rusqlite::Connection::open(self.data_dir().join(file)).unwrap()
    }
}

async fn close(store: Storage) {
    tokio::task::spawn_blocking(move || store.close())
        .await
        .unwrap()
        .unwrap();
}

/// Ferme la base des services (libère le fichier) avant une réouverture.
async fn shut(app: App) {
    let App { svc, .. } = app;
    for _ in 0..200 {
        if Arc::strong_count(&svc) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(svc);
    // Le fil d'écriture de SQLite se termine à la libération de la base.
    tokio::time::sleep(Duration::from_millis(100)).await;
}

fn t4() -> RuntimeSpecKey {
    RuntimeSpecKey {
        variant: Variant::Gpu,
        accelerator: "T4".to_owned(),
        shape: Shape::Standard,
    }
}

async fn project(store: &Storage, name: &str) -> Project {
    ProjectRepo::create(
        store,
        NewProject {
            name: name.to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .unwrap()
}

/// Runtime `app` dans l'état donné (pour les runs, ou actif).
async fn runtime(
    store: &Storage,
    clock: &SimClock,
    n: u128,
    state: RuntimeState,
) -> collabview_core::RuntimeId {
    let now = clock.now();
    let rt =
        collabview_core::RuntimeId::parse(&format!("cv-abcdefgh-01kc00000000000000000000{n:02}"))
            .unwrap();
    RuntimeRepo::insert(
        store,
        RuntimeRecord {
            id: rt.clone(),
            origin: Origin::App,
            key: t4(),
            request_id: Some(uuid::Uuid::from_u128(n)),
            operation_name: None,
            state,
            stop_reason: None,
            requested_at: Some(now),
            first_seen_at: now,
            ready_at: Some(now),
            stopped_at: matches!(state, RuntimeState::Stopped).then_some(now),
            last_activity_at: now,
            rate: Some(CuRate::new(1.24).unwrap()),
            confirmed_expensive: false,
            session_cap_cu: None,
            stopping_since: None,
        },
    )
    .await
    .unwrap();
    rt
}

/// Projet, prompt et runtime arrêté : de quoi créer des runs.
struct Fixture {
    project: Project,
    prompt: collabview_core::repo::Prompt,
    runtime: collabview_core::RuntimeId,
}

async fn fixture(store: &Storage, clock: &SimClock) -> Fixture {
    fixture_n(store, clock, 1).await
}

async fn fixture_n(store: &Storage, clock: &SimClock, n: u128) -> Fixture {
    let project = project(store, "Image vers 3D").await;
    let (prompt, _) = PromptRepo::create(
        store,
        NewPrompt {
            project_id: project.id.clone(),
            title: "Reconstruction".to_owned(),
            kind: PromptKind::Code,
            body: "print('bonjour')\n".to_owned(),
            params_schema: "{}".to_owned(),
        },
    )
    .await
    .unwrap();
    let runtime = runtime(store, clock, n, RuntimeState::Stopped).await;
    Fixture {
        project,
        prompt,
        runtime,
    }
}

async fn new_run(store: &Storage, f: &Fixture) -> Run {
    RunRepo::create(
        store,
        NewRun {
            project_id: f.project.id.clone(),
            prompt_id: f.prompt.id.clone(),
            prompt_version: 1,
            runtime_id: f.runtime.clone(),
            kind: collabview_core::repo::RunKind::Main,
            executor: None,
            params_json: "{}".to_owned(),
            inputs: Vec::new(),
        },
    )
    .await
    .unwrap()
}

fn backups(w: &World) -> usize {
    list_backups(&w.data_dir()).unwrap().len()
}

/// Attend une condition sur l'état de la base (tâche de fond).
async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..500 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("jamais atteint : {what}");
}

// ------------------------------------------------------------ EXF-DAT-023

/// Sauvegarde quotidienne **après le premier rendu, jamais avant** ; une
/// seule maintenance par lancement ; 8e sauvegarde → la plus ancienne
/// supprimée (7 gardées).
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_023_daily_backup_after_first_render_never_before_seven_kept() {
    let w = World::new();
    let store = w.open_store().await;
    project(&store, "Veille").await;
    close(store).await;

    let app = w.launch();
    // Base ouverte par une commande, interface pas encore rendue.
    let status = app.svc.data_status("r").await.unwrap();
    assert_eq!(status.integrity, IntegrityView::NotChecked);
    assert!(status.backups.is_empty());
    assert_eq!(backups(&w), 0, "aucune sauvegarde avant le premier rendu");

    app.svc.after_first_render();
    wait_until("sauvegarde après le premier rendu", || backups(&w) == 1).await;
    let mut integrity = IntegrityView::NotChecked;
    for _ in 0..500 {
        integrity = app.svc.data_status("r").await.unwrap().integrity;
        if integrity == IntegrityView::Ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(integrity, IntegrityView::Ok, "contrôle d'intégrité fait");
    // Deuxième rendu (rechargement de la page) : pas de deuxième
    // maintenance, même un jour plus tard.
    w.clock.advance(DAY);
    app.svc.after_first_render();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(backups(&w), 1, "une seule maintenance par lancement");

    // Lancements suivants, un par jour : 7 sauvegardes gardées.
    for day in 0..8 {
        let summary = app.svc.run_maintenance("r").await.unwrap();
        assert!(summary.failures.is_empty(), "jour {day} : {summary:?}");
        w.clock.advance(DAY);
    }
    assert_eq!(backups(&w), BACKUPS_KEPT);
    shut(app).await;
}

// ------------------------------------------------------------ EXF-DAT-021

/// Rétention par la maintenance : run de 181 jours → sorties purgées, ligne
/// `run` et artefact présents ; run de 179 jours → intact.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_021_maintenance_purges_runs_older_than_retention_keeps_metadata() {
    let w = World::new();
    let store = w.open_store().await;
    let f = fixture(&store, &w.clock).await;
    let old = new_run(&store, &f).await;
    w.clock.advance(2 * DAY);
    let recent = new_run(&store, &f).await;
    for r in [&old, &recent] {
        store
            .append_output(&r.id, 0, 0, b"sortie".to_vec())
            .await
            .unwrap();
    }
    close(store).await;
    w.raw(MAIN_FILE)
        .execute(
            "INSERT INTO artifact (id, run_id, remote_path, size_bytes, state)
             VALUES ('01kc0000000000000000000009', ?1, 'out/a.glb', 3, 'listed')",
            [old.id.as_str()],
        )
        .unwrap();
    // old : 181 jours ; recent : 179 jours (défaut : 180 jours).
    w.clock.advance(179 * DAY);

    let app = w.launch();
    let summary = app.svc.run_maintenance("r").await.unwrap();
    assert_eq!(summary.retention_purged, 1, "{summary:?}");
    assert!(summary.failures.is_empty(), "{summary:?}");
    shut(app).await;

    let store = w.open_store().await;
    assert!(store.output_chunks(&old.id).await.unwrap().is_empty());
    assert_eq!(store.output_chunks(&recent.id).await.unwrap().len(), 1);
    assert!(RunRepo::get(&store, &old.id).await.unwrap().output_purged);
    assert!(
        !RunRepo::get(&store, &recent.id)
            .await
            .unwrap()
            .output_purged
    );
    close(store).await;
    let artifacts: i64 = w
        .raw(MAIN_FILE)
        .query_row("SELECT count(*) FROM artifact", [], |r| r.get(0))
        .unwrap();
    assert_eq!(artifacts, 1, "métadonnées des artefacts gardées");
}

// ------------------------------------------------------------ EXF-DAT-025

/// Plafond de 50 Mio, 10 runs de 10 Mio → les 5 plus anciens purgés
/// (fonction appelée par la maintenance, plafond de la configuration en
/// Gio) ; tailles affichées dans Paramètres (`data_status`) et `doctor`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_025_cap_purges_oldest_first_and_sizes_are_shown() {
    let w = World::new();
    let store = w.open_store().await;
    let f = fixture(&store, &w.clock).await;
    let chunk = vec![0x5A_u8; MIB];
    let mut runs = Vec::new();
    for _ in 0..10 {
        w.clock.advance(Duration::from_secs(60));
        let r = new_run(&store, &f).await;
        for seq in 0..10_u64 {
            store
                .append_output(&r.id, seq, seq * MIB as u64, chunk.clone())
                .await
                .unwrap();
        }
        runs.push(r);
    }
    assert_eq!(store.enforce_output_cap(50 * MIB as u64).await.unwrap(), 5);
    for (i, r) in runs.iter().enumerate() {
        assert_eq!(
            RunRepo::get(&store, &r.id).await.unwrap().output_purged,
            i < 5,
            "run {i}"
        );
    }
    store.backup_if_due().await.unwrap().expect("sauvegarde");
    close(store).await;

    let app = w.launch();
    // Plafond de la configuration (2 Gio) : rien de plus n'est purgé.
    let summary = app.svc.run_maintenance("r").await.unwrap();
    assert_eq!(summary.cap_purged, 0, "{summary:?}");
    let status = app.svc.data_status("r").await.unwrap();
    let sizes = status.sizes.expect("tailles affichées");
    assert!(sizes.main_bytes > 0, "{sizes:?}");
    assert!(sizes.outputs_bytes >= 50 * MIB as u64, "{sizes:?}");
    assert!(sizes.backups_bytes > 0, "{sizes:?}");
    assert_eq!(status.backups.len(), 1);
    let report = app.svc.doctor_run(Ok("test"), "r").await.unwrap();
    let line = report.checks.iter().find(|c| c.id == "database").unwrap();
    assert_eq!(line.status, CheckStatusView::Ok, "{line:?}");
    for part in ["collabview.sqlite3", "outputs.sqlite3", "sauvegardes"] {
        assert!(line.detail.contains(part), "{}", line.detail);
    }
    assert!(line.detail.contains(&sizes.outputs_bytes.to_string()));
    shut(app).await;
}

// ------------------------------------------------------------ EXF-DAT-026

/// `outputs.sqlite3` supprimé → application fonctionnelle, runs marqués
/// `output_lost`, bandeau `OUTPUT_LOST`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_026_missing_outputs_file_app_works_runs_output_lost_banner() {
    let w = World::new();
    let store = w.open_store().await;
    let f = fixture(&store, &w.clock).await;
    let with_output = new_run(&store, &f).await;
    store
        .append_output(&with_output.id, 0, 0, b"x".to_vec())
        .await
        .unwrap();
    close(store).await;
    w.raw(MAIN_FILE)
        .execute(
            "UPDATE run SET output_bytes_seen = 1 WHERE id = ?1",
            [with_output.id.as_str()],
        )
        .unwrap();
    std::fs::remove_file(w.data_dir().join(OUTPUTS_FILE)).unwrap();

    let app = w.launch();
    let page = app
        .svc
        .project_list(
            &ProjectListInput {
                cursor: None,
                limit: 10,
                include_archived: false,
            },
            "r",
        )
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1, "métadonnées intactes");
    let notice = app
        .notices
        .snapshot()
        .into_iter()
        .find(|n| n.code == ErrorCode::OutputLost)
        .expect("bandeau OUTPUT_LOST");
    assert_eq!(
        notice.params.get("cause").map(String::as_str),
        Some("missing")
    );
    assert_eq!(notice.params.get("runs").map(String::as_str), Some("1"));
    // Application fonctionnelle : nouvelle écriture.
    app.svc
        .project_save(&new_project("Encore utilisable"), "r")
        .await
        .unwrap();
    shut(app).await;
    let store = w.open_store().await;
    assert!(
        RunRepo::get(&store, &with_output.id)
            .await
            .unwrap()
            .output_lost
    );
    close(store).await;
}

fn new_project(name: &str) -> ProjectSaveInput {
    ProjectSaveInput {
        project_id: None,
        name: name.to_owned(),
        description: String::new(),
        sensitive: false,
        executor_prompt_id: None,
    }
}

// ------------------------------------------------------------ EXF-DAT-027

/// (b) `outputs.sqlite3` corrompu → renommé (conservé), fichier neuf, runs
/// `output_lost`, bandeau, sans écran bloquant.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_027_b_corrupt_outputs_renamed_recreated_runs_lost_banner() {
    let w = World::new();
    let store = w.open_store().await;
    let f = fixture(&store, &w.clock).await;
    let r = new_run(&store, &f).await;
    close(store).await;
    w.raw(MAIN_FILE)
        .execute("UPDATE run SET output_bytes_seen = 10", [])
        .unwrap();
    std::fs::write(w.data_dir().join(OUTPUTS_FILE), vec![0xEE_u8; 8192]).unwrap();

    let app = w.launch();
    let summary = app.svc.run_maintenance("r").await.unwrap();
    assert_eq!(summary.integrity, IntegrityView::Ok, "pas d'écran bloquant");
    let status = app.svc.data_status("r").await.unwrap();
    assert!(!status.recovery_needed);
    let notice = app
        .notices
        .snapshot()
        .into_iter()
        .find(|n| n.code == ErrorCode::OutputLost)
        .expect("bandeau OUTPUT_LOST");
    assert_eq!(
        notice.params.get("cause").map(String::as_str),
        Some("corrupt")
    );
    shut(app).await;
    let aside: Vec<_> = std::fs::read_dir(w.data_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("outputs.sqlite3.corrupt-"))
        .collect();
    assert_eq!(aside.len(), 1, "fichier corrompu renommé : {aside:?}");
    assert_eq!(
        std::fs::read(w.data_dir().join(&aside[0])).unwrap(),
        vec![0xEE_u8; 8192]
    );
    let store = w.open_store().await;
    assert!(RunRepo::get(&store, &r.id).await.unwrap().output_lost);
    store.quick_check_outputs().await.unwrap();
    close(store).await;
}

/// (b) Corruption de `outputs.sqlite3` **base ouverte** (vue par le
/// `quick_check` de la maintenance) : fichier renommé et recréé à chaud,
/// runs `output_lost`, bandeau, sans écran bloquant.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_027_b_outputs_corrupted_while_open_recreated_by_maintenance() {
    let w = World::new();
    let store = w.open_store().await;
    let f = fixture(&store, &w.clock).await;
    let r = new_run(&store, &f).await;
    for seq in 0..50_u64 {
        store
            .append_output(&r.id, seq, seq * 4096, vec![0x41_u8; 4096])
            .await
            .unwrap();
    }
    close(store).await;
    w.raw(MAIN_FILE)
        .execute("UPDATE run SET output_bytes_seen = 204800", [])
        .unwrap();
    let app = w.launch();
    project_names(&app).await.unwrap();
    assert!(!app.notice_codes().contains(&ErrorCode::OutputLost));
    // Corruption à chaud : en-tête et pages écrasés, fichier ouvert.
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(w.data_dir().join(OUTPUTS_FILE))
            .unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(&vec![0xEE_u8; 64 * 1024]).unwrap();
        file.sync_all().unwrap();
    }
    let summary = app.svc.run_maintenance("r").await.unwrap();
    assert_eq!(summary.integrity, IntegrityView::Ok, "{summary:?}");
    let aside = summary.outputs_recreated.clone().expect("recréé à chaud");
    assert!(aside.starts_with("outputs.sqlite3.corrupt-"), "{aside}");
    let notice = app
        .notices
        .snapshot()
        .into_iter()
        .find(|n| n.code == ErrorCode::OutputLost)
        .expect("bandeau OUTPUT_LOST");
    assert_eq!(
        notice.params.get("cause").map(String::as_str),
        Some("corrupt")
    );
    assert_eq!(notice.params.get("runs").map(String::as_str), Some("1"));
    // Toujours utilisable.
    app.svc
        .project_save(&new_project("Après"), "r")
        .await
        .unwrap();
    shut(app).await;
    assert!(
        w.data_dir().join(&aside).exists(),
        "fichier corrompu conservé"
    );
    let store = w.open_store().await;
    assert!(RunRepo::get(&store, &r.id).await.unwrap().output_lost);
    store.quick_check_outputs().await.unwrap();
    close(store).await;
}

// ------------------------------------------------------------ EXF-DAT-028

/// Plantage entre la suppression du projet et la purge : au lancement
/// suivant, la maintenance reprend la file et balaie les orphelins ; sans
/// plantage, la purge suit la suppression en tâche de fond.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_028_purge_queue_resumed_after_crash_and_run_after_delete() {
    let w = World::new();
    let store = w.open_store().await;
    let f = fixture(&store, &w.clock).await;
    let r = new_run(&store, &f).await;
    store
        .append_output(&r.id, 0, 0, b"abcd".to_vec())
        .await
        .unwrap();
    ProjectRepo::delete(&store, &f.project.id).await.unwrap();
    // Plantage : fermeture avant la purge.
    close(store).await;
    w.raw(OUTPUTS_FILE)
        .execute(
            "INSERT INTO run_output_chunk (run_id, seq, byte_offset, data) VALUES ('01kc00000000000000000orphan', 0, 0, x'00')",
            [],
        )
        .unwrap();

    let app = w.launch();
    let summary = app.svc.run_maintenance("r").await.unwrap();
    assert_eq!(summary.queue_purged, 1, "{summary:?}");
    assert_eq!(summary.orphans_swept, 1, "{summary:?}");

    // Sans plantage : suppression par l'application, purge en tâche de fond.
    let store_rows = |w: &World| -> (i64, i64) {
        let q: i64 = w
            .raw(MAIN_FILE)
            .query_row("SELECT count(*) FROM pending_output_purge", [], |r| {
                r.get(0)
            })
            .unwrap();
        let c: i64 = w
            .raw(OUTPUTS_FILE)
            .query_row("SELECT count(*) FROM run_output_chunk", [], |r| r.get(0))
            .unwrap();
        (q, c)
    };
    shut(app).await;
    let store = w.open_store().await;
    let f = fixture_n(&store, &w.clock, 2).await;
    let r = new_run(&store, &f).await;
    store
        .append_output(&r.id, 0, 0, b"abcd".to_vec())
        .await
        .unwrap();
    close(store).await;
    let app = w.launch();
    app.dialogs.answer(true);
    app.svc
        .project_delete(f.project.id.as_str(), "r")
        .await
        .unwrap();
    wait_until("purge en tâche de fond", || store_rows(&w) == (0, 0)).await;
    shut(app).await;
}

// ------------------------------------------------------------ ENF-RES-006

/// Base de la veille sauvegardée, puis corrompue à la main.
async fn corrupt_world() -> World {
    let w = World::new();
    let store = w.open_store().await;
    project(&store, "Veille").await;
    store.backup_if_due().await.unwrap().expect("sauvegarde");
    w.clock.advance(DAY);
    project(&store, "Aujourd'hui").await;
    close(store).await;
    let main = w.data_dir().join(MAIN_FILE);
    let mut bytes = std::fs::read(&main).unwrap();
    bytes[..16].copy_from_slice(b"pas une base !!!");
    std::fs::write(&main, &bytes).unwrap();
    w
}

async fn project_names(app: &App) -> Result<Vec<String>, AppError> {
    let page = app
        .svc
        .project_list(
            &ProjectListInput {
                cursor: None,
                limit: 10,
                include_archived: false,
            },
            "r",
        )
        .await?;
    let mut names: Vec<String> = page.items.into_iter().map(|p| p.name).collect();
    names.sort();
    Ok(names)
}

/// Fichier corrompu à la main → écran de récupération (fonctions de la
/// base désactivées, bandeau `DB_CORRUPT`, ligne `doctor`) ; restauration
/// confirmée → données de la veille ; fichier corrompu conservé, renommé.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_corrupt_base_recovery_screen_then_restore_gives_yesterday() {
    let w = corrupt_world().await;
    let corrupt = std::fs::read(w.data_dir().join(MAIN_FILE)).unwrap();
    let app = w.launch();
    let summary = app.svc.run_maintenance("r").await.unwrap();
    assert_eq!(summary.integrity, IntegrityView::Corrupt);
    assert!(
        summary.backup.is_none(),
        "jamais de sauvegarde d'une base abîmée"
    );
    let status = app.svc.data_status("r").await.unwrap();
    assert!(status.recovery_needed, "{status:?}");
    assert_eq!(status.backups.len(), 1);
    assert_eq!(
        status.open_error.map(|e| e.code),
        Some(ErrorCode::DbCorrupt)
    );
    assert!(app.notice_codes().contains(&ErrorCode::DbCorrupt));
    let e = project_names(&app).await.unwrap_err();
    assert_eq!(
        e.code,
        ErrorCode::DbCorrupt,
        "fonctions de la base désactivées"
    );
    let report = app.svc.doctor_run(Ok("test"), "r").await.unwrap();
    let line = report.checks.iter().find(|c| c.id == "database").unwrap();
    assert_eq!(line.status, CheckStatusView::Error, "{line:?}");

    // Refus : rien ne change.
    app.dialogs.answer(false);
    let e = app
        .svc
        .data_recover(RecoveryActionView::RestoreLatest, "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfirmed);
    assert_eq!(
        std::fs::read(w.data_dir().join(MAIN_FILE)).unwrap(),
        corrupt
    );

    app.dialogs.answer(true);
    let out = app
        .svc
        .data_recover(RecoveryActionView::RestoreLatest, "r")
        .await
        .unwrap();
    let question = app.dialogs.last_question();
    let backup = out.restored_from.clone().expect("sauvegarde restaurée");
    assert!(question.contains(&backup), "{question}");
    assert!(!out.status.recovery_needed);
    assert_eq!(out.status.integrity, IntegrityView::Ok);
    assert_eq!(
        project_names(&app).await.unwrap(),
        vec!["Veille".to_owned()]
    );
    assert!(!app.notice_codes().contains(&ErrorCode::DbCorrupt));
    assert_eq!(
        std::fs::read(w.data_dir().join(&out.set_aside)).unwrap(),
        corrupt,
        "fichier corrompu conservé, renommé, jamais supprimé"
    );
    shut(app).await;
}

/// Repartir d'une base vide : fichier corrompu conservé, renommé ; base
/// neuve utilisable. Base saine → `RECOVERY_NOT_NEEDED`.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_start_empty_keeps_corrupt_file_renamed() {
    let w = corrupt_world().await;
    let corrupt = std::fs::read(w.data_dir().join(MAIN_FILE)).unwrap();
    let app = w.launch();
    app.dialogs.answer(true);
    let out = app
        .svc
        .data_recover(RecoveryActionView::StartEmpty, "r")
        .await
        .unwrap();
    assert_eq!(out.restored_from, None);
    assert_eq!(
        std::fs::read(w.data_dir().join(&out.set_aside)).unwrap(),
        corrupt
    );
    assert!(project_names(&app).await.unwrap().is_empty());
    app.svc
        .project_save(&new_project("Neuf"), "r")
        .await
        .unwrap();
    let e = app
        .svc
        .data_recover(RecoveryActionView::StartEmpty, "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::RecoveryNotNeeded);
    shut(app).await;
}

/// Sans sauvegarde : restauration impossible (`NO_BACKUP`), rien n'est
/// touché.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_restore_without_backup_is_no_backup() {
    let w = World::new();
    let store = w.open_store().await;
    project(&store, "P").await;
    close(store).await;
    let main = w.data_dir().join(MAIN_FILE);
    let mut bytes = std::fs::read(&main).unwrap();
    bytes[..16].copy_from_slice(b"pas une base !!!");
    std::fs::write(&main, &bytes).unwrap();
    let app = w.launch();
    let e = app
        .svc
        .data_recover(RecoveryActionView::RestoreLatest, "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NoBackup);
    assert_eq!(std::fs::read(&main).unwrap(), bytes);
    shut(app).await;
}

/// Sauvegarde d'un schéma **plus récent** que l'application (mutation M1
/// de la revue : la restauration ignorait la version) : refus `DB_TOO_NEW`
/// avant de toucher à la base, qui reste en place, intacte, toujours à
/// récupérer.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_restore_refuses_backup_of_newer_schema_and_keeps_base() {
    let w = corrupt_world().await;
    let main = w.data_dir().join(MAIN_FILE);
    let corrupt = std::fs::read(&main).unwrap();
    let b = list_backups(&w.data_dir()).unwrap()[0].path.clone();
    {
        let c = rusqlite::Connection::open(&b).unwrap();
        c.pragma_update(
            None,
            "user_version",
            collabview_store::MAIN_SCHEMA_VERSION + 1,
        )
        .unwrap();
    }
    let app = w.launch();
    app.dialogs.answer(true);
    let e = app
        .svc
        .data_recover(RecoveryActionView::RestoreLatest, "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::DbTooNew, "{e:?}");
    assert!(
        std::fs::read(&main).unwrap() == corrupt,
        "base remplacée par une sauvegarde d'un schéma plus récent"
    );
    let aside = std::fs::read_dir(w.data_dir())
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".corrupt-")
        })
        .count();
    assert_eq!(aside, 0, "base mise de côté malgré le refus");
    assert!(app.svc.data_status("r").await.unwrap().recovery_needed);
    shut(app).await;
}

// ------------------------------------------------------------ EXF-DAT-024

/// Sélecteur fermé sans choix : rien n'est écrit.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_export_cancelled_picker_writes_nothing() {
    let w = World::new();
    let dest = w.user_dir();
    let app = w.launch();
    let out = app
        .svc
        .data_export(|| async { Ok(None) }, "r")
        .await
        .unwrap();
    assert_eq!(out.exported, None);
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    shut(app).await;
}

/// Suppression refusée : runtime `app` actif (pilotage non démarré : vu en
/// base), puis confirmation refusée : rien n'est supprimé.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_delete_all_refused_with_active_runtime_or_without_confirmation() {
    let w = World::new();
    let store = w.open_store().await;
    let rt = runtime(&store, &w.clock, 7, RuntimeState::Ready).await;
    close(store).await;

    let app = w.launch();
    let e = app.svc.data_delete_all("r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::RuntimesActive);
    assert_eq!(e.params.get("count").map(String::as_str), Some("1"));
    assert!(app.dialogs.asked.lock().unwrap().is_empty(), "aucune boîte");
    shut(app).await;

    let store = w.open_store().await;
    let mut rec = RuntimeRepo::get(&store, &rt).await.unwrap();
    rec.state = RuntimeState::Stopped;
    rec.stopped_at = Some(w.clock.now());
    RuntimeRepo::save(&store, rec).await.unwrap();
    close(store).await;
    let before = tree(w.dir.path());
    let app = w.launch();
    app.dialogs.answer(false);
    let e = app.svc.data_delete_all("r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfirmed);
    let q = app.dialogs.last_question();
    assert!(q.contains("définitive"), "{q}");
    assert!(!app.svc.data_wiped());
    // Toujours utilisable.
    project_names(&app).await.unwrap();
    shut(app).await;
    assert_eq!(tree(w.dir.path()), before, "rien n'est supprimé");
}

/// Runtime `discovered` actif (autre installation, Colab direct : mutation
/// M4 de la revue) : il ne bloque pas la suppression, qui va jusqu'à sa
/// confirmation ; un runtime `app` actif la bloque (`RUNTIMES_ACTIVE`).
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_discovered_runtime_does_not_block_delete_but_app_runtime_does() {
    let w = World::new();
    let store = w.open_store().await;
    let now = w.clock.now();
    RuntimeRepo::insert(
        &store,
        RuntimeRecord {
            id: collabview_core::RuntimeId::parse("autre-notebook").unwrap(),
            origin: Origin::Discovered,
            key: t4(),
            request_id: None,
            operation_name: None,
            state: RuntimeState::Ready,
            stop_reason: None,
            requested_at: None,
            first_seen_at: now,
            ready_at: Some(now),
            stopped_at: None,
            last_activity_at: now,
            rate: None,
            confirmed_expensive: false,
            session_cap_cu: None,
            stopping_since: None,
        },
    )
    .await
    .unwrap();
    close(store).await;
    let app = w.launch();
    app.dialogs.answer(false);
    let e = app.svc.data_delete_all("r").await.unwrap_err();
    assert_eq!(
        e.code,
        ErrorCode::NotConfirmed,
        "un discovered a bloqué la suppression : {e:?}"
    );
    shut(app).await;

    let store = w.open_store().await;
    runtime(&store, &w.clock, 9, RuntimeState::Starting).await;
    close(store).await;
    let app = w.launch();
    let e = app.svc.data_delete_all("r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::RuntimesActive);
    assert_eq!(e.params.get("count").map(String::as_str), Some("1"));
    shut(app).await;
}

/// Noms des fichiers sous `root` (relatifs), triés.
fn tree(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    // Fichiers `-wal`/`-shm` : présence dépendante des fermetures.
    out.retain(|n| !n.ends_with("-wal") && !n.ends_with("-shm"));
    out
}

// ------------------------------------------------------------ EXF-DAT-006

/// Horodatages stockés en UTC (RFC 3339, millisecondes, suffixe `Z`) et
/// transmis à l'interface en millisecondes UTC, quel que soit le fuseau
/// local (deux décalages simulés) ; l'affichage local est prouvé côté
/// interface (`format.test.ts`, `exf_dat_006`).
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_006_timestamps_stored_utc_rfc3339_millis_and_sent_as_utc_millis() {
    let w = World::new();
    w.clock.advance(Duration::from_micros(123_456));
    let expected_ms = {
        let t = w.clock.now();
        i64::try_from(t.unix_timestamp_nanos() / 1_000_000).unwrap()
    };
    let mut sent = Vec::new();
    for offset_h in [-5_i8, 9] {
        let dialogs = Arc::new(Dialogs::default());
        let lang = SharedLang::new(DialogLang::Fr);
        let path = w.config_dir().join("config.toml");
        let mut init = ServicesInit {
            config: config::load(&path, Vec::new()),
            config_path: path,
            data_dir: w.data_dir(),
            home: None,
            env: Vec::new,
            backend: Backend::NoServices,
            clock: Arc::new(w.clock.clone()),
            colab_config: ClientConfig::default(),
            doctor_timeout: Duration::from_secs(10),
            local_offset_at: |_| Ok(time::UtcOffset::UTC),
            config_rename: Arc::new(|from: &Path, to: &Path| std::fs::rename(from, to)),
            notices: Arc::new(Notices::new()),
            pilot: Some(PilotInit {
                config_dir: w.config_dir(),
                data_dir: w.data_dir(),
                confirm: Arc::new(NativeConfirm::new(
                    Arc::clone(&dialogs) as Arc<dyn DialogPresenter>,
                    lang.clone(),
                )),
                presenter: Arc::clone(&dialogs) as Arc<dyn DialogPresenter>,
                lang,
            }),
        };
        init.local_offset_at = if offset_h < 0 {
            |_| Ok(time::UtcOffset::from_hms(-5, 0, 0).unwrap())
        } else {
            |_| Ok(time::UtcOffset::from_hms(9, 0, 0).unwrap())
        };
        let svc = AppServices::new(init);
        let name = format!("Fuseau {offset_h}");
        let view = svc.project_save(&new_project(&name), "r").await.unwrap();
        sent.push(view.created_at);
        shut(App {
            svc,
            dialogs,
            notices: Arc::new(Notices::new()),
        })
        .await;
    }
    assert_eq!(
        sent,
        vec![expected_ms, expected_ms],
        "millisecondes UTC sur le fil"
    );
    let stored: Vec<String> = {
        let c = w.raw(MAIN_FILE);
        let mut stmt = c
            .prepare("SELECT created_at FROM project ORDER BY name")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let t = w.clock.now();
    let expected = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.123Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    );
    assert_eq!(stored, vec![expected.clone(), expected], "UTC RFC 3339 ms");
}

// ------------------------------------------------------------ ENF-PRIV-005

/// Chemins et noms des fichiers d'entrée journalisés en `DEBUG` seulement ;
/// en `INFO` et au-dessus : identifiant, taille et empreinte tronquée
/// (ajout et recontrôle d'un fichier modifié).
#[tokio::test]
async fn enf_priv_005_input_path_and_name_only_in_debug_logs() {
    let (capture, _guard) = collabview_testkit::logs::LogCapture::install();
    let w = World::new();
    let dir = w.user_dir().join("dossier-tres-prive");
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("photo-confidentielle.jpg");
    std::fs::write(&input, b"pixels").unwrap();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let added = app
        .svc
        .project_add_file(&p.id, Some(&input), "r")
        .await
        .unwrap()
        .file
        .unwrap();
    std::fs::write(&input, b"pixels modifies").unwrap();
    let e = app.svc.check_input_files(&p.id, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InputChanged);

    let entries = capture.entries();
    for needle in ["photo-confidentielle", "dossier-tres-prive"] {
        let leaks: Vec<String> = entries
            .iter()
            .filter(|e| e.level <= tracing::Level::INFO)
            .map(collabview_testkit::logs::Captured::as_text)
            .filter(|t| t.contains(needle))
            .collect();
        assert!(leaks.is_empty(), "{needle} en INFO ou plus : {leaks:#?}");
        assert!(
            entries
                .iter()
                .any(|e| e.level == tracing::Level::DEBUG && e.as_text().contains(needle)),
            "{needle} attendu en DEBUG"
        );
    }
    let info = entries
        .iter()
        .find(|e| e.level == tracing::Level::INFO && e.message == "fichier d'entrée référencé")
        .expect("ligne INFO de l'ajout");
    assert_eq!(info.field("project_file_id"), Some(added.id.as_str()));
    assert_eq!(info.field("size_bytes"), Some("6"));
    assert_eq!(info.field("sha256").map(str::len), Some(12));
    shut(app).await;
}

// ------------------------------------------------- avec le faux coffre

#[cfg(feature = "test-fakes")]
mod with_vault {
    use super::*;
    use collabview_app::services::{AdapterError, Adapters};
    use collabview_auth::OAuthEndpoints;
    use collabview_colab::ColabEndpoint;
    use collabview_testkit::vault::FakeVault;

    const TOKEN_MARKER: &str = "1//jeton-de-rafraichissement-MARQUEUR";
    const SECRET_MARKER: &str = "GOCSPX-secret-client-MARQUEUR";

    /// Faux coffre garni ; points d'accès de bouclage jamais appelés ici.
    fn backend(vault: &Arc<FakeVault>) -> Backend {
        let vault = Arc::clone(vault);
        Backend::Live(Box::new(move || {
            Ok(Adapters {
                vault: vault.clone(),
                oauth: OAuthEndpoints::loopback("http://127.0.0.1:9/")
                    .map_err(|e| AdapterError::Setup(e.to_string()))?,
                colab: ColabEndpoint::loopback("http://127.0.0.1:9/")
                    .map_err(|e| AdapterError::Setup(e.to_string()))?,
            })
        }))
    }

    fn vault() -> Arc<FakeVault> {
        let v = Arc::new(FakeVault::default());
        v.insert(collabview_auth::REFRESH_TOKEN_KEY, TOKEN_MARKER);
        v.insert(collabview_auth::CLIENT_SECRET_KEY, SECRET_MARKER);
        v
    }

    /// Données de toutes les sortes, prompts compris.
    async fn populated() -> World {
        let w = World::new();
        let store = w.open_store().await;
        let f = fixture(&store, &w.clock).await;
        let r = new_run(&store, &f).await;
        store
            .append_output(&r.id, 0, 0, b"sortie".to_vec())
            .await
            .unwrap();
        collabview_core::repo::UsageRepo::add_manual(&store, 42.0)
            .await
            .unwrap();
        store.backup_if_due().await.unwrap().expect("sauvegarde");
        close(store).await;
        std::fs::create_dir_all(w.data_dir().join("logs")).unwrap();
        std::fs::write(
            w.data_dir().join("logs").join("collabview.2026-12-11.log"),
            b"{\"msg\":\"journal\"}\n",
        )
        .unwrap();
        w
    }

    /// Export complet (JSON + fichiers de prompts) dans un nouveau dossier
    /// de la destination choisie ; aucun secret ni jeton ; format de 03 §7.
    #[tokio::test(flavor = "multi_thread")]
    async fn exf_dat_024_export_json_and_prompt_files_without_any_secret() {
        let w = populated().await;
        let dest = w.user_dir();
        let vault = vault();
        let app = w.launch_with(backend(&vault));
        let chosen = dest.clone();
        let out = app
            .svc
            .data_export(move || async move { Ok(Some(chosen)) }, "r")
            .await
            .unwrap()
            .exported
            .expect("export écrit");
        assert!(out.dir_name.starts_with("collabview-export-"), "{out:?}");
        assert_eq!(out.rows.get("project"), Some(&1));
        assert_eq!(out.rows.get("run"), Some(&1));
        assert_eq!(out.rows.get("usage_sample"), Some(&1));
        assert_eq!(out.prompt_files, 1);
        let dir = dest.join(&out.dir_name);
        let json: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.join(collabview_store::EXPORT_JSON)).unwrap(),
        )
        .unwrap();
        assert_eq!(json["format"], collabview_store::EXPORT_FORMAT);
        assert_eq!(
            json["format_version"],
            collabview_store::EXPORT_FORMAT_VERSION
        );
        assert!(json["tables"]["prompt_version"].is_array());
        assert!(
            json["tables"].get("app_state").is_none(),
            "tables internes exclues"
        );
        // Aucun secret : ni valeur du coffre, ni champ au nom de secret.
        let mut all = Vec::new();
        for f in walk_files(&dir) {
            all.extend(std::fs::read(&f).unwrap());
        }
        let text = String::from_utf8_lossy(&all);
        for marker in [
            TOKEN_MARKER,
            SECRET_MARKER,
            "refresh_token",
            "client_secret",
            "access_token",
        ] {
            assert!(!text.contains(marker), "{marker} dans l'export");
        }
        let prompt = std::fs::read_to_string(
            walk_files(&dir)
                .into_iter()
                .find(|p| p.extension().is_some_and(|e| e == "txt"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(prompt, "print('bonjour')\n");
        shut(app).await;
    }

    fn walk_files(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                out.extend(walk_files(&p));
            } else {
                out.push(p);
            }
        }
        out
    }

    /// Après suppression : aucun fichier dans les dossiers de l'application
    /// (bases, sauvegardes, journaux, configuration, verrou) et aucune
    /// entrée de coffre ; la confirmation native donne les volumes ; les
    /// éléments retirés sont listés ; les fichiers de l'utilisateur restent.
    #[tokio::test(flavor = "multi_thread")]
    async fn exf_dat_024_delete_all_leaves_no_file_and_no_vault_entry() {
        let w = populated().await;
        let user_file = w.user_dir().join("entree.jpg");
        std::fs::write(&user_file, b"pixels").unwrap();
        // Verrou d'instance tenu, comme par l'application.
        let lock = collabview_engine::instance::acquire(&w.data_dir()).unwrap();
        let vault = vault();
        // Sonde laissée par un arrêt brutal pendant la sonde du coffre.
        vault.insert(collabview_auth::PROBE_KEY, "sonde");
        let app = w.launch_with(backend(&vault));
        project_names(&app).await.unwrap();
        app.dialogs.answer(true);
        let out = app.svc.data_delete_all("r").await.unwrap();
        assert!(out.complete, "{out:?}");
        assert!(out.failed.is_empty());
        let q = app.dialogs.last_question();
        for volume in [
            "fichier(s) de base",
            "1 sauvegarde(s)",
            "1 journal(aux)",
            "2 fichier(s) de configuration",
            "3 entrée(s) du coffre",
        ] {
            assert!(q.contains(volume), "{volume} absent : {q}");
        }
        let kinds: Vec<&str> = out.removed.iter().map(|i| i.kind.as_str()).collect();
        for k in ["vault", "database", "backup", "log", "config", "lock"] {
            assert!(kinds.contains(&k), "{k} absent : {kinds:?}");
        }
        let informed = app.dialogs.informed.lock().unwrap().clone();
        assert_eq!(informed.len(), 1, "compte rendu natif");
        assert!(informed[0].message.contains("collabview.sqlite3"));
        assert!(
            vault.keys().is_empty(),
            "entrées du coffre : {:?}",
            vault.keys()
        );
        assert!(app.svc.data_wiped());
        // Plus de base : jamais recréée.
        assert!(project_names(&app).await.is_err());
        shut(app).await;
        drop(lock);
        assert!(
            !w.data_dir().exists(),
            "dossier de données : {:?}",
            tree(&w.data_dir())
        );
        assert!(
            !w.config_dir().exists(),
            "dossier de configuration : {:?}",
            tree(&w.config_dir())
        );
        assert!(user_file.exists(), "fichiers de l'utilisateur intacts");
    }

    /// Refus (ou retrait du refus) de lister `dir` pour Everyone.
    #[cfg(windows)]
    fn deny_listing(dir: &Path, deny: bool) {
        let mut c = std::process::Command::new("icacls");
        c.arg(dir);
        if deny {
            c.args(["/deny", "*S-1-1-0:(RD)"]);
        } else {
            c.args(["/remove:d", "*S-1-1-0"]);
        }
        let out = c.output().unwrap();
        assert!(out.status.success(), "icacls : {out:?}");
    }

    /// 03 §7 : le plan recalculé après la libération de la base échoue
    /// (journaux illisibles, refus d'ACL posé pendant la confirmation) :
    /// rien n'est supprimé (entrées du coffre comprises), `DATA_DELETE_FAILED`
    /// est rendu et l'application est rouverte (base utilisable, `wiped`
    /// levé).
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn exf_dat_024_plan_failure_after_release_deletes_nothing_and_reopens() {
        let w = populated().await;
        let vault = vault();
        let app = w.launch_with(backend(&vault));
        project_names(&app).await.unwrap();
        let hold = Arc::new(tokio::sync::Notify::new());
        *app.dialogs.hold.lock().unwrap() = Some(Arc::clone(&hold));
        app.dialogs.answer(true);
        let svc = Arc::clone(&app.svc);
        let deleting = tokio::spawn(async move { svc.data_delete_all("suppr").await });
        wait_until("confirmation ouverte", || {
            app.dialogs.asked.lock().unwrap().len() == 1
        })
        .await;
        let logs = w.data_dir().join("logs");
        deny_listing(&logs, true);
        hold.notify_one();
        let r = deleting.await.unwrap();
        deny_listing(&logs, false);
        let e = r.unwrap_err();
        assert_eq!(e.code, ErrorCode::DataDeleteFailed, "{e:?}");
        assert!(!app.svc.data_wiped());
        assert_eq!(vault.keys().len(), 2, "coffre touché : {:?}", vault.keys());
        assert!(w.data_dir().join(MAIN_FILE).exists());
        assert_eq!(
            project_names(&app).await.unwrap(),
            vec!["Image vers 3D".to_owned()]
        );
        shut(app).await;
    }

    fn p95(mut samples: Vec<f64>) -> f64 {
        samples.sort_by(f64::total_cmp);
        let i = ((samples.len() as f64) * 0.95).ceil() as usize;
        samples[i.saturating_sub(1).min(samples.len() - 1)]
    }

    /// ENF-CNC-005 : coffre bloqué (plus d'appels bloqués que de fils dans
    /// l'exécuteur, coffre libéré seulement après la mesure) → les
    /// commandes locales restent dans le budget IPC d'ENF-PERF-004 (p95 ≤
    /// 50 ms) : aucun appel au coffre n'occupe un fil de l'exécuteur.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn enf_cnc_005_blocked_vault_keeps_local_commands_within_ipc_budget() {
        let w = populated().await;
        let vault = Arc::new(FakeVault::new(
            collabview_testkit::vault::VaultMode::BlockUntilReleased,
        ));
        let app = w.launch_with(backend(&vault));
        project_names(&app).await.unwrap();
        let blocked: Vec<_> = (0..4)
            .map(|i| {
                let svc = Arc::clone(&app.svc);
                tokio::spawn(async move { svc.data_delete_all(&format!("bloque-{i}")).await })
            })
            .collect();
        wait_until("appels bloqués dans le coffre", || vault.calls() >= 4).await;
        let mut samples = Vec::new();
        for _ in 0..100 {
            let t = std::time::Instant::now();
            app.svc.settings_get("r").unwrap();
            project_names(&app).await.unwrap();
            app.svc.data_status("r").await.unwrap();
            samples.push(t.elapsed().as_secs_f64() * 1000.0 / 3.0);
        }
        let p = p95(samples);
        assert!(
            blocked.iter().all(|h| !h.is_finished()),
            "coffre libéré trop tôt"
        );
        vault.release();
        for h in blocked {
            // Coffre vide, aucune réponse programmée à la boîte : rien n'est
            // supprimé.
            let e = h.await.unwrap().unwrap_err();
            assert_eq!(e.code, ErrorCode::ConfirmUnavailable, "{e:?}");
        }
        assert!(
            p <= 50.0,
            "p95 des commandes locales, coffre bloqué : {p:.2} ms"
        );
        assert!(!app.svc.data_wiped());
        shut(app).await;
    }
}

// ------------------------------------------------- ENF-RES-006 (revue)
/// Restauration demandée, sauvegarde inutilisable : la base corrompue ne
/// doit pas avoir été mise de côté (sinon la réouverture suivante crée une
/// base vide que l'utilisateur n'a pas choisie).
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_restore_with_unusable_backup_leaves_corrupt_base_in_place() {
    let w = corrupt_world().await;
    let main = w.data_dir().join(MAIN_FILE);
    let corrupt = std::fs::read(&main).unwrap();
    let b = list_backups(&w.data_dir()).unwrap()[0].path.clone();
    let mut bb = std::fs::read(&b).unwrap();
    bb[..16].copy_from_slice(b"pas une base !!!");
    std::fs::write(&b, &bb).unwrap();
    let app = w.launch();
    app.dialogs.answer(true);
    let e = app
        .svc
        .data_recover(RecoveryActionView::RestoreLatest, "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::DbCorrupt, "{e:?}");
    assert!(
        main.exists(),
        "base corrompue déplacée alors que la restauration a échoué"
    );
    assert!(
        std::fs::read(&main).unwrap() == corrupt,
        "base corrompue remplacée alors que la restauration a échoué"
    );
    // Toujours à récupérer : rien n'a été choisi à la place de l'utilisateur.
    let status = app.svc.data_status("r").await.unwrap();
    assert!(status.recovery_needed, "{status:?}");
    assert_eq!(
        project_names(&app).await.unwrap_err().code,
        ErrorCode::DbCorrupt
    );
    shut(app).await;
}

// ------------------------------------------------ RÉFUTEUR, passe 2 (lot B)

/// Réfuteur, passe 2 : un export tient la base (sélecteur
/// ouvert) pendant la suppression confirmée ; `release_base` rend
/// `DB_LOCKED` et la suppression est refusée. L'application doit rester
/// utilisable : la base ne doit pas être laissée fermée (`DB_CLOSED`).
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_delete_refused_by_held_base_leaves_app_usable() {
    let w = World::new();
    let app = w.launch();
    project_names(&app).await.unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let svc = Arc::clone(&app.svc);
    let (e2, r2) = (Arc::clone(&entered), Arc::clone(&release));
    let exporting = tokio::spawn(async move {
        svc.data_export(
            move || async move {
                e2.notify_one();
                r2.notified().await;
                Ok(None)
            },
            "export",
        )
        .await
    });
    entered.notified().await;
    app.dialogs.answer(true);
    let e = app.svc.data_delete_all("suppr").await.unwrap_err();
    release.notify_one();
    exporting.await.unwrap().unwrap();
    assert_eq!(e.code, ErrorCode::DbLocked, "{e:?}");
    assert!(!app.svc.data_wiped());
    project_names(&app)
        .await
        .expect("application utilisable après la suppression refusée");
    shut(app).await;
}

/// Réfuteur, passe 2 : deux récupérations concurrentes.
/// « Repartir d'une base vide » est confirmé pendant qu'une restauration
/// aboutit ; la seconde doit être refusée (`RECOVERY_NOT_NEEDED`) et ne
/// jamais mettre de côté la base restaurée, saine.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_concurrent_recoveries_never_set_aside_the_restored_base() {
    let w = corrupt_world().await;
    let app = w.launch();
    let hold = Arc::new(tokio::sync::Notify::new());
    *app.dialogs.hold.lock().unwrap() = Some(Arc::clone(&hold));
    app.dialogs.answer(true);
    app.dialogs.answer(true);
    let svc = Arc::clone(&app.svc);
    let empty = tokio::spawn(async move {
        svc.data_recover(RecoveryActionView::StartEmpty, "vide")
            .await
    });
    wait_until("première boîte ouverte", || {
        app.dialogs.asked.lock().unwrap().len() == 1
    })
    .await;
    // La première réponse programmée va à la première boîte : on la garde
    // pour elle en la consommant dans l'ordre.
    let restored = app
        .svc
        .data_recover(RecoveryActionView::RestoreLatest, "restaurer")
        .await
        .unwrap();
    assert!(restored.restored_from.is_some());
    w.clock.advance(Duration::from_secs(1));
    hold.notify_one();
    let second = empty.await.unwrap();
    let names = project_names(&app).await.unwrap();
    assert_eq!(names, vec!["Veille".to_owned()], "{second:?}");
    assert_eq!(
        second.map(|_| ()).unwrap_err().code,
        ErrorCode::RecoveryNotNeeded
    );
    shut(app).await;
}

/// Base qui s'ouvre mais dont `quick_check` échoue (dernière page abîmée) :
/// récupération proposée alors que la base est ouverte.
async fn damaged_page_world() -> World {
    let w = World::new();
    let store = w.open_store().await;
    for i in 0..300 {
        project(&store, &format!("Projet {i:03} {}", "x".repeat(100))).await;
    }
    close(store).await;
    let main = w.data_dir().join(MAIN_FILE);
    let mut bytes = std::fs::read(&main).unwrap();
    let n = bytes.len();
    for b in &mut bytes[n - 4096..] {
        *b = 0xA5;
    }
    std::fs::write(&main, &bytes).unwrap();
    w
}

/// ENF-RES-006 : récupération confirmée pendant qu'un export tient la base
/// (sélecteur ouvert) : `DB_LOCKED`, et l'application reste utilisable
/// (base en place, jamais laissée fermée `DB_CLOSED`) ; la récupération
/// reste proposée et aboutit ensuite.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_recover_refused_by_held_base_leaves_app_usable() {
    let w = damaged_page_world().await;
    let app = w.launch();
    let summary = app.svc.run_maintenance("r").await.unwrap();
    assert_eq!(summary.integrity, IntegrityView::Corrupt, "{summary:?}");
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let svc = Arc::clone(&app.svc);
    let (e2, r2) = (Arc::clone(&entered), Arc::clone(&release));
    let exporting = tokio::spawn(async move {
        svc.data_export(
            move || async move {
                e2.notify_one();
                r2.notified().await;
                Ok(None)
            },
            "export",
        )
        .await
    });
    entered.notified().await;
    app.dialogs.answer(true);
    let e = app
        .svc
        .data_recover(RecoveryActionView::StartEmpty, "vide")
        .await
        .unwrap_err();
    release.notify_one();
    exporting.await.unwrap().unwrap();
    assert_eq!(e.code, ErrorCode::DbLocked, "{e:?}");
    assert!(w.data_dir().join(MAIN_FILE).exists());
    let status = app.svc.data_status("r").await.unwrap();
    assert!(
        status.open_error.is_none(),
        "base laissée fermée : {status:?}"
    );
    assert!(status.recovery_needed, "{status:?}");
    app.dialogs.answer(true);
    app.svc
        .data_recover(RecoveryActionView::StartEmpty, "vide")
        .await
        .unwrap();
    assert_eq!(project_names(&app).await.unwrap(), Vec::<String>::new());
    shut(app).await;
}
