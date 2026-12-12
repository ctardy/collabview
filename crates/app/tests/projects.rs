//! Projets et prompts par les services de l'application (jalon 4, 07 §1
//! et §2, 08 §4), sur une **vraie** base SQLite temporaire : confirmation
//! native simulée, aucun accès réseau (`Backend::NoServices`), rien d'écrit
//! hors d'un dossier temporaire (ENF-TST-004).
//!
//! Un test qui ne prouve que la part Rust d'un critère d'écran ou d'e2e est
//! nommé `partial_*` (12 §2).

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use collabview_app::error::ErrorCode;
use collabview_app::ipc::parse_input;
use collabview_app::notices::Notices;
use collabview_app::pilot_host::{
    DialogLang, DialogPresenter, DialogText, ExitChoice, NativeConfirm, SharedLang,
};
use collabview_app::project_views::{
    DiffOpView, ProjectListInput, ProjectSaveInput, PromptDiffInput, PromptGetInput,
    PromptKindView, PromptListInput, PromptSaveInput,
};
use collabview_app::services::{AppServices, Backend, PilotInit, ServicesInit};
use collabview_colab::ClientConfig;
use collabview_core::colab::{RuntimeSpecKey, Shape, Variant};
use collabview_core::cost::CuRate;
use collabview_core::ports::Clock;
use collabview_core::repo::{
    NewProject, NewPrompt, NewRun, ProjectRepo, PromptKind, PromptRepo, RunId, RunRepo,
    RuntimeRecord, RuntimeRepo, StoreError,
};
use collabview_core::runtime::Origin;
use collabview_core::state::RuntimeState;
use collabview_engine::config;
use collabview_store::Storage;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::test_epoch;
use serde_json::json;
use tauri::ipc::InvokeBody;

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

struct World {
    dir: tempfile::TempDir,
    clock: SimClock,
}

struct App {
    svc: Arc<AppServices>,
    dialogs: Arc<Dialogs>,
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
        w
    }

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config")
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    /// Fichiers de l'utilisateur (entrées, dossier de sortie).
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

fn new_project(name: &str) -> ProjectSaveInput {
    ProjectSaveInput {
        project_id: None,
        name: name.to_owned(),
        description: String::new(),
        sensitive: false,
        executor_prompt_id: None,
    }
}

fn new_prompt(project: &str, title: &str, kind: PromptKindView, body: &str) -> PromptSaveInput {
    PromptSaveInput {
        prompt_id: None,
        project_id: Some(project.to_owned()),
        title: Some(title.to_owned()),
        kind: Some(kind),
        body: body.to_owned(),
        params_schema: "{}".to_owned(),
    }
}

fn new_version(prompt: &str, body: &str) -> PromptSaveInput {
    PromptSaveInput {
        prompt_id: Some(prompt.to_owned()),
        project_id: None,
        title: None,
        kind: None,
        body: body.to_owned(),
        params_schema: "{}".to_owned(),
    }
}

fn t4() -> RuntimeSpecKey {
    RuntimeSpecKey {
        variant: Variant::Gpu,
        accelerator: "T4".to_owned(),
        shape: Shape::Standard,
    }
}

// ------------------------------------------------------------ EXF-PRJ-002

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_002_delete_shows_volumes_removes_rows_and_keeps_local_files() {
    let w = World::new();
    // Projet avec 3 prompts et 5 runs, préparé directement en base.
    let store = w.open_store().await;
    let p = ProjectRepo::create(
        &store,
        NewProject {
            name: "Image vers 3D".to_owned(),
            description: String::new(),
            sensitive: true,
            output_dir: None,
        },
    )
    .await
    .unwrap();
    let mut prompts = Vec::new();
    for i in 0..3 {
        let (pr, _) = PromptRepo::create(
            &store,
            NewPrompt {
                project_id: p.id.clone(),
                title: format!("prompt {i}"),
                kind: PromptKind::Code,
                body: format!("print({i})"),
                params_schema: "{}".to_owned(),
            },
        )
        .await
        .unwrap();
        prompts.push(pr);
    }
    let now = w.clock.now();
    let rt = collabview_core::RuntimeId::parse("cv-abcdefgh-01kc0000000000000000000000").unwrap();
    RuntimeRepo::insert(
        &store,
        RuntimeRecord {
            id: rt.clone(),
            origin: Origin::App,
            key: t4(),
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
    let mut runs: Vec<RunId> = Vec::new();
    for i in 0..5 {
        let r = RunRepo::create(
            &store,
            NewRun {
                project_id: p.id.clone(),
                prompt_id: prompts[i % 3].id.clone(),
                prompt_version: 1,
                runtime_id: rt.clone(),
                kind: collabview_core::repo::RunKind::Main,
                executor: None,
                params_json: "{}".to_owned(),
                inputs: Vec::new(),
            },
        )
        .await
        .unwrap();
        runs.push(r.id);
    }
    tokio::task::spawn_blocking(move || store.close())
        .await
        .unwrap()
        .unwrap();

    // Fichiers de l'utilisateur : une entrée référencée, un artefact déjà
    // téléchargé dans le dossier de sortie.
    let input = w.user_dir().join("photo.jpg");
    std::fs::write(&input, b"pixels").unwrap();
    let out_dir = w.user_dir().join("sorties");
    let artifact = out_dir
        .join("01kc0000000000000000000000")
        .join("modele.stl");
    std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
    std::fs::write(&artifact, b"solid").unwrap();

    let app = w.launch();
    app.svc
        .project_add_file(p.id.as_str(), Some(&input), "r")
        .await
        .unwrap();

    // Refus : rien n'est supprimé (EXF-UI-005 : annuler → aucune action).
    app.dialogs.answers.lock().unwrap().push_back(false);
    let e = app
        .svc
        .project_delete(p.id.as_str(), "r1")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotConfirmed);
    assert_eq!(
        app.svc
            .project_get(p.id.as_str(), "r")
            .await
            .unwrap()
            .files
            .len(),
        1
    );

    // Le dialogue nomme le projet, affiche les volumes et dit que les
    // fichiers locaux restent.
    let text = app.dialogs.asked.lock().unwrap()[0].message.clone();
    for part in [
        "« Image vers 3D »",
        "3 prompt(s)",
        "3 version(s)",
        "1 référence(s) de fichiers",
        "5 run(s)",
        "ne sont pas supprimés",
    ] {
        assert!(text.contains(part), "{part:?} absent de {text:?}");
    }

    // Accord : lignes supprimées.
    app.dialogs.answers.lock().unwrap().push_back(true);
    let v = app.svc.project_delete(p.id.as_str(), "r2").await.unwrap();
    assert_eq!((v.prompts, v.runs, v.files), (3, 5, 1));
    assert_eq!(
        app.svc
            .project_get(p.id.as_str(), "r")
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    shut(app).await;

    let store = w.open_store().await;
    assert!(matches!(
        ProjectRepo::get(&store, &p.id).await,
        Err(StoreError::NotFound { .. })
    ));
    for pr in &prompts {
        assert!(matches!(
            PromptRepo::get(&store, &pr.id).await,
            Err(StoreError::NotFound { .. })
        ));
    }
    for r in &runs {
        assert!(matches!(
            RunRepo::get(&store, r).await,
            Err(StoreError::NotFound { .. })
        ));
    }
    tokio::task::spawn_blocking(move || store.close())
        .await
        .unwrap()
        .unwrap();
    // Les fichiers de l'utilisateur sont intacts.
    assert_eq!(std::fs::read(&input).unwrap(), b"pixels");
    assert_eq!(std::fs::read(&artifact).unwrap(), b"solid");
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_002_unavailable_dialog_deletes_nothing() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    // Aucune réponse programmée : la boîte native est « indisponible ».
    let e = app.svc.project_delete(&p.id, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ConfirmUnavailable);
    assert!(app.svc.project_get(&p.id, "r").await.is_ok());
}

// ------------------------------------------------------------ EXF-PRJ-004

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_004_sensitive_flag_persists_and_is_on_the_project_view() {
    let w = World::new();
    let app = w.launch();
    let mut input = new_project("Photos");
    input.sensitive = true;
    let p = app.svc.project_save(&input, "r").await.unwrap();
    assert!(p.sensitive);
    let other = app
        .svc
        .project_save(&new_project("Autre"), "r")
        .await
        .unwrap();
    assert!(!other.sensitive);
    shut(app).await;

    // Après un redémarrage, le drapeau est relu sur la fiche, pour ce
    // projet seulement.
    let app = w.launch();
    assert!(
        app.svc
            .project_get(&p.id, "r")
            .await
            .unwrap()
            .project
            .sensitive
    );
    assert!(
        !app.svc
            .project_get(&other.id, "r")
            .await
            .unwrap()
            .project
            .sensitive
    );
    let mut off = new_project("Photos");
    off.project_id = Some(p.id.clone());
    assert!(!app.svc.project_save(&off, "r").await.unwrap().sensitive);
}

// ------------------------------------------------------------ EXF-PRJ-005

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_005_reference_without_copy_then_modified_file_is_input_changed() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let input = w.user_dir().join("entrée-témoin.bin");
    let content = b"contenu-unique-du-fichier-d-entree-0123456789";
    std::fs::write(&input, content).unwrap();
    let added = app
        .svc
        .project_add_file(&p.id, Some(&input), "r")
        .await
        .unwrap()
        .file
        .unwrap();
    assert_eq!(added.size_bytes, content.len() as u64);
    assert_eq!(added.name, "entrée-témoin.bin");
    assert_eq!(added.local_path, input.to_str().unwrap());
    // Sélecteur fermé sans choix : rien n'est ajouté.
    assert!(
        app.svc
            .project_add_file(&p.id, None, "r")
            .await
            .unwrap()
            .file
            .is_none()
    );
    app.svc.check_input_files(&p.id, "r").await.unwrap();

    // Aucune copie dans le dossier de données.
    let mut stack = vec![w.data_dir()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                assert_ne!(std::fs::read(&path).unwrap(), content, "{}", path.display());
            }
        }
    }

    // Fichier modifié (même taille) → INPUT_CHANGED, sans chemin.
    std::fs::write(&input, b"contenu-unique-du-fichier-d-entree-0123456780").unwrap();
    let e = app.svc.check_input_files(&p.id, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InputChanged);
    assert_eq!(e.params["reason"], "modified");
    assert_eq!(e.params["project_file_id"], added.id);
    assert!(e.params.values().all(|v| !v.contains("entrée-témoin")));
    // Fichier absent → INPUT_CHANGED, raison `missing`.
    std::fs::remove_file(&input).unwrap();
    let e = app.svc.check_input_files(&p.id, "r").await.unwrap_err();
    assert_eq!(e.params["reason"], "missing");
    // Retrait de la référence : le recontrôle passe.
    app.svc
        .project_remove_file(&p.id, &added.id, "r")
        .await
        .unwrap();
    app.svc.check_input_files(&p.id, "r").await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_005_file_of_another_project_is_not_removed() {
    let w = World::new();
    let app = w.launch();
    let a = app.svc.project_save(&new_project("A"), "r").await.unwrap();
    let b = app.svc.project_save(&new_project("B"), "r").await.unwrap();
    let input = w.user_dir().join("photo.jpg");
    std::fs::write(&input, b"abc").unwrap();
    let added = app
        .svc
        .project_add_file(&a.id, Some(&input), "r")
        .await
        .unwrap()
        .file
        .unwrap();
    let e = app
        .svc
        .project_remove_file(&b.id, &added.id, "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
    let files = |p: String| {
        let svc = Arc::clone(&app.svc);
        async move { svc.project_get(&p, "r").await.unwrap().files.len() }
    };
    assert_eq!(files(a.id.clone()).await, 1);
    app.svc
        .project_remove_file(&a.id, &added.id, "r")
        .await
        .unwrap();
    assert_eq!(files(a.id.clone()).await, 0);
    // Projet illisible : refusé avant la base.
    assert_eq!(
        code(app.svc.project_remove_file("x", &added.id, "r").await),
        ErrorCode::InvalidInput
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_005_native_picker_opens_only_for_an_existing_project() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let w = World::new();
    let app = w.launch();
    let opened = AtomicBool::new(false);
    let pick = || async {
        opened.store(true, Ordering::SeqCst);
        Ok(None)
    };
    for (bad, expected) in [
        ("pas-un-ulid", ErrorCode::InvalidInput),
        ("01kc0000000000000000000000", ErrorCode::NotFound),
    ] {
        let r = app.svc.pick_for_project(bad, "r", pick).await;
        assert_eq!(code(r), expected, "{bad}");
        assert!(
            !opened.load(Ordering::SeqCst),
            "sélecteur ouvert pour {bad}"
        );
    }
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    assert_eq!(
        app.svc.pick_for_project(&p.id, "r", pick).await.unwrap(),
        None
    );
    assert!(opened.load(Ordering::SeqCst));
}

// ------------------------------------------------- EXF-PRJ-003, EXF-PRM-004

#[tokio::test(flavor = "multi_thread")]
async fn partial_prj_003_output_dir_only_from_the_native_picker_absolute_and_existing() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let pr = app
        .svc
        .prompt_save(
            &new_prompt(&p.id, "code", PromptKindView::Code, "print(1)"),
            "r",
        )
        .await
        .unwrap();
    assert_eq!(
        pr.prompt.launch_blockers,
        [ErrorCode::OutputDirMissing, ErrorCode::RunsNotAvailable]
    );
    // `project_save` n'accepte aucun chemin : champ `output_dir` refusé à
    // la lecture de l'entrée IPC (décision du 2026-12-12).
    let with_dir = json!({
        "project_id": p.id, "name": "P", "description": "", "sensitive": false,
        "executor_prompt_id": null, "output_dir": w.user_dir().to_str().unwrap()
    });
    let e = parse_input::<ProjectSaveInput>(&InvokeBody::Json(with_dir)).unwrap_err();
    assert!(e.contains("output_dir"), "{e}");
    // Choix du sélecteur natif recontrôlé : relatif, absent, fichier → refus.
    let file = w.user_dir().join("pas-un-dossier.txt");
    std::fs::write(&file, b"x").unwrap();
    for bad in [
        PathBuf::from("sorties"),
        w.user_dir().join("dossier-absent"),
        file,
    ] {
        assert_eq!(
            app.svc
                .project_set_output_dir(&p.id, Some(&bad), "r")
                .await
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput,
            "{}",
            bad.display()
        );
    }
    // Sélecteur fermé sans choix : rien n'est modifié.
    let none = app
        .svc
        .project_set_output_dir(&p.id, None, "r")
        .await
        .unwrap();
    assert!(none.project.is_none());
    assert!(
        app.svc
            .project_get(&p.id, "r")
            .await
            .unwrap()
            .project
            .output_dir
            .is_none()
    );
    let set = app
        .svc
        .project_set_output_dir(&p.id, Some(&w.user_dir()), "r")
        .await
        .unwrap()
        .project
        .unwrap();
    assert_eq!(set.output_dir.as_deref(), w.user_dir().to_str());
    // Un `project_save` ultérieur garde le dossier.
    let mut input = new_project("P2");
    input.project_id = Some(p.id.clone());
    let saved = app.svc.project_save(&input, "r").await.unwrap();
    assert_eq!(saved.output_dir.as_deref(), w.user_dir().to_str());
    let pr = app
        .svc
        .prompt_get(
            &PromptGetInput {
                prompt_id: pr.prompt.id.clone(),
                version: None,
            },
            "r",
        )
        .await
        .unwrap();
    // Au jalon 4, seule demeure la raison « runs au jalon 5 ».
    assert_eq!(pr.prompt.launch_blockers, [ErrorCode::RunsNotAvailable]);
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_004_text_prompt_without_executor_shows_no_executor() {
    let w = World::new();
    let app = w.launch();
    let mut input = new_project("P");
    let p = app.svc.project_save(&input, "r").await.unwrap();
    app.svc
        .project_set_output_dir(&p.id, Some(&w.user_dir()), "r")
        .await
        .unwrap();
    let text = app
        .svc
        .prompt_save(
            &new_prompt(&p.id, "consigne", PromptKindView::Text, "Décris l'image."),
            "r",
        )
        .await
        .unwrap();
    assert_eq!(
        text.prompt.launch_blockers,
        [ErrorCode::NoExecutor, ErrorCode::RunsNotAvailable]
    );
    // Un prompt `text` ne peut pas être l'exécuteur ; un prompt `code` oui.
    input.project_id = Some(p.id.clone());
    input.executor_prompt_id = Some(text.prompt.id.clone());
    assert_eq!(
        app.svc.project_save(&input, "r").await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let code = app
        .svc
        .prompt_save(
            &new_prompt(&p.id, "exécuteur", PromptKindView::Code, "print(1)"),
            "r",
        )
        .await
        .unwrap();
    input.executor_prompt_id = Some(code.prompt.id.clone());
    app.svc.project_save(&input, "r").await.unwrap();
    let list = app
        .svc
        .prompt_list(
            &PromptListInput {
                project_id: p.id.clone(),
                cursor: None,
                limit: 10,
            },
            "r",
        )
        .await
        .unwrap();
    let text_now = list.items.iter().find(|i| i.id == text.prompt.id).unwrap();
    assert_eq!(text_now.launch_blockers, [ErrorCode::RunsNotAvailable]);
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_004_archived_code_prompt_is_refused_as_executor() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let code = app
        .svc
        .prompt_save(
            &new_prompt(&p.id, "exécuteur", PromptKindView::Code, "print(1)"),
            "r",
        )
        .await
        .unwrap();
    app.svc.prompt_archive(&code.prompt.id, "r").await.unwrap();
    let mut input = new_project("P");
    input.project_id = Some(p.id.clone());
    input.executor_prompt_id = Some(code.prompt.id.clone());
    let e = app.svc.project_save(&input, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.params["detail"].contains("archivé"), "{e:?}");
    assert!(
        app.svc
            .project_get(&p.id, "r")
            .await
            .unwrap()
            .project
            .executor_prompt_id
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_004_project_stays_editable_after_its_executor_is_archived() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let code = app
        .svc
        .prompt_save(
            &new_prompt(&p.id, "exe", PromptKindView::Code, "print(1)"),
            "r",
        )
        .await
        .unwrap();
    let mut input = new_project("P");
    input.project_id = Some(p.id.clone());
    input.executor_prompt_id = Some(code.prompt.id.clone());
    app.svc.project_save(&input, "r").await.unwrap();
    app.svc.prompt_archive(&code.prompt.id, "r").await.unwrap();
    input.name = "P renommé".into();
    let r = app.svc.project_save(&input, "r").await;
    assert!(r.is_ok(), "renommage refusé : {r:?}");
    // L'exécuteur archivé reste désigné (07 §1).
    let now = app.svc.project_get(&p.id, "r").await.unwrap().project;
    assert_eq!(now.name, "P renommé");
    assert_eq!(now.executor_prompt_id, Some(code.prompt.id.clone()));
}

// ------------------------------------------------------------ EXF-PRM-001

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_001_new_version_duplicate_archive_and_diff_through_the_services() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let v1 = app
        .svc
        .prompt_save(
            &new_prompt(
                &p.id,
                "maillage",
                PromptKindView::Code,
                "import os\nx = 1\nprint(x)\n",
            ),
            "r",
        )
        .await
        .unwrap();
    assert_eq!(v1.prompt.current_version, 1);
    let id = v1.prompt.id.clone();
    // Modification → version n+1 ; l'ancienne reste lisible, inchangée.
    let v2 = app
        .svc
        .prompt_save(
            &new_version(&id, "import os\nx = 2\nprint(x)\ny = 3\n"),
            "r",
        )
        .await
        .unwrap();
    assert_eq!(v2.prompt.current_version, 2);
    assert_eq!(
        v2.versions.iter().map(|v| v.version).collect::<Vec<_>>(),
        [1, 2]
    );
    let old = app
        .svc
        .prompt_get(
            &PromptGetInput {
                prompt_id: id.clone(),
                version: Some(1),
            },
            "r",
        )
        .await
        .unwrap();
    assert_eq!(old.version.body, "import os\nx = 1\nprint(x)\n");
    // Diff : lignes ajoutées et retirées attendues.
    let d = app
        .svc
        .prompt_diff(
            &PromptDiffInput {
                prompt_id: id.clone(),
                from: 1,
                to: 2,
            },
            "r",
        )
        .await
        .unwrap();
    let lines: Vec<(DiffOpView, &str)> = d.lines.iter().map(|l| (l.op, l.text.as_str())).collect();
    assert_eq!(
        lines,
        [
            (DiffOpView::Same, "import os"),
            (DiffOpView::Removed, "x = 1"),
            (DiffOpView::Added, "x = 2"),
            (DiffOpView::Same, "print(x)"),
            (DiffOpView::Added, "y = 3"),
        ]
    );
    // Version absente → NOT_FOUND.
    let e = app
        .svc
        .prompt_diff(
            &PromptDiffInput {
                prompt_id: id.clone(),
                from: 1,
                to: 9,
            },
            "r",
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    // Duplication → nouveau prompt, version 1, corps de la dernière.
    let dup = app
        .svc
        .prompt_duplicate(&id, "maillage (copie)", "r")
        .await
        .unwrap();
    assert_ne!(dup.prompt.id, id);
    assert_eq!(dup.prompt.current_version, 1);
    assert_eq!(dup.version.body, v2.version.body);
    // Titre déjà pris dans le projet → PROMPT_TITLE_TAKEN.
    assert_eq!(
        app.svc
            .prompt_duplicate(&id, "maillage", "r")
            .await
            .unwrap_err()
            .code,
        ErrorCode::PromptTitleTaken
    );
    // Archivage.
    let archived = app.svc.prompt_archive(&id, "r").await.unwrap();
    assert!(archived.archived_at.is_some());
    assert!(archived.launch_blockers.contains(&ErrorCode::ItemArchived));
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_002_prompt_save_refuses_bad_schema_and_unknown_parameter() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let mut input = new_prompt(&p.id, "t", PromptKindView::Code, "x = {{seed}}");
    // Corps qui référence un paramètre absent du schéma.
    let e = app.svc.prompt_save(&input, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.params["detail"].contains("seed"), "{e:?}");
    for bad in [
        "[]",
        "{\"seed\": {\"type\": \"integer\"}}",
        "{\"seed\": {\"type\": \"entier\", \"description\": \"d\"}}",
        "{\"seed\": {\"type\": \"integer\", \"description\": \"d\", \"values\": [\"a\"]}}",
        "{\"seed\": {\"type\": \"integer\", \"description\": \"d\", \"min\": 5, \"max\": 1}}",
        "{\"r\": {\"type\": \"enum\", \"description\": \"d\", \"values\": []}}",
        "{\"f\": {\"type\": \"files\", \"description\": \"d\", \"extensions\": [\"jpg\"]}}",
        "pas du JSON",
    ] {
        input.params_schema = bad.to_owned();
        let e = app.svc.prompt_save(&input, "r").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput, "{bad}");
    }
    input.params_schema = json!({
        "seed": {"type": "integer", "description": "graine", "min": 0, "default": 1},
        "photos": {"type": "files", "description": "photos", "extensions": [".jpg", ".png"], "min": 1, "max": 8},
        "resolution": {"type": "enum", "description": "r", "values": ["low", "high"]},
        "remove_background": {"type": "boolean", "description": "b", "default": true}
    })
    .to_string();
    let ok = app.svc.prompt_save(&input, "r").await.unwrap();
    assert_eq!(ok.version.params_schema, input.params_schema);
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_001_line_endings_are_normalized_to_lf_at_save() {
    // Règle du 2026-12-12 (07 §2) : CRLF et CR seul enregistrés en LF ; un
    // changement de fins de ligne seul ne crée donc aucune différence
    // invisible entre deux versions.
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let v1 = app
        .svc
        .prompt_save(
            &new_prompt(&p.id, "t", PromptKindView::Text, "a\r\nb\rc\n"),
            "r",
        )
        .await
        .unwrap();
    assert_eq!(v1.version.body, "a\nb\nc\n");
    let v2 = app
        .svc
        .prompt_save(&new_version(&v1.prompt.id, "a\nb\r\nc\r\n"), "r")
        .await
        .unwrap();
    assert_eq!(v2.version.body, v1.version.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_003_prompt_save_refuses_a_parameter_inside_a_literal() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    let schema = json!({"f": {"type": "files", "description": "photos"}}).to_string();
    let attack = "x = 1\np = '/content/in/{{f}}'\n";
    for kind in [PromptKindView::Code, PromptKindView::Setup] {
        let mut input = new_prompt(&p.id, &format!("{kind:?}"), kind, attack);
        input.params_schema = schema.clone();
        let e = app.svc.prompt_save(&input, "r").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        let detail = &e.params["detail"];
        assert!(
            detail.contains("\"f\"") && detail.contains("ligne 2"),
            "{detail}"
        );
    }
    // Nouvelle version d'un prompt `code` existant : même refus.
    let mut ok = new_prompt(&p.id, "code", PromptKindView::Code, "p = {{f}}\n");
    ok.params_schema = schema.clone();
    let code = app.svc.prompt_save(&ok, "r").await.unwrap();
    let mut v2 = new_version(&code.prompt.id, "s = f\"{{f}}\"\n");
    v2.params_schema = schema.clone();
    let e = app.svc.prompt_save(&v2, "r").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
    let now = app
        .svc
        .prompt_get(
            &PromptGetInput {
                prompt_id: code.prompt.id.clone(),
                version: None,
            },
            "r",
        )
        .await
        .unwrap();
    assert_eq!(now.version.version, 1);
    // Prompt `text` : rendu brut, non concerné.
    let mut text = new_prompt(&p.id, "texte", PromptKindView::Text, attack);
    text.params_schema = schema;
    app.svc.prompt_save(&text, "r").await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_003_prompt_save_refuses_a_non_utf8_encoding_declaration() {
    let w = World::new();
    let app = w.launch();
    let p = app.svc.project_save(&new_project("P"), "r").await.unwrap();
    // Même sans paramètre : le modèle est lu en UTF-8 (07 §2, 2026-12-12).
    let cookie = "#!/usr/bin/env python\n# -*- coding: utf-7 -*-\nx = 1\n";
    for kind in [PromptKindView::Code, PromptKindView::Setup] {
        let input = new_prompt(&p.id, &format!("{kind:?}"), kind, cookie);
        let e = app.svc.prompt_save(&input, "r").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        let detail = &e.params["detail"];
        assert!(
            detail.contains("\"utf-7\"") && detail.contains("ligne 2"),
            "{detail}"
        );
    }
    // Nouvelle version d'un prompt `code` existant : même refus.
    let code = app
        .svc
        .prompt_save(
            &new_prompt(
                &p.id,
                "code",
                PromptKindView::Code,
                "# coding: utf-8\nx = 1\n",
            ),
            "r",
        )
        .await
        .unwrap();
    let e = app
        .svc
        .prompt_save(&new_version(&code.prompt.id, "# coding: gbk\nx = 1\n"), "r")
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
    // Prompt `text` : non concerné.
    app.svc
        .prompt_save(
            &new_prompt(&p.id, "texte", PromptKindView::Text, cookie),
            "r",
        )
        .await
        .unwrap();
}

// ------------------------------------------------------------ EXF-IPC-004

#[tokio::test(flavor = "multi_thread")]
async fn exf_ipc_004_projects_and_prompts_250_items_in_3_pages_and_limit_101_refused() {
    let w = World::new();
    let app = w.launch();
    let mut created = BTreeSet::new();
    for i in 0..250 {
        let p = app
            .svc
            .project_save(&new_project(&format!("projet {i:03}")), "r")
            .await
            .unwrap();
        created.insert(p.id);
    }
    let mut seen = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = app
            .svc
            .project_list(
                &ProjectListInput {
                    cursor: cursor.clone(),
                    limit: 100,
                    include_archived: false,
                },
                "r",
            )
            .await
            .unwrap();
        pages += 1;
        seen.extend(page.items.into_iter().map(|p| p.id));
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(seen.len(), 250, "doublons ou manques");
    assert_eq!(seen.iter().cloned().collect::<BTreeSet<_>>(), created);
    let e = app
        .svc
        .project_list(
            &ProjectListInput {
                cursor: None,
                limit: 101,
                include_archived: false,
            },
            "r",
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);

    let project = seen[0].clone();
    let mut prompts = BTreeSet::new();
    for i in 0..250 {
        let pr = app
            .svc
            .prompt_save(
                &new_prompt(
                    &project,
                    &format!("prompt {i:03}"),
                    PromptKindView::Code,
                    "pass",
                ),
                "r",
            )
            .await
            .unwrap();
        prompts.insert(pr.prompt.id);
    }
    let mut seen = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = app
            .svc
            .prompt_list(
                &PromptListInput {
                    project_id: project.clone(),
                    cursor: cursor.clone(),
                    limit: 100,
                },
                "r",
            )
            .await
            .unwrap();
        pages += 1;
        seen.extend(page.items.into_iter().map(|p| p.id));
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!((pages, seen.len()), (3, 250));
    assert_eq!(seen.into_iter().collect::<BTreeSet<_>>(), prompts);
    let e = app
        .svc
        .prompt_list(
            &PromptListInput {
                project_id: project,
                cursor: None,
                limit: 101,
            },
            "r",
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidInput);
}

// ------------------------------------------------------------ EXF-IPC-001

fn code<T>(r: Result<T, collabview_app::error::AppError>) -> ErrorCode {
    r.map(|_| ()).unwrap_err().code
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_ipc_001_project_and_prompt_inputs_out_of_rules_are_invalid_input() {
    // Champs inconnus ou absents : refusés à la lecture.
    for bad in [
        json!({"cursor": null, "limit": 10, "include_archived": false, "x": 1}),
        json!({"limit": 10}),
    ] {
        assert!(parse_input::<ProjectListInput>(&InvokeBody::Json(bad)).is_err());
    }
    assert!(
        parse_input::<PromptSaveInput>(&InvokeBody::Json(json!({
            "prompt_id": null, "project_id": null, "title": null, "kind": "python",
            "body": "", "params_schema": "{}"
        })))
        .is_err()
    );
    let w = World::new();
    let app = w.launch();
    let svc = &app.svc;
    assert_eq!(
        code(svc.project_get("pas-un-ulid", "r").await),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        code(svc.project_save(&new_project(&"n".repeat(121)), "r").await),
        ErrorCode::InvalidInput
    );
    let mut long = new_project("P");
    long.description = "d".repeat(10_001);
    assert_eq!(
        code(svc.project_save(&long, "r").await),
        ErrorCode::InvalidInput
    );
    let mut with_executor = new_project("P");
    with_executor.executor_prompt_id = Some("01kc0000000000000000000000".to_owned());
    assert_eq!(
        code(svc.project_save(&with_executor, "r").await),
        ErrorCode::InvalidInput
    );
    let p = svc.project_save(&new_project("P"), "r").await.unwrap();
    assert_eq!(
        code(svc.project_save(&new_project("P"), "r").await),
        ErrorCode::ProjectNameTaken
    );
    // Titre vide ou trop long.
    for title in [String::new(), "t".repeat(121)] {
        assert_eq!(
            code(
                svc.prompt_save(&new_prompt(&p.id, &title, PromptKindView::Code, ""), "r")
                    .await
            ),
            ErrorCode::InvalidInput
        );
    }
    // Création incomplète, version avec des champs de création.
    let mut incomplete = new_prompt(&p.id, "t", PromptKindView::Code, "");
    incomplete.kind = None;
    assert_eq!(
        code(svc.prompt_save(&incomplete, "r").await),
        ErrorCode::InvalidInput
    );
    let pr = svc
        .prompt_save(&new_prompt(&p.id, "t", PromptKindView::Code, ""), "r")
        .await
        .unwrap();
    let mut mixed = new_version(&pr.prompt.id, "");
    mixed.title = Some("x".to_owned());
    assert_eq!(
        code(svc.prompt_save(&mixed, "r").await),
        ErrorCode::InvalidInput
    );
    // Schéma trop gros.
    let mut big = new_version(&pr.prompt.id, "");
    big.params_schema = format!(
        "{{\"a\": {{\"type\": \"string\", \"description\": \"{}\"}}}}",
        "d".repeat(70_000)
    );
    assert_eq!(
        code(svc.prompt_save(&big, "r").await),
        ErrorCode::InvalidInput
    );
    // Curseur illisible.
    assert_eq!(
        code(
            svc.project_list(
                &ProjectListInput {
                    cursor: Some("x".repeat(200)),
                    limit: 10,
                    include_archived: false
                },
                "r"
            )
            .await
        ),
        ErrorCode::InvalidInput
    );
}
