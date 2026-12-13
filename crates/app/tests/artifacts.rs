//! Artefacts et confidentialité par les services de l'application (jalon 5,
//! lot C : 07 §5, 03 §2 et §6, 09 §5), sur une **vraie** base SQLite
//! temporaire et un faux runtime en mémoire (`MemSessions` de testkit) :
//! boîtes natives simulées, aucun accès réseau, rien d'écrit hors d'un
//! dossier temporaire (ENF-TST-004), horloge simulée.
//!
//! Le run est amené en `collecting` directement en base : son lancement
//! réel arrive au lot B. Un test qui ne prouve qu'une partie d'un critère
//! est nommé `partial_*` (12 §2).

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use collabview_app::error::ErrorCode;
use collabview_app::notices::Notices;
use collabview_app::pilot_host::{
    DialogLang, DialogPresenter, DialogText, ExitChoice, NativeConfirm, SharedLang,
};
use collabview_app::services::{AppServices, Backend, PilotInit, ServicesInit};
use collabview_colab::ClientConfig;
use collabview_core::colab::{ConnectionInfo, RemoteRuntime, RuntimeSpecKey, Shape, Variant};
use collabview_core::confirm::{ConfirmError, ConfirmRequest};
use collabview_core::cost::CuRate;
use collabview_core::expiry::ClockSkewCell;
use collabview_core::gateway::{
    Bytes, BytesSource, ControlReply, ControlSnippet, DownloadSink, GatewayError, KernelId,
    ProgressSink, RemoteEntry, RemotePath, UploadSource,
};
use collabview_core::guard::GuardEventKind;
use collabview_core::ports::{Clock, RuntimeSession, RuntimeSessionFactory, UserConfirm};
use collabview_core::repo::{
    ArtifactRepo, ArtifactState, FailureReason, GuardEventRepo, NewProject, NewPrompt, NewRun,
    ProjectId, ProjectPatch, ProjectRepo, PromptKind, PromptRepo, RunId, RunKind, RunRepo,
    RunTransition, RuntimeRecord, RuntimeRepo,
};
use collabview_core::runtime::Origin;
use collabview_core::state::{RunState, RuntimeState};
use collabview_core::{RuntimeId, RuntimeName, SecretString};
use collabview_engine::collect::{self, CollectError, CollectTarget, LocalVolume, OutputVolume};
use collabview_engine::config;
use collabview_engine::privacy;
use collabview_engine::runtime::RuntimeSupervisor;
use collabview_store::Storage;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use collabview_testkit::pilot::{MemColab, MemSessions};

const RT: &str = "cv-abcdefgh-01kc0000000000000000000000";
/// Hôte du faux runtime en mémoire.
const HOST: &str = "rt1";

// ------------------------------------------------------------ harnais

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

struct World {
    dir: tempfile::TempDir,
    clock: SimClock,
}

struct App {
    svc: Arc<AppServices>,
    dialogs: Arc<Dialogs>,
    notices: Arc<Notices>,
}

/// Données préparées en base : projet, run amené en `collecting`.
struct Prepared {
    project: ProjectId,
    run: RunId,
    output_dir: PathBuf,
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

    fn output_dir(&self) -> PathBuf {
        self.dir.path().join("utilisateur").join("sorties")
    }

    fn launch(&self) -> App {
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
            backend: Backend::NoServices,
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

    async fn close(store: Storage) {
        tokio::task::spawn_blocking(move || store.close())
            .await
            .unwrap()
            .unwrap();
    }

    /// Projet (sensible ou non) avec dossier de sortie, runtime `ready`,
    /// et `runs` runs ; le premier est amené en `collecting`.
    async fn prepare(&self, sensitive: bool, runs: usize) -> (Prepared, Vec<RunId>) {
        std::fs::create_dir_all(self.output_dir()).unwrap();
        let store = self.open_store().await;
        let p = ProjectRepo::create(
            &store,
            NewProject {
                name: "Image vers 3D".to_owned(),
                description: String::new(),
                sensitive,
                output_dir: Some(self.output_dir().to_str().unwrap().to_owned()),
            },
        )
        .await
        .unwrap();
        let (prompt, _) = PromptRepo::create(
            &store,
            NewPrompt {
                project_id: p.id.clone(),
                title: "code".to_owned(),
                kind: PromptKind::Code,
                body: "print(1)".to_owned(),
                params_schema: "{}".to_owned(),
            },
        )
        .await
        .unwrap();
        let now = self.clock.now();
        let rt = RuntimeId::parse(RT).unwrap();
        RuntimeRepo::insert(
            &store,
            RuntimeRecord {
                id: rt.clone(),
                origin: Origin::App,
                key: RuntimeSpecKey {
                    variant: Variant::Gpu,
                    accelerator: "T4".to_owned(),
                    shape: Shape::Standard,
                },
                request_id: Some(uuid::Uuid::from_u128(1)),
                operation_name: None,
                state: RuntimeState::Ready,
                stop_reason: None,
                requested_at: Some(now),
                first_seen_at: now,
                ready_at: Some(now),
                stopped_at: None,
                last_activity_at: now,
                rate: Some(CuRate::new(1.24).unwrap()),
                confirmed_expensive: false,
                session_cap_cu: None,
                stopping_since: None,
            },
        )
        .await
        .unwrap();
        let mut ids = Vec::new();
        for _ in 0..runs.max(1) {
            let r = RunRepo::create(
                &store,
                NewRun {
                    project_id: p.id.clone(),
                    prompt_id: prompt.id.clone(),
                    prompt_version: 1,
                    runtime_id: rt.clone(),
                    kind: RunKind::Main,
                    executor: None,
                    params_json: "{}".to_owned(),
                    inputs: Vec::new(),
                },
            )
            .await
            .unwrap();
            ids.push(r.id);
        }
        for (from, to) in [
            (RunState::Pending, RunState::Uploading),
            (RunState::Uploading, RunState::Running),
            (RunState::Running, RunState::Collecting),
        ] {
            RunRepo::transition(&store, &ids[0], arc(from, to))
                .await
                .unwrap();
        }
        Self::close(store).await;
        (
            Prepared {
                project: p.id,
                run: ids[0].clone(),
                output_dir: self.output_dir(),
            },
            ids,
        )
    }

    /// Amène un autre run `pending` en `collecting`, directement en base.
    async fn to_collecting(&self, run: &RunId) {
        let store = self.open_store().await;
        for (from, to) in [
            (RunState::Pending, RunState::Uploading),
            (RunState::Uploading, RunState::Running),
            (RunState::Running, RunState::Collecting),
        ] {
            RunRepo::transition(&store, run, arc(from, to))
                .await
                .unwrap();
        }
        Self::close(store).await;
    }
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
    tokio::time::sleep(Duration::from_millis(100)).await;
}

fn arc(from: RunState, to: RunState) -> RunTransition {
    RunTransition {
        from,
        to,
        failure_reason: None,
        exit_code: None,
        started_at: None,
        ended_at: None,
        estimated_cu: None,
    }
}

/// SHA-256 hexadécimal (empreinte calculée par le moteur, EXF-PRJ-005).
fn sha(data: &[u8]) -> String {
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), data).unwrap();
    collabview_engine::inputs::fingerprint(f.path())
        .unwrap()
        .sha256
}

fn run_dir(run: &RunId) -> String {
    format!("content/collabview/runs/{}", run.as_str())
}

/// Faux runtime : fichiers de `out/` et `manifest.json`.
struct Remote {
    sessions: MemSessions,
    session: Arc<dyn RuntimeSession>,
}

impl Remote {
    fn new() -> Self {
        let sessions = MemSessions::new();
        let session = sessions
            .open(&ConnectionInfo {
                url: SecretString::new(format!("https://{HOST}.fake.colab.dev")),
                token: SecretString::new("jeton".to_owned()),
                expire_time: test_epoch(),
            })
            .unwrap();
        Self { sessions, session }
    }

    fn put_out(&self, run: &RunId, rel: &str, content: &[u8]) {
        self.sessions
            .put_file(HOST, &format!("{}/out/{rel}", run_dir(run)), content);
    }

    fn put(&self, run: &RunId, rel: &str, content: &[u8]) {
        self.sessions
            .put_file(HOST, &format!("{}/{rel}", run_dir(run)), content);
    }

    /// Manifeste : `(chemin, taille, empreinte)`.
    fn manifest(&self, run: &RunId, entries: &[(&str, u64, String)]) {
        let items: Vec<serde_json::Value> = entries
            .iter()
            .map(|(p, s, h)| serde_json::json!({"path": p, "size": s, "sha256": h}))
            .collect();
        self.put(
            run,
            "manifest.json",
            serde_json::to_string(&items).unwrap().as_bytes(),
        );
    }

    fn file(&self, run: &RunId, rel: &str) -> Option<Vec<u8>> {
        self.sessions.file(HOST, &format!("{}/{rel}", run_dir(run)))
    }
}

/// Tous les fichiers sous `root`, chemins relatifs, triés.
fn tree(root: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p.strip_prefix(base).unwrap();
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    if root.exists() {
        walk(root, root, &mut out);
    }
    out.sort();
    out
}

// ------------------------------------------------------------ EXF-ART-001

/// EXF-ART-001 : manifeste de 3 fichiers, un avec une empreinte fausse →
/// 2 `verified`, 1 `corrupt`, run `failed` (`artifact_corrupt`) ; le fichier
/// corrompu n'est pas laissé sur le disque, aucun `.part` ne reste.
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_001_one_wrong_hash_gives_two_verified_one_corrupt_and_run_failed() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.put_out(&p.run, "sous/b.obj", b"BBBB");
    remote.put_out(&p.run, "c.png", b"CCCCC");
    remote.manifest(
        &p.run,
        &[
            ("a.stl", 3, sha(b"AAA")),
            ("sous/b.obj", 4, sha(b"BBBB")),
            ("c.png", 5, sha(b"autre contenu")),
        ],
    );
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert!(
        got.cleanup.is_none(),
        "projet non sensible : aucun nettoyage"
    );
    let report = got.outcome.as_ref().unwrap();
    let states: Vec<(&str, ArtifactState)> = report
        .artifacts
        .iter()
        .map(|a| (a.remote_path.as_str(), a.state))
        .collect();
    assert_eq!(
        states,
        [
            ("a.stl", ArtifactState::Verified),
            ("c.png", ArtifactState::Corrupt),
            ("sous/b.obj", ArtifactState::Verified),
        ]
    );
    assert_eq!(got.failure_reason(), Some(FailureReason::ArtifactCorrupt));
    let corrupt = &report.artifacts[1];
    assert_eq!(corrupt.sha256.as_deref(), Some(sha(b"CCCCC").as_str()));
    assert_eq!(corrupt.local_path, None);
    let run_local = p.output_dir.join(p.run.as_str());
    assert_eq!(tree(&run_local), ["a.stl", "sous/b.obj"]);
    assert_eq!(std::fs::read(run_local.join("a.stl")).unwrap(), b"AAA");
    assert_eq!(
        report.artifacts[0].local_path.as_deref(),
        Some(run_local.join("a.stl").to_str().unwrap())
    );
    shut(app).await;

    // `collect_run` applique le verdict (revue du lot C) : collecting →
    // failed (`artifact_corrupt`), relu en base.
    assert_eq!(got.run.state, RunState::Failed);
    let store = w.open_store().await;
    let run = RunRepo::get(&store, &p.run).await.unwrap();
    assert_eq!(run, got.run);
    assert_eq!(run.state, RunState::Failed);
    assert_eq!(run.failure_reason, Some(FailureReason::ArtifactCorrupt));
    let rows = ArtifactRepo::list_by_run(&store, &p.run).await.unwrap();
    assert_eq!(rows, report.artifacts, "état relu en base");
    World::close(store).await;
}

/// EXF-ART-001, succès : tous vérifiés → aucun motif d'échec ; un manifeste
/// vide (aucun fichier produit) est aussi un succès.
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_001_all_verified_or_empty_manifest_is_success() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.manifest(&p.run, &[]);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), None);
    assert!(got.outcome.unwrap().artifacts.is_empty());
    shut(app).await;
}

/// EXF-ART-001, consigne du lot C : le dossier de sortie qui disparaît
/// pendant la collecte donne une erreur explicite (`OutputDirMissing`), et
/// le dossier n'est jamais recréé ; absent dès le début (autre run), idem.
/// Dans les deux cas le run reçoit son verdict (`failed`/`download_error`).
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_001_output_dir_vanishing_during_collection_is_an_explicit_error() {
    let w = World::new();
    let (p, ids) = w.prepare(false, 2).await;
    w.to_collecting(&ids[1]).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.put_out(&p.run, "b.stl", b"BBB");
    remote.manifest(
        &p.run,
        &[("a.stl", 3, sha(b"AAA")), ("b.stl", 3, sha(b"BBB"))],
    );
    // Le dossier de sortie est supprimé pendant la collecte, entre la
    // publication de `a.stl` et l'ouverture du `.part` de `b.stl` (contrôle
    // d'espace libre de `b.stl`, 3e appel du volume). 2e revue du lot C :
    // sous Windows, il ne peut plus disparaître pendant qu'un `.part` est
    // ouvert (pas de `FILE_SHARE_DELETE`) ; le déclencheur était le premier
    // octet lu de `b.stl`.
    let vanishing = VanishingVolume {
        dir: p.output_dir.clone(),
        calls: AtomicUsize::new(0),
        at: 3,
    };
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &vanishing, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(
        got.outcome.as_ref().unwrap_err(),
        &CollectError::OutputDirMissing
    );
    assert_eq!(got.failure_reason(), Some(FailureReason::DownloadError));
    assert_eq!(got.run.state, RunState::Failed);
    assert_eq!(
        got.refusal("t").map(|e| e.code),
        Some(ErrorCode::OutputDirMissing)
    );
    assert!(!p.output_dir.exists(), "jamais recréé");

    // Absent dès le début (autre run).
    let again = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, ids[1].as_str(), "t")
        .await
        .unwrap();
    assert_eq!(again.outcome.unwrap_err(), CollectError::OutputDirMissing);
    assert_eq!(again.run.state, RunState::Failed);
    assert_eq!(again.run.failure_reason, Some(FailureReason::DownloadError));
    assert!(!p.output_dir.exists());
    shut(app).await;

    // Aucun artefact laissé « en cours » après l'arrêt de la collecte.
    let store = w.open_store().await;
    let rows = ArtifactRepo::list_by_run(&store, &p.run).await.unwrap();
    let states: Vec<ArtifactState> = rows.iter().map(|a| a.state).collect();
    assert_eq!(states, [ArtifactState::Verified, ArtifactState::Failed]);
    World::close(store).await;
}

/// Volume réel dont le dossier de sortie disparaît au `at`-ième contrôle
/// d'espace libre.
struct VanishingVolume {
    dir: PathBuf,
    calls: AtomicUsize,
    at: usize,
}

#[async_trait]
impl OutputVolume for VanishingVolume {
    async fn available_bytes(&self, dir: &Path) -> std::io::Result<u64> {
        if self.calls.fetch_add(1, Ordering::SeqCst) + 1 == self.at {
            std::fs::remove_dir_all(&self.dir).unwrap();
            return Ok(u64::MAX);
        }
        LocalVolume.available_bytes(dir).await
    }
    async fn mark_provenance(&self, path: &Path) -> std::io::Result<()> {
        LocalVolume.mark_provenance(path).await
    }
}

/// EXF-ART-001 : manifeste absent ou illisible → erreur explicite, jamais un
/// succès ; illisible → `artifact_corrupt`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_001_missing_or_malformed_manifest_fails_explicitly() {
    let w = World::new();
    let (p, ids) = w.prepare(false, 2).await;
    w.to_collecting(&ids[1]).await;
    let remote = Remote::new();
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(
        got.outcome.as_ref().unwrap_err(),
        &CollectError::ManifestMissing
    );
    assert_eq!(got.failure_reason(), Some(FailureReason::DownloadError));
    assert_eq!(got.run.state, RunState::Failed);
    remote.put(&ids[1], "manifest.json", b"[{\"path\": \"a\"");
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, ids[1].as_str(), "t")
        .await
        .unwrap();
    assert!(matches!(
        got.outcome.as_ref().unwrap_err(),
        CollectError::ManifestInvalid(_)
    ));
    assert_eq!(got.failure_reason(), Some(FailureReason::ArtifactCorrupt));
    assert_eq!(got.run.failure_reason, Some(FailureReason::ArtifactCorrupt));
    shut(app).await;
}

// ------------------------------------------------------------ EXF-ART-002

/// EXF-ART-002 : fichier présent dans `out/` mais absent du manifeste →
/// signalé, non téléchargé ; l'inverse → artefact `failed`.
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_002_unlisted_file_reported_not_downloaded_and_missing_file_failed() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.put_out(&p.run, "cache/poids.bin", b"secret");
    remote.manifest(
        &p.run,
        &[("a.stl", 3, sha(b"AAA")), ("absent.stl", 3, sha(b"XYZ"))],
    );
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    let report = got.outcome.as_ref().unwrap();
    assert_eq!(report.unlisted, ["cache/poids.bin"]);
    let states: Vec<(&str, ArtifactState)> = report
        .artifacts
        .iter()
        .map(|a| (a.remote_path.as_str(), a.state))
        .collect();
    assert_eq!(
        states,
        [
            ("a.stl", ArtifactState::Verified),
            ("absent.stl", ArtifactState::Failed)
        ]
    );
    assert_eq!(got.failure_reason(), Some(FailureReason::DownloadError));
    assert_eq!(tree(&p.output_dir.join(p.run.as_str())), ["a.stl"]);
    shut(app).await;
}

// ------------------------------------------------------------ EXF-DAT-004

/// EXF-DAT-004 : taille et SHA-256 calculés localement ; empreinte
/// distante falsifiée ou taille annoncée fausse (fichier plus court ou plus
/// long) → `corrupt`, empreinte locale enregistrée, erreur visible
/// (`artifact_corrupt`).
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_004_forged_remote_fingerprint_marks_artifact_corrupt() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "ok.bin", b"12345");
    remote.put_out(&p.run, "court.bin", b"123");
    remote.put_out(&p.run, "long.bin", b"1234567");
    remote.put_out(&p.run, "forge.bin", b"12345");
    remote.manifest(
        &p.run,
        &[
            ("ok.bin", 5, sha(b"12345")),
            // Même taille, empreinte distante falsifiée.
            ("forge.bin", 5, sha(b"54321")),
            // Taille annoncée plus grande que le fichier.
            ("court.bin", 5, sha(b"123")),
            // Fichier plus long que l'annonce, préfixe conforme.
            ("long.bin", 5, sha(b"12345")),
        ],
    );
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    let report = got.outcome.as_ref().unwrap();
    for a in &report.artifacts {
        let want = if a.remote_path == "ok.bin" {
            ArtifactState::Verified
        } else {
            ArtifactState::Corrupt
        };
        assert_eq!(a.state, want, "{}", a.remote_path);
        assert!(a.sha256.is_some(), "empreinte locale enregistrée");
        assert_eq!(a.size_bytes, 5);
    }
    assert_eq!(got.failure_reason(), Some(FailureReason::ArtifactCorrupt));
    assert_eq!(tree(&p.output_dir.join(p.run.as_str())), ["ok.bin"]);
    shut(app).await;
}

// ------------------------------------------------------------ EXF-ART-003

/// EXF-ART-003 (de bout en bout dans le moteur) : un manifeste hostile
/// n'écrit rien hors de `<sortie>/<run_id>/` ; chemins refusés → `failed` ;
/// collision de casse → suffixe.
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_003_hostile_manifest_never_writes_outside_the_run_dir() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let hostile = [
        "../../evade.txt",
        "C:x",
        "NUL.txt",
        "a.txt:flux",
        "a.",
        "/etc/passwd",
        "x\\..\\..\\y",
    ];
    let mut entries: Vec<(&str, u64, String)> = Vec::new();
    for h in hostile {
        remote.put_out(&p.run, h, b"!");
        entries.push((h, 1, sha(b"!")));
    }
    remote.put_out(&p.run, "A.txt", b"grand");
    remote.put_out(&p.run, "a.txt", b"petit");
    entries.push(("A.txt", 5, sha(b"grand")));
    entries.push(("a.txt", 5, sha(b"petit")));
    remote.manifest(&p.run, &entries);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    let report = got.outcome.as_ref().unwrap();
    assert_eq!(report.refused.len(), hostile.len());
    for a in &report.artifacts {
        let want = if a.remote_path.eq_ignore_ascii_case("a.txt") {
            ArtifactState::Verified
        } else {
            ArtifactState::Failed
        };
        assert_eq!(a.state, want, "{}", a.remote_path);
    }
    // Rien hors du dossier du run, dans tout le dossier temporaire du test
    // (hors base et configuration).
    let root = w.dir.path().join("utilisateur");
    let all = tree(&root);
    let prefix = format!("sorties/{}/", p.run.as_str());
    assert!(all.iter().all(|f| f.starts_with(&prefix)), "{all:?}");
    let names = tree(&p.output_dir.join(p.run.as_str()));
    assert_eq!(names, ["A.txt", "a (1).txt"]);
    let small = report
        .artifacts
        .iter()
        .find(|a| a.remote_path == "a.txt")
        .unwrap();
    assert_eq!(
        std::fs::read(small.local_path.as_ref().unwrap()).unwrap(),
        b"petit"
    );
    shut(app).await;
}

// ------------------------------------------------------------ EXF-ART-004

/// EXF-ART-004 : fichier local `a.stl` existant → nouvel artefact écrit
/// `a (1).stl`, l'original intact.
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_004_existing_local_file_is_never_overwritten() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let run_local = p.output_dir.join(p.run.as_str());
    std::fs::create_dir_all(&run_local).unwrap();
    std::fs::write(run_local.join("a.stl"), b"original").unwrap();
    std::fs::write(run_local.join("a (1).stl"), b"autre original").unwrap();
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"nouveau");
    remote.manifest(&p.run, &[("a.stl", 7, sha(b"nouveau"))]);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    let a = &got.outcome.as_ref().unwrap().artifacts[0];
    assert_eq!(a.state, ArtifactState::Verified);
    assert_eq!(
        a.local_path.as_deref(),
        Some(run_local.join("a (2).stl").to_str().unwrap())
    );
    assert_eq!(std::fs::read(run_local.join("a.stl")).unwrap(), b"original");
    assert_eq!(
        std::fs::read(run_local.join("a (1).stl")).unwrap(),
        b"autre original"
    );
    assert_eq!(
        std::fs::read(run_local.join("a (2).stl")).unwrap(),
        b"nouveau"
    );
    shut(app).await;
}

// ------------------------------------------------------------ EXF-ART-005, 006

/// EXF-ART-005 (partie moteur ; boutons et e2e : lot D) : « télécharger de
/// nouveau » écrit une nouvelle copie vérifiée, sans écraser la première.
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_005_redownload_writes_a_new_verified_copy() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.manifest(&p.run, &[("a.stl", 3, sha(b"AAA"))]);
    let store = w.open_store().await;
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let report = collect::collect(&*remote.session, &store, &LocalVolume, &target)
        .await
        .unwrap();
    let id = report.artifacts[0].id.clone();
    let again = collect::redownload(&*remote.session, &store, &LocalVolume, &target, &id)
        .await
        .unwrap();
    assert_eq!(again.state, ArtifactState::Verified);
    assert_eq!(
        tree(&p.output_dir.join(p.run.as_str())),
        ["a (1).stl", "a.stl"]
    );
    // Artefact d'un autre run : refusé.
    let other = CollectTarget {
        run_id: RunId::parse("01kc0000000000000000000099").unwrap(),
        output_dir: p.output_dir.clone(),
    };
    assert_eq!(
        collect::redownload(&*remote.session, &store, &LocalVolume, &other, &id)
            .await
            .unwrap_err(),
        CollectError::UnknownArtifact
    );
    World::close(store).await;
}

/// EXF-ART-006 (partie moteur ; bouton : lot D) : téléchargement du journal
/// complet → taille = `output_bytes_seen`, sous un nom libre ; journal
/// distant plus court → erreur explicite.
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_006_full_output_log_has_output_bytes_seen_size() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let log: Vec<u8> = (0..20_000u32).flat_map(|i| i.to_le_bytes()).collect();
    remote.put(&p.run, "output.log", &log);
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let seen = 70_000u64;
    let path = collect::download_output_log(&*remote.session, &LocalVolume, &target, seen)
        .await
        .unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), seen);
    assert_eq!(std::fs::read(&path).unwrap(), &log[..70_000]);
    let second = collect::download_output_log(&*remote.session, &LocalVolume, &target, seen)
        .await
        .unwrap();
    assert!(second.ends_with("output (1).log"), "{second:?}");
    assert_eq!(
        collect::download_output_log(&*remote.session, &LocalVolume, &target, 80_001)
            .await
            .unwrap_err(),
        CollectError::LogShorter {
            expected: 80_001,
            got: 80_000
        }
    );
}

// ------------------------------------------------------------ EXF-ART-007

/// EXF-ART-007 (Windows) : après téléchargement, le flux `Zone.Identifier`
/// porte `ZoneId=3`, y compris pour le journal complet.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_007_downloaded_artifact_carries_zone_identifier() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "outil.exe", b"MZ");
    remote.manifest(&p.run, &[("outil.exe", 2, sha(b"MZ"))]);
    remote.put(&p.run, "output.log", b"journal");
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    let a = &got.outcome.as_ref().unwrap().artifacts[0];
    assert_eq!(a.state, ArtifactState::Verified);
    let stream = format!("{}:Zone.Identifier", a.local_path.as_ref().unwrap());
    assert_eq!(
        std::fs::read_to_string(stream).unwrap(),
        "[ZoneTransfer]\r\nZoneId=3\r\n"
    );
    let log = collect::download_output_log(
        &*remote.session,
        &LocalVolume,
        &CollectTarget {
            run_id: p.run.clone(),
            output_dir: p.output_dir.clone(),
        },
        7,
    )
    .await
    .unwrap();
    let mut s = log.into_os_string();
    s.push(":Zone.Identifier");
    assert!(
        std::fs::read_to_string(PathBuf::from(s))
            .unwrap()
            .contains("ZoneId=3")
    );
    shut(app).await;
}

/// EXF-ART-007 (Linux) : aucune marque (pas de mécanisme standard, 09 §3)
/// et aucun fichier parasite à côté de l'artefact.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn exf_art_007_no_provenance_mark_on_linux() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "outil", b"ELF");
    remote.manifest(&p.run, &[("outil", 3, sha(b"ELF"))]);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), None);
    assert_eq!(tree(&p.output_dir.join(p.run.as_str())), ["outil"]);
    shut(app).await;
}

// ------------------------------------------------------------ EXF-DAT-022

fn db_bytes(data_dir: &Path) -> u64 {
    ["collabview.sqlite3", "collabview.sqlite3-wal"]
        .iter()
        .map(|f| std::fs::metadata(data_dir.join(f)).map_or(0, |m| m.len()))
        .sum()
}

/// EXF-DAT-022 : téléchargement de 100 Mio → `collabview.sqlite3` (et son
/// WAL) augmenté de moins de 1 Mio ; aucune colonne BLOB dans la base
/// principale.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_022_100_mib_download_grows_main_db_by_less_than_1_mib() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let big: Vec<u8> = (0..100u32 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let h = sha(&big);
    remote.put_out(&p.run, "gros.bin", &big);
    remote.manifest(&p.run, &[("gros.bin", big.len() as u64, h)]);
    drop(big);
    let app = w.launch();
    // Base ouverte (migrations faites) avant la mesure.
    app.svc
        .stop_offer_after_run(p.run.as_str(), "t")
        .await
        .unwrap();
    let before = db_bytes(&w.data_dir());
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), None);
    let after = db_bytes(&w.data_dir());
    assert!(
        after.saturating_sub(before) < 1024 * 1024,
        "base augmentée de {} octets",
        after - before
    );
    let local = p.output_dir.join(p.run.as_str()).join("gros.bin");
    assert_eq!(std::fs::metadata(local).unwrap().len(), 100 * 1024 * 1024);
    shut(app).await;

    let db = rusqlite::Connection::open_with_flags(
        w.data_dir().join("collabview.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(tables.iter().any(|t| t == "artifact"));
    for t in &tables {
        let types: Vec<String> = db
            .prepare(&format!("SELECT type FROM pragma_table_info('{t}')"))
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            types.iter().all(|ty| !ty.eq_ignore_ascii_case("BLOB")),
            "colonne BLOB dans {t}"
        );
    }
}

// ------------------------------------------------------------ ENF-PRIV-004

/// ENF-PRIV-004 : projet `sensitive`, premier envoi → boîte native ; refus →
/// `NOT_CONFIRMED` et **aucune requête** au faux runtime ; accord →
/// enregistré, envoi possible, plus demandé pour ce projet. Un projet non
/// sensible n'est jamais questionné.
#[tokio::test(flavor = "multi_thread")]
async fn enf_priv_004_refusal_sends_nothing_and_consent_is_recorded_once() {
    let w = World::new();
    let (p, _) = w.prepare(true, 1).await;
    let remote = Remote::new();
    let counting = Arc::new(Hooked {
        inner: Arc::clone(&remote.session),
        on_download: None,
        fail_delete: false,
        uploads: AtomicUsize::new(0),
        lie_on: None,
    });
    let sup = supervisor(&w, &counting);
    let app = w.launch();
    let permit = |app: &App| {
        let svc = Arc::clone(&app.svc);
        let project = p.project.clone();
        async move { svc.upload_permit(project.as_str(), "t").await }
    };

    app.dialogs.answers.lock().unwrap().push_back(false);
    let err = permit(&app).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotConfirmed);
    assert_eq!(counting.uploads.load(Ordering::SeqCst), 0);
    assert_eq!(remote.sessions.requests(), 0, "aucune requête au runtime");
    assert_eq!(app.dialogs.asked.lock().unwrap().len(), 1);
    let message = app.dialogs.asked.lock().unwrap()[0].message.clone();
    assert!(message.contains("Image vers 3D"), "{message}");
    assert!(message.contains("Google"), "{message}");

    app.dialogs.answers.lock().unwrap().push_back(true);
    let first = permit(&app).await.unwrap();
    assert!(first.asked(), "boîte montrée");
    // Accord enregistré : plus demandé.
    let second = permit(&app).await.unwrap();
    assert!(!second.asked(), "plus de boîte");
    assert_eq!(app.dialogs.asked.lock().unwrap().len(), 2);
    shut(app).await;

    // Ce que fait le lancement d'un run (lot B) : un permis par fichier,
    // consommé par l'envoi.
    let store = w.open_store().await;
    for (permit, name) in [(first, "photo.jpg"), (second, "masque.png")] {
        privacy::upload_with_permit(
            &sup,
            &store,
            &store,
            permit,
            privacy::UploadRequest {
                run: p.run.clone(),
                name: name.to_owned(),
                source: pixels(),
                progress: Arc::new(|_| {}),
            },
        )
        .await
        .unwrap();
    }
    assert_eq!(counting.uploads.load(Ordering::SeqCst), 2);
    assert_eq!(
        remote.file(&p.run, "in/photo.jpg").as_deref(),
        Some(&b"pixels"[..])
    );
    let project = ProjectRepo::get(&store, &p.project).await.unwrap();
    assert_eq!(project.upload_consent_at, Some(w.clock.now()));
    World::close(store).await;

    // Projet non sensible : jamais questionné.
    let w2 = World::new();
    let (p2, _) = w2.prepare(false, 1).await;
    let app = w2.launch();
    let permit = app
        .svc
        .upload_permit(p2.project.as_str(), "t")
        .await
        .unwrap();
    assert!(!permit.asked());
    assert!(app.dialogs.asked.lock().unwrap().is_empty());
    shut(app).await;
}

/// ENF-PRIV-004 : boîte impossible à ouvrir → `CONFIRM_UNAVAILABLE`, aucun
/// accord enregistré (jamais une réponse supposée).
#[tokio::test(flavor = "multi_thread")]
async fn enf_priv_004_unavailable_dialog_records_nothing() {
    let w = World::new();
    let (p, _) = w.prepare(true, 1).await;
    let app = w.launch();
    // Aucune réponse programmée : la boîte « ne s'ouvre pas ».
    let err = app
        .svc
        .upload_permit(p.project.as_str(), "t")
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ConfirmUnavailable);
    shut(app).await;
    let store = w.open_store().await;
    assert_eq!(
        ProjectRepo::get(&store, &p.project)
            .await
            .unwrap()
            .upload_consent_at,
        None
    );
    World::close(store).await;
}

// ------------------------------------------------------------ ENF-PRIV-003

/// ENF-PRIV-003 : projet `sensitive`, artefacts vérifiés → `in/` et `out/`
/// absents du runtime après la collecte ; échec simulé de la suppression →
/// bandeau `REMOTE_CLEANUP_FAILED` et `GuardEvent` `remote_cleanup_failed`
/// (détail `run_id`, `error`).
#[tokio::test(flavor = "multi_thread")]
async fn enf_priv_003_remote_files_removed_after_run_and_failure_raises_banner() {
    let w = World::new();
    let (p, ids) = w.prepare(true, 2).await;
    let remote = Remote::new();
    remote.put(&p.run, "in/photo.jpg", b"pixels");
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.manifest(&p.run, &[("a.stl", 3, sha(b"AAA"))]);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), None);
    let cleanup = got.cleanup.unwrap().unwrap();
    assert!(!cleanup.kept_out);
    assert_eq!(remote.file(&p.run, "in/photo.jpg"), None);
    assert_eq!(remote.file(&p.run, "out/a.stl"), None);
    let cleanup_notice = |app: &App| {
        app.notices
            .snapshot()
            .into_iter()
            .filter(|n| n.code == ErrorCode::RemoteCleanupFailed)
            .collect::<Vec<_>>()
    };
    assert!(cleanup_notice(&app).is_empty());

    // Second run : suppression refusée par le runtime.
    let second = &ids[1];
    let store_runs = [
        (RunState::Pending, RunState::Uploading),
        (RunState::Uploading, RunState::Running),
        (RunState::Running, RunState::Collecting),
    ];
    shut(app).await;
    let store = w.open_store().await;
    for (from, to) in store_runs {
        RunRepo::transition(&store, second, arc(from, to))
            .await
            .unwrap();
    }
    World::close(store).await;
    remote.put(second, "in/photo.jpg", b"pixels");
    remote.put_out(second, "a.stl", b"AAA");
    remote.manifest(second, &[("a.stl", 3, sha(b"AAA"))]);
    let failing = Hooked {
        inner: Arc::clone(&remote.session),
        on_download: None,
        fail_delete: true,
        uploads: AtomicUsize::new(0),
        lie_on: None,
    };
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&failing, &LocalVolume, second.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), None, "l'issue du run ne change pas");
    let err = got.cleanup.unwrap().unwrap_err();
    assert!(matches!(
        err,
        privacy::CleanupError::Failed {
            event_recorded: true,
            ..
        }
    ));
    let notices = cleanup_notice(&app);
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0].params.get("run_id").map(String::as_str),
        Some(second.as_str())
    );
    assert!(remote.file(second, "in/photo.jpg").is_some(), "toujours là");
    app.svc.acknowledge_remote_cleanup_failure("t").unwrap();
    assert!(cleanup_notice(&app).is_empty());
    shut(app).await;

    let store = w.open_store().await;
    let events = GuardEventRepo::recent(&store, 10).await.unwrap();
    let e = events
        .iter()
        .find(|e| e.kind == GuardEventKind::RemoteCleanupFailed)
        .unwrap();
    assert_eq!(e.runtime_id.as_ref().map(RuntimeId::as_str), Some(RT));
    assert_eq!(e.detail("run_id"), Some(second.as_str()));
    assert!(e.detail("error").is_some());
    World::close(store).await;
}

/// ENF-PRIV-003, décision du 2026-12-12 (lot C) : artefacts non tous
/// vérifiés → `in/` supprimé, `out/` gardé pour « télécharger de nouveau ».
#[tokio::test(flavor = "multi_thread")]
async fn enf_priv_003_inputs_removed_but_outputs_kept_when_not_all_verified() {
    let w = World::new();
    let (p, _) = w.prepare(true, 1).await;
    let remote = Remote::new();
    remote.put(&p.run, "in/photo.jpg", b"pixels");
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.manifest(&p.run, &[("a.stl", 3, sha(b"faux"))]);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), Some(FailureReason::ArtifactCorrupt));
    assert!(got.cleanup.unwrap().unwrap().kept_out);
    assert_eq!(remote.file(&p.run, "in/photo.jpg"), None);
    assert!(remote.file(&p.run, "out/a.stl").is_some());
    shut(app).await;
}

/// ENF-PRIV-003, « fin de session de travail » (décision n° 10 ; écran :
/// lot D) : la proposition d'arrêt n'apparaît qu'après le **dernier** run
/// d'un projet `sensitive` sur ce runtime ; jamais pour un projet non
/// sensible.
#[tokio::test(flavor = "multi_thread")]
async fn partial_priv_003_stop_offered_after_last_sensitive_run_only() {
    let w = World::new();
    let (p, ids) = w.prepare(true, 2).await;
    let finish = |run: RunId, path: Vec<(RunState, RunState)>| {
        let w = &w;
        async move {
            let store = w.open_store().await;
            for (from, to) in path {
                let mut t = arc(from, to);
                if to == RunState::Failed {
                    t.failure_reason = Some(FailureReason::LaunchError);
                }
                RunRepo::transition(&store, &run, t).await.unwrap();
            }
            World::close(store).await;
        }
    };
    let mut t = arc(RunState::Collecting, RunState::Succeeded);
    t.exit_code = Some(0);
    let store = w.open_store().await;
    RunRepo::transition(&store, &p.run, t).await.unwrap();
    World::close(store).await;
    let app = w.launch();
    assert_eq!(
        app.svc
            .stop_offer_after_run(p.run.as_str(), "t")
            .await
            .unwrap(),
        None,
        "un autre run du projet reste en attente sur ce runtime"
    );
    shut(app).await;
    finish(ids[1].clone(), vec![(RunState::Pending, RunState::Failed)]).await;
    let app = w.launch();
    let offer = app
        .svc
        .stop_offer_after_run(ids[1].as_str(), "t")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(offer.runtime_id.as_str(), RT);
    assert_eq!(offer.project_id, p.project);
    shut(app).await;

    let w2 = World::new();
    let (p2, _) = w2.prepare(false, 1).await;
    let store = w2.open_store().await;
    let mut t = arc(RunState::Collecting, RunState::Succeeded);
    t.exit_code = Some(0);
    RunRepo::transition(&store, &p2.run, t).await.unwrap();
    World::close(store).await;
    let app = w2.launch();
    assert_eq!(
        app.svc
            .stop_offer_after_run(p2.run.as_str(), "t")
            .await
            .unwrap(),
        None
    );
    shut(app).await;
}

// ------------------------------------------------------------ doublure

/// Fabrique de sources de l'envoi : une source neuve par tentative.
fn pixels() -> privacy::SourceFactory {
    Box::new(|| Ok(Box::new(BytesSource::new(b"pixels".to_vec())) as Box<dyn UploadSource>))
}

/// Ouvre toujours `session` (la session qui compte les envois).
struct OneSession(Arc<Hooked>);

impl RuntimeSessionFactory for OneSession {
    fn open(&self, _: &ConnectionInfo) -> Result<Arc<dyn RuntimeSession>, GatewayError> {
        Ok(Arc::clone(&self.0) as Arc<dyn RuntimeSession>)
    }
}

/// Superviseur du runtime `RT` dont la session est `session` ; jeton court
/// valide une heure après l'heure simulée : aucun rafraîchissement.
fn supervisor(w: &World, session: &Arc<Hooked>) -> RuntimeSupervisor {
    RuntimeSupervisor::new(
        RemoteRuntime {
            name: RuntimeName::from_id(RuntimeId::parse(RT).unwrap()),
            spec: RuntimeSpecKey {
                variant: Variant::Gpu,
                accelerator: "T4".to_owned(),
                shape: Shape::Standard,
            },
            version: None,
            connection: ConnectionInfo {
                url: SecretString::new(format!("https://{HOST}.fake.colab.dev")),
                token: SecretString::new("jeton".to_owned()),
                expire_time: w.clock.now() + Duration::from_secs(3600),
            },
        },
        Arc::new(MemColab::new(Vec::new())),
        Arc::new(OneSession(Arc::clone(session))),
        Arc::new(w.clock.clone()),
        Arc::new(ClockSkewCell::new()),
    )
}

/// Session qui délègue au faux runtime, compte les envois et injecte des
/// pannes : suppression du dossier de sortie au premier téléchargement
/// d'un fichier donné, suppressions distantes refusées.
struct Hooked {
    inner: Arc<dyn RuntimeSession>,
    on_download: Option<(String, PathBuf, AtomicBool)>,
    fail_delete: bool,
    uploads: AtomicUsize,
    /// Fichier dont chaque plage lue est annoncée un octet plus longue que
    /// demandée (contrat de `download_range` violé).
    lie_on: Option<String>,
}

#[async_trait]
impl RuntimeSession for Hooked {
    async fn list_dir(&self, path: &RemotePath) -> Result<Vec<RemoteEntry>, GatewayError> {
        self.inner.list_dir(path).await
    }
    async fn read_range(
        &self,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Bytes, GatewayError> {
        self.inner.read_range(path, from, max).await
    }
    async fn status(&self) -> Result<(), GatewayError> {
        self.inner.status().await
    }
    async fn make_dir(&self, path: &RemotePath) -> Result<(), GatewayError> {
        self.inner.make_dir(path).await
    }
    async fn upload(
        &self,
        path: &RemotePath,
        src: Box<dyn UploadSource>,
        progress: ProgressSink,
    ) -> Result<(), GatewayError> {
        self.uploads.fetch_add(1, Ordering::SeqCst);
        self.inner.upload(path, src, progress).await
    }
    async fn download_range(
        &self,
        path: &RemotePath,
        from: u64,
        len: u64,
        sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, GatewayError> {
        if let Some((name, dir, done)) = &self.on_download
            && path.0.ends_with(name.as_str())
            && !done.swap(true, Ordering::SeqCst)
        {
            std::fs::remove_dir_all(dir).unwrap();
        }
        let n = self.inner.download_range(path, from, len, sink).await?;
        match &self.lie_on {
            Some(name) if path.0.ends_with(name.as_str()) => Ok(len + 1),
            _ => Ok(n),
        }
    }
    async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError> {
        if self.fail_delete {
            return Err(GatewayError::Unreachable {
                http_status: Some(500),
            });
        }
        self.inner.delete(path).await
    }
    async fn create_kernel(&self) -> Result<KernelId, GatewayError> {
        self.inner.create_kernel().await
    }
    async fn exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, GatewayError> {
        self.inner.exec_control(kernel, code, timeout).await
    }
}

// ------------------------------------------------------------ réfuteur (lot C)

/// Session qui délègue au faux runtime mais ne répond jamais à une lecture
/// de `name` au-delà de l'octet `from` : simule une collecte interrompue
/// (annulation, arrêt de l'application) au milieu d'un artefact.
struct Stalled {
    inner: Arc<dyn RuntimeSession>,
    name: String,
    from: u64,
}

#[async_trait]
impl RuntimeSession for Stalled {
    async fn list_dir(&self, path: &RemotePath) -> Result<Vec<RemoteEntry>, GatewayError> {
        self.inner.list_dir(path).await
    }
    async fn read_range(
        &self,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Bytes, GatewayError> {
        self.inner.read_range(path, from, max).await
    }
    async fn status(&self) -> Result<(), GatewayError> {
        self.inner.status().await
    }
    async fn make_dir(&self, path: &RemotePath) -> Result<(), GatewayError> {
        self.inner.make_dir(path).await
    }
    async fn upload(
        &self,
        path: &RemotePath,
        src: Box<dyn UploadSource>,
        progress: ProgressSink,
    ) -> Result<(), GatewayError> {
        self.inner.upload(path, src, progress).await
    }
    async fn download_range(
        &self,
        path: &RemotePath,
        from: u64,
        len: u64,
        sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, GatewayError> {
        if path.0.ends_with(self.name.as_str()) && from >= self.from {
            std::future::pending::<()>().await;
        }
        self.inner.download_range(path, from, len, sink).await
    }
    async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError> {
        self.inner.delete(path).await
    }
    async fn create_kernel(&self) -> Result<KernelId, GatewayError> {
        self.inner.create_kernel().await
    }
    async fn exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, GatewayError> {
        self.inner.exec_control(kernel, code, timeout).await
    }
}

/// Réfuteur, EXF-ART-004 : l'identifiant du run est connu du code distant
/// (dossier `runs/<run_id>/`), qui peut nommer un artefact `.<run_id>.part`.
/// Ce nom est réservé aux fichiers temporaires de l'application (07 §5,
/// revue du lot C) : l'artefact est refusé (`failed`, jamais écrit) et le
/// journal complet (EXF-ART-006) ne tronque ni ne déplace jamais un fichier
/// existant. Le `.part` lui-même est ouvert par création exclusive
/// (`partial_art_004_existing_part_is_refused_never_truncated`, moteur).
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_004_output_log_part_never_clobbers_a_verified_artifact() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let name = format!(".{}.part", p.run.as_str());
    remote.put_out(&p.run, &name, b"artefact");
    remote.manifest(&p.run, &[(name.as_str(), 8, sha(b"artefact"))]);
    remote.put(&p.run, "output.log", b"journal");
    let store = w.open_store().await;
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let report = collect::collect(&*remote.session, &store, &LocalVolume, &target)
        .await
        .unwrap();
    let a = &report.artifacts[0];
    assert_eq!(a.state, ArtifactState::Failed, "nom réservé refusé");
    assert_eq!(
        report.refused,
        [collect::Refused {
            artifact_id: a.id.clone(),
            reason: collabview_core::artifact_path::PathRefusal::TemporaryName,
        }]
    );
    let run_local = p.output_dir.join(p.run.as_str());
    assert!(tree(&run_local).is_empty(), "{:?}", tree(&run_local));
    let log = collect::download_output_log(&*remote.session, &LocalVolume, &target, 7)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&log).unwrap(), b"journal");
    assert_eq!(tree(&run_local), ["output.log"]);
    World::close(store).await;
}

/// Réfuteur, EXF-ART-001 et ENF-RES-005 : collecte interrompue au milieu
/// d'un artefact (tâche abandonnée, application arrêtée) → aucun fichier
/// laissé sous le nom final (aucune réservation vide : le nom final n'est
/// créé qu'à la publication du fichier vérifié) ; le `.part` partiel est
/// retiré par la reprise, au démarrage ou avant toute collecte du run
/// (décision 1 de la revue du lot C), et l'artefact passe `failed`. La
/// collecte rejouée réussit, sans erreur de base.
#[tokio::test(flavor = "multi_thread")]
async fn partial_res_005_interrupted_collection_leaves_no_reserved_or_part_file() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let big = vec![7u8; 8 * 1024 * 1024 + 10];
    remote.put_out(&p.run, "x.bin", &big);
    remote.manifest(&p.run, &[("x.bin", big.len() as u64, sha(&big))]);
    let stalled = Stalled {
        inner: Arc::clone(&remote.session),
        name: "x.bin".to_owned(),
        from: 8 * 1024 * 1024,
    };
    let store = w.open_store().await;
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let cut = tokio::time::timeout(
        Duration::from_secs(2),
        collect::collect(&stalled, &store, &LocalVolume, &target),
    )
    .await;
    assert!(cut.is_err(), "la collecte devait rester bloquée");
    let run_local = p.output_dir.join(p.run.as_str());
    // Assertion d'origine du réfuteur : tâche abandonnée → aucun fichier,
    // ni sous un nom final ni en `.part` (garde retirée à l'abandon).
    let during = tree(&run_local);
    assert!(
        during.is_empty(),
        "fichiers laissés à l'abandon : {during:?}"
    );
    // Reprise (décision 1).
    let rec = collect::recover_interrupted(&store, &LocalVolume, &target)
        .await
        .unwrap();
    assert_eq!(rec.failed_artifacts, 1);
    let rows = ArtifactRepo::list_by_run(&store, &p.run).await.unwrap();
    assert_eq!(rows[0].state, ArtifactState::Failed);
    World::close(store).await;
    let left = tree(&run_local);
    assert!(left.is_empty(), "fichiers laissés : {left:?}");

    // Collecte rejouée : réenregistrement du manifeste sans erreur,
    // artefact vérifié sous son nom, run `succeeded`.
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), None, "{:?}", got.outcome);
    assert_eq!(got.run.state, RunState::Succeeded);
    assert_eq!(tree(&run_local), ["x.bin"]);
    shut(app).await;
}

/// Réfuteur, EXF-ART-001 : un manifeste hostile dont une taille dépasse
/// l'entier SQLite (2^63) doit donner un verdict au run, jamais une erreur
/// de base qui le laisse `collecting` sans issue : manifeste refusé,
/// `artifact_corrupt`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_001_manifest_size_beyond_sql_range_still_gives_a_verdict() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.manifest(&p.run, &[("a.stl", 1u64 << 63, sha(b"AAA"))]);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert!(
        got.failure_reason().is_some(),
        "aucun verdict : {:?}",
        got.outcome
    );
    assert!(matches!(got.outcome, Err(CollectError::ManifestInvalid(_))));
    assert_eq!(got.run.state, RunState::Failed);
    assert_eq!(got.run.failure_reason, Some(FailureReason::ArtifactCorrupt));
    shut(app).await;
}

/// Réfuteur, EXF-DAT-004 et EXF-ART-003 : fichier distant **plus long** que
/// la taille annoncée, ses premiers octets conformes au manifeste →
/// `corrupt` ; artefact à 4 niveaux de dossiers → listé et vérifié (la
/// profondeur de 16 est admise ; tue la mutation « liste de `out/` limitée
/// à 2 niveaux », qui survivait).
#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_004_longer_remote_file_is_corrupt_and_deep_artifact_is_listed() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "long.stl", b"AAAB");
    remote.put_out(&p.run, "a/b/c/d.txt", b"DDD");
    remote.manifest(
        &p.run,
        &[
            ("long.stl", 3, sha(b"AAA")),
            ("a/b/c/d.txt", 3, sha(b"DDD")),
        ],
    );
    let store = w.open_store().await;
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let report = collect::collect(&*remote.session, &store, &LocalVolume, &target)
        .await
        .unwrap();
    let states: Vec<(&str, ArtifactState)> = report
        .artifacts
        .iter()
        .map(|a| (a.remote_path.as_str(), a.state))
        .collect();
    assert_eq!(
        states,
        [
            ("a/b/c/d.txt", ArtifactState::Verified),
            ("long.stl", ArtifactState::Corrupt),
        ]
    );
    assert!(report.unlisted.is_empty(), "{:?}", report.unlisted);
    World::close(store).await;
}

// ------------------------------------------------------------ revue du lot C

/// Volume simulé (couture `OutputVolume`) : espaces libres successifs (le
/// dernier se répète) et marque de provenance en échec ou non. Aucun vrai
/// disque n'est rempli.
struct FakeVolume {
    free: Mutex<VecDeque<u64>>,
    mark_fails: bool,
}

impl FakeVolume {
    fn new(free: &[u64], mark_fails: bool) -> Self {
        Self {
            free: Mutex::new(free.iter().copied().collect()),
            mark_fails,
        }
    }
}

#[async_trait]
impl OutputVolume for FakeVolume {
    async fn available_bytes(&self, _dir: &Path) -> std::io::Result<u64> {
        let mut q = self.free.lock().unwrap();
        let v = *q.front().unwrap();
        if q.len() > 1 {
            q.pop_front();
        }
        Ok(v)
    }
    async fn mark_provenance(&self, _path: &Path) -> std::io::Result<()> {
        if self.mark_fails {
            // exFAT, FAT32 : pas de flux de données alternatif.
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "flux de données alternatif non pris en charge",
            ));
        }
        Ok(())
    }
}

/// ENF-RES-005 (décision 3 de la revue du lot C ; critère complet : tmpfs en
/// CI) : espace libre < taille + 10 % → téléchargement refusé. Avant la
/// collecte, sur le total : refus explicite `OUTPUT_DISK_FULL` (paramètres
/// `needed_bytes`, `available_bytes`), run `failed`/`download_error`, rien
/// d'écrit. Avant chaque fichier : artefact `failed`, aucun fichier laissé.
/// Juste assez (taille + 10 % exactement) → admis. Journal complet : même
/// règle.
#[tokio::test(flavor = "multi_thread")]
async fn partial_res_005_free_space_below_size_plus_10_percent_refuses_download() {
    let w = World::new();
    let (p, ids) = w.prepare(false, 2).await;
    w.to_collecting(&ids[1]).await;
    let remote = Remote::new();
    let a = vec![b'a'; 100];
    let b = vec![b'b'; 100];
    for run in &ids {
        remote.put_out(run, "a.bin", &a);
        remote.put_out(run, "b.bin", &b);
        remote.manifest(run, &[("a.bin", 100, sha(&a)), ("b.bin", 100, sha(&b))]);
    }
    let app = w.launch();
    // Total : 200 + 10 % = 220 octets ; 219 libres → refus.
    let short = FakeVolume::new(&[219], false);
    let got = app
        .svc
        .collect_run(&*remote.session, &short, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(
        got.outcome.as_ref().unwrap_err(),
        &CollectError::InsufficientSpace {
            needed: 220,
            available: 219
        }
    );
    assert_eq!(got.run.state, RunState::Failed);
    assert_eq!(got.run.failure_reason, Some(FailureReason::DownloadError));
    let refusal = got.refusal("t").unwrap();
    assert_eq!(refusal.code, ErrorCode::OutputDiskFull);
    assert_eq!(
        refusal.params.get("needed_bytes").map(String::as_str),
        Some("220")
    );
    assert_eq!(
        refusal.params.get("available_bytes").map(String::as_str),
        Some("219")
    );
    assert!(tree(&p.output_dir.join(p.run.as_str())).is_empty());

    // Total admis (220) ; puis 110 pour a.bin (100 + 10 %, admis) et 109
    // pour b.bin (refusé).
    let shrinking = FakeVolume::new(&[220, 110, 109], false);
    let got = app
        .svc
        .collect_run(&*remote.session, &shrinking, ids[1].as_str(), "t")
        .await
        .unwrap();
    let states: Vec<(&str, ArtifactState)> = got
        .outcome
        .as_ref()
        .unwrap()
        .artifacts
        .iter()
        .map(|a| (a.remote_path.as_str(), a.state))
        .collect();
    assert_eq!(
        states,
        [
            ("a.bin", ArtifactState::Verified),
            ("b.bin", ArtifactState::Failed)
        ]
    );
    assert_eq!(got.run.failure_reason, Some(FailureReason::DownloadError));
    assert!(
        got.refusal("t").is_none(),
        "refus par fichier : pas de refus global"
    );
    assert_eq!(tree(&p.output_dir.join(ids[1].as_str())), ["a.bin"]);
    shut(app).await;

    remote.put(&p.run, "output.log", b"0123456789");
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    assert_eq!(
        collect::download_output_log(
            &*remote.session,
            &FakeVolume::new(&[10], false),
            &target,
            10
        )
        .await
        .unwrap_err(),
        CollectError::InsufficientSpace {
            needed: 11,
            available: 10
        }
    );
    assert!(tree(&p.output_dir.join(p.run.as_str())).is_empty());
}

/// EXF-ART-007 (revue du lot C) : marque de provenance impossible (volume
/// exFAT simulé par la couture) → artefact `failed`, aucun fichier laissé,
/// ni sous le nom final ni en `.part`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_007_unsupported_mark_fails_the_artifact_and_leaves_no_file() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "outil.exe", b"MZ");
    remote.manifest(&p.run, &[("outil.exe", 2, sha(b"MZ"))]);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(
            &*remote.session,
            &FakeVolume::new(&[u64::MAX], true),
            p.run.as_str(),
            "t",
        )
        .await
        .unwrap();
    let a = &got.outcome.as_ref().unwrap().artifacts[0];
    assert_eq!(a.state, ArtifactState::Failed);
    assert_eq!(a.local_path, None);
    assert_eq!(got.run.failure_reason, Some(FailureReason::DownloadError));
    assert!(tree(&p.output_dir.join(p.run.as_str())).is_empty());
    shut(app).await;
}

/// ENF-PRIV-003 (revue du lot C) : un dossier distant déjà absent (run sans
/// entrée) compte comme supprimé, jamais comme un échec du nettoyage : ni
/// bandeau ni `GuardEvent`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_priv_003_absent_remote_dir_is_not_a_cleanup_failure() {
    let w = World::new();
    let (p, _) = w.prepare(true, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.manifest(&p.run, &[("a.stl", 3, sha(b"AAA"))]);
    assert_eq!(remote.file(&p.run, "in/photo.jpg"), None, "aucune entrée");
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    let cleanup = got.cleanup.unwrap().unwrap();
    assert_eq!(
        cleanup.removed,
        [
            RemotePath(format!("{}/in", run_dir(&p.run))),
            RemotePath(format!("{}/out", run_dir(&p.run))),
        ]
    );
    assert!(
        app.notices
            .snapshot()
            .iter()
            .all(|n| n.code != ErrorCode::RemoteCleanupFailed)
    );
    shut(app).await;
    let store = w.open_store().await;
    assert!(
        GuardEventRepo::recent(&store, 10)
            .await
            .unwrap()
            .iter()
            .all(|e| e.kind != GuardEventKind::RemoteCleanupFailed)
    );
    World::close(store).await;
}

/// Revue du lot C : `collect_run` n'agit que sur un run `collecting` ;
/// sinon `ILLEGAL_TRANSITION`, rien de lu ni d'écrit, run inchangé.
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_001_collect_run_requires_a_collecting_run() {
    let w = World::new();
    let (p, ids) = w.prepare(false, 2).await;
    let remote = Remote::new();
    remote.put_out(&ids[1], "a.stl", b"AAA");
    remote.manifest(&ids[1], &[("a.stl", 3, sha(b"AAA"))]);
    let app = w.launch();
    let err = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, ids[1].as_str(), "t")
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::IllegalTransition);
    assert_eq!(remote.sessions.requests(), 0, "rien de lu");
    assert!(!p.output_dir.join(ids[1].as_str()).exists());
    shut(app).await;
    let store = w.open_store().await;
    assert_eq!(
        RunRepo::get(&store, &ids[1]).await.unwrap().state,
        RunState::Pending
    );
    assert!(
        ArtifactRepo::list_by_run(&store, &ids[1])
            .await
            .unwrap()
            .is_empty()
    );
    World::close(store).await;
}

/// EXF-ART-006 (revue du lot C) : une plage annoncée plus longue que
/// demandée est une violation de contrat explicite, jamais une fin de
/// lecture silencieuse ; aucun fichier laissé.
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_006_output_log_range_longer_than_asked_is_an_error() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put(&p.run, "output.log", b"0123456789");
    let lying = Hooked {
        inner: Arc::clone(&remote.session),
        on_download: None,
        fail_delete: false,
        uploads: AtomicUsize::new(0),
        lie_on: Some("output.log".to_owned()),
    };
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let err = collect::download_output_log(&lying, &LocalVolume, &target, 10)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CollectError::Gateway(GatewayError::ContractViolation { .. })
        ),
        "{err:?}"
    );
    assert!(tree(&p.output_dir.join(p.run.as_str())).is_empty());
}

/// Confirmation qui ne doit jamais être montrée (projet non sensible).
struct NoDialog;

#[async_trait]
impl UserConfirm for NoDialog {
    async fn confirm(&self, _: ConfirmRequest) -> Result<bool, ConfirmError> {
        Ok(false)
    }
}

/// ENF-PRIV-004 (décision 2 de la revue du lot C) : le permis est lié à son
/// projet et recontrôlé à l'envoi. Permis d'un autre projet → refusé ; nom
/// qui n'est pas un seul composant confiné → refusé ; projet passé
/// `sensitive` après la délivrance du permis → permis périmé, refusé. Aucun
/// envoi, aucune requête dans ces trois cas.
#[tokio::test(flavor = "multi_thread")]
async fn enf_priv_004_permit_is_bound_to_its_project_and_rechecked_at_upload() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let counting = Arc::new(Hooked {
        inner: Arc::clone(&remote.session),
        on_download: None,
        fail_delete: false,
        uploads: AtomicUsize::new(0),
        lie_on: None,
    });
    let sup = supervisor(&w, &counting);
    let store = w.open_store().await;
    let other = ProjectRepo::create(
        &store,
        NewProject {
            name: "Autre projet".to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .unwrap();
    let req = |name: &str| privacy::UploadRequest {
        run: p.run.clone(),
        name: name.to_owned(),
        source: pixels(),
        progress: Arc::new(|_| {}),
    };
    let send = |permit, name: &'static str| {
        let (store, sup) = (&store, &sup);
        let r = req(name);
        async move { privacy::upload_with_permit(sup, store, store, permit, r).await }
    };

    let foreign = privacy::upload_permit(&store, &NoDialog, &other.id)
        .await
        .unwrap();
    assert_eq!(
        send(foreign, "photo.jpg").await.unwrap_err(),
        privacy::UploadError::WrongProject
    );
    for bad in ["../photo.jpg", "sous/photo.jpg", ".x.part", ""] {
        let permit = privacy::upload_permit(&store, &NoDialog, &p.project)
            .await
            .unwrap();
        assert!(
            matches!(
                send(permit, bad).await.unwrap_err(),
                privacy::UploadError::InvalidName(_)
            ),
            "{bad}"
        );
    }
    let stale = privacy::upload_permit(&store, &NoDialog, &p.project)
        .await
        .unwrap();
    ProjectRepo::update(
        &store,
        &p.project,
        ProjectPatch {
            sensitive: Some(true),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        send(stale, "photo.jpg").await.unwrap_err(),
        privacy::UploadError::PermitStale
    );
    assert_eq!(counting.uploads.load(Ordering::SeqCst), 0);
    assert_eq!(remote.sessions.requests(), 0, "aucune requête au runtime");

    // Projet de nouveau non sensible : un permis neuf passe.
    ProjectRepo::update(
        &store,
        &p.project,
        ProjectPatch {
            sensitive: Some(false),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap();
    let fresh = privacy::upload_permit(&store, &NoDialog, &p.project)
        .await
        .unwrap();
    send(fresh, "photo.jpg").await.unwrap();
    assert_eq!(counting.uploads.load(Ordering::SeqCst), 1);
    World::close(store).await;
}

/// ENF-RES-005 et EXF-ART-001 (revue du lot C) : application arrêtée
/// brutalement pendant une collecte (simulé : ligne `downloading` et
/// `.<artifact_id>.part` partiel laissés sur le disque, aucun `Drop`
/// exécuté). Au démarrage, `recover_interrupted_collections` retire ce
/// `.part` et celui du journal (`.<run_id>.part`), passe l'artefact
/// `failed`, et ne touche à aucun autre fichier (un `.notes.part` de
/// l'utilisateur, un fichier final) ni à un run qui n'est pas `collecting`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_res_005_startup_recovery_removes_only_app_parts_after_a_crash() {
    let w = World::new();
    let (p, ids) = w.prepare(false, 2).await;
    let store = w.open_store().await;
    let rows = ArtifactRepo::record_listed(
        &store,
        &p.run,
        vec![collabview_core::repo::NewArtifact {
            remote_path: "sous/x.bin".to_owned(),
            size_bytes: 3,
            remote_sha256: Some(sha(b"xyz")),
        }],
    )
    .await
    .unwrap();
    let id = rows[0].id.clone();
    ArtifactRepo::update(
        &store,
        &id,
        collabview_core::repo::ArtifactUpdate {
            state: ArtifactState::Downloading,
            local_path: None,
            sha256: None,
        },
    )
    .await
    .unwrap();
    World::close(store).await;
    let run_local = p.output_dir.join(p.run.as_str());
    std::fs::create_dir_all(run_local.join("sous")).unwrap();
    std::fs::write(
        run_local
            .join("sous")
            .join(format!(".{}.part", id.as_str())),
        b"x",
    )
    .unwrap();
    std::fs::write(run_local.join(format!(".{}.part", p.run.as_str())), b"jo").unwrap();
    std::fs::write(run_local.join(".notes.part"), b"utilisateur").unwrap();
    std::fs::write(run_local.join("a.stl"), b"final").unwrap();
    // Run non `collecting` : son dossier n'est pas visité.
    let other_local = p.output_dir.join(ids[1].as_str());
    std::fs::create_dir_all(&other_local).unwrap();
    std::fs::write(other_local.join(format!(".{}.part", ids[1].as_str())), b"z").unwrap();

    let app = w.launch();
    assert_eq!(
        app.svc.recover_interrupted_collections("t").await.unwrap(),
        1
    );
    shut(app).await;
    assert_eq!(tree(&run_local), [".notes.part", "a.stl"]);
    assert_eq!(tree(&other_local), [format!(".{}.part", ids[1].as_str())]);
    let store = w.open_store().await;
    assert_eq!(
        ArtifactRepo::get(&store, &id).await.unwrap().state,
        ArtifactState::Failed
    );
    assert_eq!(
        RunRepo::get(&store, &p.run).await.unwrap().state,
        RunState::Collecting,
        "le verdict du run reste à la collecte rejouée"
    );
    World::close(store).await;
}

/// EXF-ART-004 et ENF-RES-005 (revue du lot C) : une collecte rejouée ne
/// retélécharge pas un artefact déjà `verified` (pas de copie `a (1).stl`),
/// et la ligne reste identique.
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_004_replayed_collection_keeps_verified_artifacts() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.manifest(&p.run, &[("a.stl", 3, sha(b"AAA"))]);
    let store = w.open_store().await;
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let first = collect::collect(&*remote.session, &store, &LocalVolume, &target)
        .await
        .unwrap();
    assert_eq!(first.artifacts[0].state, ArtifactState::Verified);
    let again = collect::collect(&*remote.session, &store, &LocalVolume, &target)
        .await
        .unwrap();
    assert_eq!(again.artifacts, first.artifacts);
    assert_eq!(tree(&p.output_dir.join(p.run.as_str())), ["a.stl"]);
    World::close(store).await;
}

/// ENF-RES-005 (revue du lot C) : sans passer par la reprise au démarrage,
/// une collecte rejouée après un arrêt brutal (ligne `downloading`,
/// `.<artifact_id>.part` partiel laissé) reprend d'elle-même : le `.part`
/// est retiré avant le téléchargement, l'artefact est vérifié sous son nom
/// et le run `succeeded`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_res_005_collection_replayed_after_a_crash_recovers_by_itself() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "x.bin", b"xyz");
    remote.manifest(&p.run, &[("x.bin", 3, sha(b"xyz"))]);
    let store = w.open_store().await;
    let rows = ArtifactRepo::record_listed(
        &store,
        &p.run,
        vec![collabview_core::repo::NewArtifact {
            remote_path: "x.bin".to_owned(),
            size_bytes: 3,
            remote_sha256: Some(sha(b"xyz")),
        }],
    )
    .await
    .unwrap();
    ArtifactRepo::update(
        &store,
        &rows[0].id,
        collabview_core::repo::ArtifactUpdate {
            state: ArtifactState::Downloading,
            local_path: None,
            sha256: None,
        },
    )
    .await
    .unwrap();
    World::close(store).await;
    let run_local = p.output_dir.join(p.run.as_str());
    std::fs::create_dir_all(&run_local).unwrap();
    std::fs::write(
        run_local.join(format!(".{}.part", rows[0].id.as_str())),
        b"x",
    )
    .unwrap();

    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), None, "{:?}", got.outcome);
    assert_eq!(got.run.state, RunState::Succeeded);
    assert_eq!(tree(&run_local), ["x.bin"]);
    shut(app).await;
}

// ------------------------------------------------------------ réfuteur (lot C, 2e revue)

/// Session qui suspend la **première** lecture de `name` au-delà de l'octet
/// `from` : signale `reached`, puis attend `release`. Les autres lectures
/// passent.
struct Gated {
    inner: Arc<dyn RuntimeSession>,
    name: String,
    from: u64,
    armed: AtomicBool,
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait]
impl RuntimeSession for Gated {
    async fn list_dir(&self, path: &RemotePath) -> Result<Vec<RemoteEntry>, GatewayError> {
        self.inner.list_dir(path).await
    }
    async fn read_range(
        &self,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Bytes, GatewayError> {
        self.inner.read_range(path, from, max).await
    }
    async fn status(&self) -> Result<(), GatewayError> {
        self.inner.status().await
    }
    async fn make_dir(&self, path: &RemotePath) -> Result<(), GatewayError> {
        self.inner.make_dir(path).await
    }
    async fn upload(
        &self,
        path: &RemotePath,
        src: Box<dyn UploadSource>,
        progress: ProgressSink,
    ) -> Result<(), GatewayError> {
        self.inner.upload(path, src, progress).await
    }
    async fn download_range(
        &self,
        path: &RemotePath,
        from: u64,
        len: u64,
        sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, GatewayError> {
        if path.0.ends_with(self.name.as_str())
            && from >= self.from
            && self.armed.swap(false, Ordering::SeqCst)
        {
            self.reached.notify_one();
            self.release.notified().await;
        }
        self.inner.download_range(path, from, len, sink).await
    }
    async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError> {
        self.inner.delete(path).await
    }
    async fn create_kernel(&self) -> Result<KernelId, GatewayError> {
        self.inner.create_kernel().await
    }
    async fn exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, GatewayError> {
        self.inner.exec_control(kernel, code, timeout).await
    }
}

/// Réfuteur (2e revue du lot C), EXF-DAT-004, EXF-ART-004, ENF-RES-005 :
/// deux collectes du **même** run se chevauchent (double clic, reprise au
/// démarrage pendant une collecte : `collect_run` ne pose aucun verrou par
/// run et `recover_interrupted` suppose qu'aucune collecte ne tourne). La
/// seconde retire le `.part` de la première et passe sa ligne `failed`.
/// Quelle que soit l'issue (seconde refusée ou non), l'état final doit être
/// cohérent : une seule copie locale, complète, et la ligne `verified`
/// pointe sur un fichier dont le contenu est celui du manifeste.
#[tokio::test(flavor = "multi_thread")]
async fn refuter_dat_004_overlapping_collections_of_one_run_keep_one_full_verified_copy() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let big = vec![7u8; 8 * 1024 * 1024 + 10];
    remote.put_out(&p.run, "x.bin", &big);
    remote.manifest(&p.run, &[("x.bin", big.len() as u64, sha(&big))]);
    let gated = Gated {
        inner: Arc::clone(&remote.session),
        name: "x.bin".to_owned(),
        from: 8 * 1024 * 1024,
        armed: AtomicBool::new(true),
        reached: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    };
    let store = w.open_store().await;
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let (first, second) = tokio::join!(
        collect::collect(&gated, &store, &LocalVolume, &target),
        async {
            gated.reached.notified().await;
            let second = collect::collect(&*remote.session, &store, &LocalVolume, &target).await;
            gated.release.notify_one();
            second
        }
    );
    let rows = ArtifactRepo::list_by_run(&store, &p.run).await.unwrap();
    World::close(store).await;
    let run_local = p.output_dir.join(p.run.as_str());
    let files = tree(&run_local);
    let sizes: Vec<(String, u64)> = files
        .iter()
        .map(|f| {
            (
                f.clone(),
                std::fs::metadata(run_local.join(f)).unwrap().len(),
            )
        })
        .collect();
    let ctx = format!(
        "ligne {:?} ; fichiers {sizes:?} ; 1re {:?} ; 2e {:?}",
        rows[0],
        first.as_ref().map(collect::CollectReport::failure_reason),
        second.as_ref().map(collect::CollectReport::failure_reason),
    );
    assert_eq!(rows[0].state, ArtifactState::Verified, "{ctx}");
    let local = PathBuf::from(rows[0].local_path.clone().unwrap());
    assert_eq!(
        std::fs::read(&local).unwrap().len(),
        big.len(),
        "la ligne verified pointe sur une copie incomplète : {ctx}"
    );
    assert_eq!(files, ["x.bin"], "{ctx}");
}

/// Réfuteur (2e revue du lot C), EXF-DAT-004 et ENF-PRIV-003 : collecte
/// rejouée (après un arrêt brutal) alors qu'un artefact déjà `verified` a
/// été supprimé, et un autre modifié, sur le disque entre-temps. La reprise
/// ne retélécharge pas un artefact `verified` et le compte encore vérifié :
/// le rapport dit « tout vérifié » (condition de la suppression de `out/`
/// sur le runtime pour un projet `sensitive`) alors que la copie locale
/// n'existe plus ou n'a plus l'empreinte enregistrée. Invariant attendu :
/// tout artefact `verified` du rapport a un fichier local dont le SHA-256
/// est celui enregistré.
#[tokio::test(flavor = "multi_thread")]
async fn refuter_dat_004_replayed_collection_never_reports_a_vanished_or_altered_copy_verified() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "a.stl", b"AAA");
    remote.put_out(&p.run, "c.stl", b"CCC");
    remote.manifest(
        &p.run,
        &[
            ("a.stl", 3, sha(b"AAA")),
            ("b.stl", 3, sha(b"BBB")),
            ("c.stl", 3, sha(b"CCC")),
        ],
    );
    let store = w.open_store().await;
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    // 1re collecte : a et c vérifiés, b absent de out/ (failed).
    let first = collect::collect(&*remote.session, &store, &LocalVolume, &target)
        .await
        .unwrap();
    assert!(!first.all_verified());
    let run_local = p.output_dir.join(p.run.as_str());
    std::fs::remove_file(run_local.join("a.stl")).unwrap();
    std::fs::write(run_local.join("c.stl"), b"XXX").unwrap();
    // b arrive ; collecte rejouée.
    remote.put_out(&p.run, "b.stl", b"BBB");
    let again = collect::collect(&*remote.session, &store, &LocalVolume, &target)
        .await
        .unwrap();
    World::close(store).await;
    for a in again
        .artifacts
        .iter()
        .filter(|a| a.state == ArtifactState::Verified)
    {
        let local = PathBuf::from(a.local_path.clone().unwrap());
        let on_disk = std::fs::read(&local).ok().map(|d| sha(&d));
        assert_eq!(
            on_disk.as_deref(),
            a.sha256.as_deref(),
            "{} compté verified ; all_verified = {}",
            a.remote_path,
            again.all_verified()
        );
    }
}

// ------------------------------------------------------------ 2e revue du lot C

/// Confirmation simulée qui accepte (accord d'envoi donné).
struct YesDialog;

#[async_trait]
impl UserConfirm for YesDialog {
    async fn confirm(&self, _: ConfirmRequest) -> Result<bool, ConfirmError> {
        Ok(true)
    }
}

/// ENF-PRIV-004 (2e revue du lot C) : un permis délivré quand le projet
/// n'était pas `sensitive` reste périmé après le passage en `sensitive`,
/// même si l'accord a été donné entre-temps pour un **autre** permis : seul
/// un permis délivré sous l'accord couvre un projet sensible.
#[tokio::test(flavor = "multi_thread")]
async fn enf_priv_004_permit_issued_before_sensitive_stays_stale_after_consent() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let counting = Arc::new(Hooked {
        inner: Arc::clone(&remote.session),
        on_download: None,
        fail_delete: false,
        uploads: AtomicUsize::new(0),
        lie_on: None,
    });
    let sup = supervisor(&w, &counting);
    let store = w.open_store().await;
    let old = privacy::upload_permit(&store, &NoDialog, &p.project)
        .await
        .unwrap();
    assert!(!old.asked());
    ProjectRepo::update(
        &store,
        &p.project,
        ProjectPatch {
            sensitive: Some(true),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap();
    let consented = privacy::upload_permit(&store, &YesDialog, &p.project)
        .await
        .unwrap();
    assert!(consented.asked(), "accord demandé puis enregistré");
    let req = |name: &str| privacy::UploadRequest {
        run: p.run.clone(),
        name: name.to_owned(),
        source: pixels(),
        progress: Arc::new(|_| {}),
    };
    assert_eq!(
        privacy::upload_with_permit(&sup, &store, &store, old, req("a.jpg"))
            .await
            .unwrap_err(),
        privacy::UploadError::PermitStale
    );
    assert_eq!(counting.uploads.load(Ordering::SeqCst), 0);
    privacy::upload_with_permit(&sup, &store, &store, consented, req("a.jpg"))
        .await
        .unwrap();
    assert_eq!(counting.uploads.load(Ordering::SeqCst), 1);
    World::close(store).await;
}

/// ENF-RES-005 et EXF-ART-004 (2e revue du lot C) : arrêt brutal **entre**
/// la publication (lien dur) et la mise à jour en base. Ligne `downloading`,
/// fichier final complet, plus de `.part`. La reprise adopte ce fichier
/// (taille et SHA-256 du manifeste, marque reposée) : `verified`, aucune
/// copie `x (1).bin`. Un fichier au nom final qui ne correspond pas est
/// laissé intact (fichier de l'utilisateur possible) et l'artefact passe
/// `failed`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_res_005_crash_after_publication_adopts_the_published_copy() {
    let w = World::new();
    let (p, ids) = w.prepare(false, 2).await;
    w.to_collecting(&ids[1]).await;
    let remote = Remote::new();
    let store = w.open_store().await;
    let mut rows = Vec::new();
    for run in &ids {
        remote.put_out(run, "x.bin", b"xyz");
        remote.manifest(run, &[("x.bin", 3, sha(b"xyz"))]);
        let r = ArtifactRepo::record_listed(
            &store,
            run,
            vec![collabview_core::repo::NewArtifact {
                remote_path: "x.bin".to_owned(),
                size_bytes: 3,
                remote_sha256: Some(sha(b"xyz")),
            }],
        )
        .await
        .unwrap();
        ArtifactRepo::update(
            &store,
            &r[0].id,
            collabview_core::repo::ArtifactUpdate {
                state: ArtifactState::Downloading,
                local_path: None,
                sha256: None,
            },
        )
        .await
        .unwrap();
        rows.push(r[0].id.clone());
    }
    World::close(store).await;
    let published = p.output_dir.join(p.run.as_str());
    std::fs::create_dir_all(&published).unwrap();
    std::fs::write(published.join("x.bin"), b"xyz").unwrap();
    let foreign = p.output_dir.join(ids[1].as_str());
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("x.bin"), b"moi").unwrap();

    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    assert_eq!(got.failure_reason(), None, "{:?}", got.outcome);
    assert_eq!(tree(&published), ["x.bin"], "copie adoptée, pas de doublon");
    shut(app).await;
    let store = w.open_store().await;
    let a = ArtifactRepo::get(&store, &rows[0]).await.unwrap();
    assert_eq!(a.state, ArtifactState::Verified);
    assert_eq!(
        a.local_path.map(PathBuf::from),
        Some(published.join("x.bin"))
    );
    assert_eq!(
        ArtifactRepo::get(&store, &rows[1]).await.unwrap().state,
        ArtifactState::Failed,
        "fichier qui ne correspond pas : non adopté"
    );
    World::close(store).await;
    assert_eq!(std::fs::read(foreign.join("x.bin")).unwrap(), b"moi");
}

/// 2e revue du lot C : pendant qu'une collecte du run tourne (suspendue au
/// milieu de `x.bin`), `collect_run`, la reprise et le journal complet du
/// même run sont refusés (`COLLECTION_IN_PROGRESS` / `RunBusy`), sans rien
/// toucher ni appliquer de verdict ; la collecte en cours finit `verified`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_res_005_operations_on_a_run_being_collected_are_refused() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    let big = vec![7u8; 8 * 1024 * 1024 + 10];
    remote.put_out(&p.run, "x.bin", &big);
    remote.manifest(&p.run, &[("x.bin", big.len() as u64, sha(&big))]);
    remote.put(&p.run, "output.log", b"journal");
    let gated = Gated {
        inner: Arc::clone(&remote.session),
        name: "x.bin".to_owned(),
        from: 8 * 1024 * 1024,
        armed: AtomicBool::new(true),
        reached: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    };
    let app = w.launch();
    let target = CollectTarget {
        run_id: p.run.clone(),
        output_dir: p.output_dir.clone(),
    };
    let (first, ()) = tokio::join!(
        app.svc
            .collect_run(&gated, &LocalVolume, p.run.as_str(), "t"),
        async {
            gated.reached.notified().await;
            let err = app
                .svc
                .collect_run(&*remote.session, &LocalVolume, p.run.as_str(), "t")
                .await
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::CollectionInProgress);
            let store = w.open_store().await;
            assert_eq!(
                collect::recover_interrupted(&store, &LocalVolume, &target)
                    .await
                    .unwrap_err(),
                CollectError::RunBusy
            );
            assert_eq!(
                RunRepo::get(&store, &p.run).await.unwrap().state,
                RunState::Collecting,
                "aucun verdict appliqué par l'appel refusé"
            );
            World::close(store).await;
            assert_eq!(
                collect::download_output_log(&*remote.session, &LocalVolume, &target, 7)
                    .await
                    .unwrap_err(),
                CollectError::RunBusy
            );
            gated.release.notify_one();
        }
    );
    let first = first.unwrap();
    assert_eq!(first.failure_reason(), None, "{:?}", first.outcome);
    assert_eq!(first.run.state, RunState::Succeeded);
    assert_eq!(tree(&p.output_dir.join(p.run.as_str())), ["x.bin"]);
    shut(app).await;
}

/// Volume réel dont la marque tronque le `.part` (contenu modifié après
/// le contrôle d'empreinte).
struct TruncatingVolume;

#[async_trait]
impl OutputVolume for TruncatingVolume {
    async fn available_bytes(&self, dir: &Path) -> std::io::Result<u64> {
        LocalVolume.available_bytes(dir).await
    }
    async fn mark_provenance(&self, path: &Path) -> std::io::Result<()> {
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .set_len(1)?;
        LocalVolume.mark_provenance(path).await
    }
}

/// EXF-DAT-004 et ENF-RES-005 (2e revue du lot C) : le fichier publié est
/// recontrôlé après le lien dur ; une taille différente de celle vérifiée
/// (contenu changé entre le contrôle et la publication) → lien retiré,
/// artefact `failed`, aucun fichier laissé.
#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_004_published_copy_with_wrong_size_is_rejected() {
    let w = World::new();
    let (p, _) = w.prepare(false, 1).await;
    let remote = Remote::new();
    remote.put_out(&p.run, "x.bin", b"xyz");
    remote.manifest(&p.run, &[("x.bin", 3, sha(b"xyz"))]);
    let app = w.launch();
    let got = app
        .svc
        .collect_run(&*remote.session, &TruncatingVolume, p.run.as_str(), "t")
        .await
        .unwrap();
    let a = &got.outcome.as_ref().unwrap().artifacts[0];
    assert_eq!(a.state, ArtifactState::Failed);
    assert_eq!(got.run.failure_reason, Some(FailureReason::DownloadError));
    assert!(tree(&p.output_dir.join(p.run.as_str())).is_empty());
    shut(app).await;
}
