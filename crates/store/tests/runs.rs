//! Dépôts `RunRepo` et `ArtifactRepo` sur SQLite (jalon 5, lot A0, 03 §4
//! et décisions du 2026-12-12). Base temporaire, horloge simulée.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use collabview_core::RuntimeId;
use collabview_core::ports::Clock as _;
use collabview_core::repo::{
    ArtifactRepo, ArtifactState, ArtifactUpdate, FailureReason, NewArtifact, NewProjectFile,
    NewPrompt, NewRun, NewRunInput, PageRequest, Project, ProjectPatch, ProjectRepo, Prompt,
    PromptKind, PromptRepo, RunExecutor, RunKind, RunRepo, RunTransition, StoreError,
};
use collabview_core::state::RunState;
use collabview_store::Storage;
use common::*;

const SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

async fn prompt_of(store: &Storage, p: &Project, title: &str, kind: PromptKind) -> Prompt {
    PromptRepo::create(
        store,
        NewPrompt {
            project_id: p.id.clone(),
            title: title.to_owned(),
            kind,
            body: "x".to_owned(),
            params_schema: "{}".to_owned(),
        },
    )
    .await
    .unwrap()
    .0
}

fn input(name: &str) -> NewRunInput {
    NewRunInput {
        param: "images".to_owned(),
        project_file_id: None,
        remote_name: name.to_owned(),
        local_path: format!("C:/donnees/{name}"),
        size_bytes: 3,
        sha256: SHA.to_owned(),
    }
}

fn new_run(p: &Project, pr: &Prompt, rt: &RuntimeId) -> NewRun {
    NewRun {
        project_id: p.id.clone(),
        prompt_id: pr.id.clone(),
        prompt_version: pr.current_version,
        runtime_id: rt.clone(),
        kind: RunKind::Main,
        executor: None,
        params_json: "{}".to_owned(),
        inputs: Vec::new(),
    }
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

fn invalid_field(e: &StoreError) -> &'static str {
    match e {
        StoreError::InvalidInput { field, .. } => field,
        other => panic!("InvalidInput attendu, reçu {other:?}"),
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    clock: collabview_testkit::clock::SimClock,
    store: Storage,
    project: Project,
    code: Prompt,
    rt: RuntimeId,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let project = project(&store, "p").await;
    let code = prompt_of(&store, &project, "code", PromptKind::Code).await;
    let rt = runtime(&store, &clock, "cv-abcdefgh-01kc0000000000000000000000").await;
    Fixture {
        _dir: dir,
        clock,
        store,
        project,
        code,
        rt,
    }
}

/// Décision n° 6 du 2026-12-12 : les entrées d'un run sont conservées, par
/// rang d'envoi, pour être recontrôlées et renvoyées après un plantage ;
/// nature et exécuteur relus tels qu'écrits.
#[tokio::test(flavor = "multi_thread")]
async fn partial_res_004_run_inputs_kept_in_send_order_for_resume() {
    let f = fixture().await;
    let file = ProjectRepo::add_file(
        &f.store,
        &f.project.id,
        NewProjectFile {
            local_path: "C:/donnees/b.jpg".to_owned(),
            size_bytes: 3,
            sha256: SHA.to_owned(),
        },
    )
    .await
    .unwrap();
    let mut new = new_run(&f.project, &f.code, &f.rt);
    let mut b = input("b.jpg");
    b.project_file_id = Some(file.id.clone());
    new.inputs = vec![b, input("a.jpg")];
    let run = RunRepo::create(&f.store, new).await.unwrap();
    assert_eq!(run.kind, RunKind::Main);
    assert_eq!(run.executor, None);
    assert_eq!(run.state, RunState::Pending);

    let inputs = RunRepo::inputs(&f.store, &run.id).await.unwrap();
    let names: Vec<_> = inputs
        .iter()
        .map(|i| (i.seq, i.remote_name.as_str()))
        .collect();
    assert_eq!(names, vec![(0, "b.jpg"), (1, "a.jpg")]);
    assert_eq!(inputs[0].project_file_id, Some(file.id.clone()));
    assert_eq!(inputs[0].sha256, SHA);
    assert_eq!(inputs[0].run_id, run.id);

    // Référence retirée du projet : l'entrée du run reste, sans lien.
    ProjectRepo::remove_file(&f.store, &f.project.id, &file.id)
        .await
        .unwrap();
    let inputs = RunRepo::inputs(&f.store, &run.id).await.unwrap();
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0].project_file_id, None);
}

/// Entrées invalides refusées en entier : rien n'est écrit (ni run ni
/// entrée).
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_003_run_input_names_confined_or_nothing_written() {
    let f = fixture().await;
    for (names, why) in [
        (vec!["a.jpg", "a.jpg"], "doublon"),
        (vec!["../a.jpg"], "séparateur"),
        (vec!["sous\\a.jpg"], "séparateur Windows"),
        (vec![".."], "parent"),
        (vec![""], "vide"),
        (vec!["c:a.jpg"], "lecteur"),
    ] {
        let mut new = new_run(&f.project, &f.code, &f.rt);
        new.inputs = names.into_iter().map(input).collect();
        let err = RunRepo::create(&f.store, new).await.unwrap_err();
        assert_eq!(invalid_field(&err), "run_input.remote_name", "{why}");
    }
    let mut new = new_run(&f.project, &f.code, &f.rt);
    let mut bad = input("a.jpg");
    bad.sha256 = "zz".to_owned();
    new.inputs = vec![bad];
    let err = RunRepo::create(&f.store, new).await.unwrap_err();
    assert_eq!(invalid_field(&err), "sha256");
    let c = raw(f._dir.path());
    assert_eq!(count(&c, "SELECT count(*) FROM run"), 0);
    assert_eq!(count(&c, "SELECT count(*) FROM run_input"), 0);
}

/// Décision n° 7 du 2026-12-12 : paramètres `files` refusés dans un setup ;
/// nature du run cohérente avec le type du prompt.
#[tokio::test(flavor = "multi_thread")]
async fn partial_run_002_setup_run_refuses_files_and_kind_must_match_prompt() {
    let f = fixture().await;
    let setup = prompt_of(&f.store, &f.project, "setup", PromptKind::Setup).await;

    let mut new = new_run(&f.project, &setup, &f.rt);
    new.kind = RunKind::Setup;
    new.inputs = vec![input("a.jpg")];
    let err = RunRepo::create(&f.store, new).await.unwrap_err();
    assert_eq!(invalid_field(&err), "inputs");

    let mut new = new_run(&f.project, &setup, &f.rt);
    new.kind = RunKind::Main;
    let err = RunRepo::create(&f.store, new).await.unwrap_err();
    assert_eq!(invalid_field(&err), "kind");

    let mut new = new_run(&f.project, &f.code, &f.rt);
    new.kind = RunKind::Setup;
    let err = RunRepo::create(&f.store, new).await.unwrap_err();
    assert_eq!(invalid_field(&err), "kind");

    let mut new = new_run(&f.project, &setup, &f.rt);
    new.kind = RunKind::Setup;
    let run = RunRepo::create(&f.store, new).await.unwrap();
    assert_eq!(run.kind, RunKind::Setup);
    assert_eq!(
        count(&raw(f._dir.path()), "SELECT count(*) FROM run_input"),
        0
    );
}

/// EXF-PRM-004, EXF-DAT-002 : un run de prompt text fige son exécuteur
/// (prompt code du même projet, version existante) ; sans exécuteur ou
/// avec un exécuteur invalide, rien n'est écrit.
#[tokio::test(flavor = "multi_thread")]
async fn partial_prm_004_text_run_freezes_a_valid_executor() {
    let f = fixture().await;
    let text = prompt_of(&f.store, &f.project, "texte", PromptKind::Text).await;
    let other = project(&f.store, "autre").await;
    let foreign = prompt_of(&f.store, &other, "code ailleurs", PromptKind::Code).await;

    let err = RunRepo::create(&f.store, new_run(&f.project, &text, &f.rt))
        .await
        .unwrap_err();
    assert_eq!(invalid_field(&err), "executor_prompt_id");

    for (executor, why) in [
        (text.id.clone(), "exécuteur text"),
        (foreign.id.clone(), "exécuteur d'un autre projet"),
    ] {
        let mut new = new_run(&f.project, &text, &f.rt);
        new.executor = Some(RunExecutor {
            prompt_id: executor,
            version: 1,
        });
        let err = RunRepo::create(&f.store, new).await.unwrap_err();
        assert_eq!(invalid_field(&err), "executor_prompt_id", "{why}");
    }

    // Version absente : refusée par le déclencheur de 0002.
    let mut new = new_run(&f.project, &text, &f.rt);
    new.executor = Some(RunExecutor {
        prompt_id: f.code.id.clone(),
        version: 9,
    });
    let err = RunRepo::create(&f.store, new).await.unwrap_err();
    assert!(matches!(err, StoreError::Constraint { .. }), "{err:?}");

    // Exécuteur sur un prompt code : refusé.
    let mut new = new_run(&f.project, &f.code, &f.rt);
    new.executor = Some(RunExecutor {
        prompt_id: f.code.id.clone(),
        version: 1,
    });
    let err = RunRepo::create(&f.store, new).await.unwrap_err();
    assert_eq!(invalid_field(&err), "executor_prompt_id");
    assert_eq!(count(&raw(f._dir.path()), "SELECT count(*) FROM run"), 0);

    let mut new = new_run(&f.project, &text, &f.rt);
    let executor = RunExecutor {
        prompt_id: f.code.id.clone(),
        version: 1,
    };
    new.executor = Some(executor.clone());
    let run = RunRepo::create(&f.store, new).await.unwrap();
    assert_eq!(run.executor, Some(executor.clone()));
    let again = RunRepo::get(&f.store, &run.id).await.unwrap();
    assert_eq!(again.executor, Some(executor));
}

/// EXF-DAT-005 en base : seuls les arcs de 03 §3.3 passent, par
/// comparaison sur l'état attendu ; raison d'échec obligatoire vers
/// `failed` et seulement là ; `pending → failed` (`launch_error`) et les
/// arcs d'annulation du 2026-12-12 admis, annulation pendant `collecting`
/// refusée.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_005_run_transitions_follow_the_machine_with_compare_and_set() {
    let f = fixture().await;
    let run = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();

    // Arc absent.
    let err = RunRepo::transition(
        &f.store,
        &run.id,
        arc(RunState::Pending, RunState::Succeeded),
    )
    .await
    .unwrap_err();
    assert_eq!(invalid_field(&err), "run.state");
    // Vers failed sans raison, ou raison ailleurs.
    let err = RunRepo::transition(&f.store, &run.id, arc(RunState::Pending, RunState::Failed))
        .await
        .unwrap_err();
    assert_eq!(invalid_field(&err), "failure_reason");
    let mut t = arc(RunState::Pending, RunState::Uploading);
    t.failure_reason = Some(FailureReason::LaunchError);
    let err = RunRepo::transition(&f.store, &run.id, t).await.unwrap_err();
    assert_eq!(invalid_field(&err), "failure_reason");
    // Coût non fini.
    let mut t = arc(RunState::Pending, RunState::Uploading);
    t.estimated_cu = Some(f64::NAN);
    let err = RunRepo::transition(&f.store, &run.id, t).await.unwrap_err();
    assert_eq!(invalid_field(&err), "estimated_cu");

    // État attendu périmé : Constraint, rien d'écrit.
    let err = RunRepo::transition(
        &f.store,
        &run.id,
        arc(RunState::Uploading, RunState::Running),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::Constraint { .. }), "{err:?}");
    assert_eq!(
        RunRepo::get(&f.store, &run.id).await.unwrap().state,
        RunState::Pending
    );

    // pending → failed (launch_error).
    let mut t = arc(RunState::Pending, RunState::Failed);
    t.failure_reason = Some(FailureReason::LaunchError);
    t.ended_at = Some(f.clock.now());
    let failed = RunRepo::transition(&f.store, &run.id, t).await.unwrap();
    assert_eq!(failed.state, RunState::Failed);
    assert_eq!(failed.failure_reason, Some(FailureReason::LaunchError));
    assert_eq!(failed.ended_at, Some(f.clock.now()));

    // Annulation puis fin du processus d'elle-même : running → cancelling
    // → collecting → succeeded.
    let run = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();
    for (from, to) in [
        (RunState::Pending, RunState::Uploading),
        (RunState::Uploading, RunState::Running),
        (RunState::Running, RunState::Cancelling),
        (RunState::Cancelling, RunState::Collecting),
    ] {
        let mut t = arc(from, to);
        if to == RunState::Running {
            t.started_at = Some(f.clock.now());
        }
        RunRepo::transition(&f.store, &run.id, t).await.unwrap();
    }
    let err = RunRepo::transition(
        &f.store,
        &run.id,
        arc(RunState::Collecting, RunState::Cancelling),
    )
    .await
    .unwrap_err();
    assert_eq!(
        invalid_field(&err),
        "run.state",
        "annulation pendant collecting"
    );
    // Processus terminé de lui-même pendant l'annulation : collecte
    // normale, puis issue selon `exit_code`.
    let mut t = arc(RunState::Collecting, RunState::Succeeded);
    t.exit_code = Some(0);
    t.ended_at = Some(f.clock.now());
    t.estimated_cu = Some(0.5);
    let done = RunRepo::transition(&f.store, &run.id, t).await.unwrap();
    assert_eq!(done.state, RunState::Succeeded);
    assert_eq!(done.exit_code, Some(0));
    assert_eq!(done.estimated_cu, Some(0.5));
    assert_eq!(done.started_at, Some(f.clock.now()), "début conservé");

    // cancelling → interrupted.
    let run = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();
    for (from, to) in [
        (RunState::Pending, RunState::Uploading),
        (RunState::Uploading, RunState::Running),
        (RunState::Running, RunState::Cancelling),
        (RunState::Cancelling, RunState::Interrupted),
    ] {
        RunRepo::transition(&f.store, &run.id, arc(from, to))
            .await
            .unwrap();
    }

    // Inconnu.
    let ghost = collabview_core::repo::RunId::parse("01kc0000000000000000000099").unwrap();
    let err = RunRepo::transition(
        &f.store,
        &ghost,
        arc(RunState::Pending, RunState::Uploading),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::NotFound { .. }), "{err:?}");
}

/// Décision D2 de la relecture du 2026-12-12 (03 §3.3) : la raison d'échec
/// doit correspondre à l'arc. `pending → failed` : `launch_error` seule ;
/// `uploading → failed` : `upload_error` ou `launch_error` ;
/// `collecting → failed` : `exit_code`, `timeout`, `upload_error`,
/// `download_error`, `artifact_corrupt`. Toute autre paire est refusée
/// (`InvalidInput`, champ `failure_reason`), rien n'est écrit.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_005_failure_reason_must_match_the_arc() {
    use FailureReason::{
        ArtifactCorrupt, DownloadError, ExitCode, LaunchError, Timeout, UploadError,
    };
    use collabview_core::state::StateMachine as _;
    let f = fixture().await;
    let admitted: [(RunState, &[FailureReason]); 3] = [
        (RunState::Pending, &[LaunchError]),
        (RunState::Uploading, &[UploadError, LaunchError]),
        (
            RunState::Collecting,
            &[
                ExitCode,
                Timeout,
                UploadError,
                DownloadError,
                ArtifactCorrupt,
            ],
        ),
    ];
    let path_to = |state: RunState| -> Vec<(RunState, RunState)> {
        let all = [
            (RunState::Pending, RunState::Uploading),
            (RunState::Uploading, RunState::Running),
            (RunState::Running, RunState::Collecting),
        ];
        let n = match state {
            RunState::Pending => 0,
            RunState::Uploading => 1,
            _ => 3,
        };
        all[..n].to_vec()
    };
    for (from, ok) in admitted {
        for reason in FailureReason::ALL {
            let run = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
                .await
                .unwrap();
            for (a, b) in path_to(from) {
                RunRepo::transition(&f.store, &run.id, arc(a, b))
                    .await
                    .unwrap();
            }
            let mut t = arc(from, RunState::Failed);
            t.failure_reason = Some(reason);
            let got = RunRepo::transition(&f.store, &run.id, t).await;
            if ok.contains(&reason) {
                let run = got.unwrap();
                assert_eq!(run.failure_reason, Some(reason));
            } else {
                let err = got.unwrap_err();
                assert_eq!(
                    invalid_field(&err),
                    "failure_reason",
                    "{} → failed ({})",
                    from.as_str(),
                    reason.as_str()
                );
                let unchanged = RunRepo::get(&f.store, &run.id).await.unwrap();
                assert_eq!(unchanged.state, from, "rien d'écrit");
                assert_eq!(unchanged.failure_reason, None);
            }
        }
    }
}

/// Reprise au démarrage (EXF-RUN-008) et places par runtime (décision
/// n° 8) : seuls les runs non finaux, du plus ancien au plus récent.
#[tokio::test(flavor = "multi_thread")]
async fn partial_run_008_unfinished_runs_listed_oldest_first() {
    let f = fixture().await;
    let a = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();
    f.clock.advance(std::time::Duration::from_secs(1));
    let b = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();
    f.clock.advance(std::time::Duration::from_secs(1));
    let c = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();
    let mut t = arc(RunState::Pending, RunState::Failed);
    t.failure_reason = Some(FailureReason::LaunchError);
    RunRepo::transition(&f.store, &b.id, t).await.unwrap();
    RunRepo::transition(&f.store, &c.id, arc(RunState::Pending, RunState::Uploading))
        .await
        .unwrap();
    let ids: Vec<_> = RunRepo::list_unfinished(&f.store)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, vec![a.id, c.id]);
}

/// Historique d'une version de prompt (EXF-PRM-005) : du plus récent au
/// plus ancien, paginé, limité à la version demandée.
#[tokio::test(flavor = "multi_thread")]
async fn partial_prm_005_runs_listed_by_prompt_version() {
    let f = fixture().await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        let r = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
            .await
            .unwrap();
        ids.push(r.id);
        f.clock.advance(std::time::Duration::from_secs(1));
    }
    let other = prompt_of(&f.store, &f.project, "autre", PromptKind::Code).await;
    RunRepo::create(&f.store, new_run(&f.project, &other, &f.rt))
        .await
        .unwrap();

    let first = RunRepo::list_by_prompt_version(
        &f.store,
        &f.code.id,
        1,
        PageRequest::new(2, None).unwrap(),
    )
    .await
    .unwrap();
    let got: Vec<_> = first.items.iter().map(|r| r.id.clone()).collect();
    assert_eq!(got, vec![ids[2].clone(), ids[1].clone()]);
    let next = first.next.expect("page suivante");
    let second = RunRepo::list_by_prompt_version(
        &f.store,
        &f.code.id,
        1,
        PageRequest::new(2, Some(next)).unwrap(),
    )
    .await
    .unwrap();
    let got: Vec<_> = second.items.iter().map(|r| r.id.clone()).collect();
    assert_eq!(got, vec![ids[0].clone()]);
    assert!(second.next.is_none());
    let none = RunRepo::list_by_prompt_version(
        &f.store,
        &f.code.id,
        2,
        PageRequest::new(10, None).unwrap(),
    )
    .await
    .unwrap();
    assert!(none.items.is_empty());
}

/// Décision n° 4 du 2026-12-12 : `output_bytes_seen` ne recule jamais
/// (reprise depuis cette valeur) ; `output_truncated` une fois vrai le
/// reste ; réécrire la même valeur est sans effet (idempotent).
#[tokio::test(flavor = "multi_thread")]
async fn partial_run_008_output_progress_never_goes_back() {
    let f = fixture().await;
    let run = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();
    let r = RunRepo::record_output_progress(&f.store, &run.id, 100, false)
        .await
        .unwrap();
    assert_eq!((r.output_bytes_seen, r.output_truncated), (100, false));
    let r = RunRepo::record_output_progress(&f.store, &run.id, 100, true)
        .await
        .unwrap();
    assert_eq!((r.output_bytes_seen, r.output_truncated), (100, true));
    let r = RunRepo::record_output_progress(&f.store, &run.id, 250, false)
        .await
        .unwrap();
    assert_eq!((r.output_bytes_seen, r.output_truncated), (250, true));
    let err = RunRepo::record_output_progress(&f.store, &run.id, 249, false)
        .await
        .unwrap_err();
    assert_eq!(invalid_field(&err), "output_bytes_seen");
    assert_eq!(
        RunRepo::get(&f.store, &run.id)
            .await
            .unwrap()
            .output_bytes_seen,
        250
    );
    let ghost = collabview_core::repo::RunId::parse("01kc0000000000000000000099").unwrap();
    let err = RunRepo::record_output_progress(&f.store, &ghost, 1, false)
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound { .. }), "{err:?}");
}

/// EXF-DAT-004 en base : artefacts du manifeste enregistrés tout ou rien ;
/// `verified`/`corrupt` exigent l'empreinte locale.
#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_004_artifacts_recorded_all_or_nothing_and_verified_needs_hash() {
    let f = fixture().await;
    let run = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();
    let item = |p: &str| NewArtifact {
        remote_path: p.to_owned(),
        size_bytes: 3,
        remote_sha256: Some(SHA.to_owned()),
    };
    // Doublon : Constraint, rien d'écrit.
    let err = ArtifactRepo::record_listed(&f.store, &run.id, vec![item("a.stl"), item("a.stl")])
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Constraint { .. }), "{err:?}");
    assert!(
        ArtifactRepo::list_by_run(&f.store, &run.id)
            .await
            .unwrap()
            .is_empty()
    );
    let err = ArtifactRepo::record_listed(&f.store, &run.id, vec![item("")])
        .await
        .unwrap_err();
    assert_eq!(invalid_field(&err), "artifact.remote_path");

    let listed = ArtifactRepo::record_listed(&f.store, &run.id, vec![item("b.stl"), item("a.stl")])
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|a| a.state == ArtifactState::Listed));
    let by_run = ArtifactRepo::list_by_run(&f.store, &run.id).await.unwrap();
    let paths: Vec<_> = by_run.iter().map(|a| a.remote_path.as_str()).collect();
    assert_eq!(paths, vec!["a.stl", "b.stl"]);

    let a = &by_run[0];
    let err = ArtifactRepo::update(
        &f.store,
        &a.id,
        ArtifactUpdate {
            state: ArtifactState::Verified,
            local_path: Some("a.stl".to_owned()),
            sha256: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(invalid_field(&err), "artifact.sha256");
    let err = ArtifactRepo::update(
        &f.store,
        &a.id,
        ArtifactUpdate {
            state: ArtifactState::Verified,
            local_path: None,
            sha256: Some(SHA.to_owned()),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(invalid_field(&err), "artifact.local_path");
    let ok = ArtifactRepo::update(
        &f.store,
        &a.id,
        ArtifactUpdate {
            state: ArtifactState::Verified,
            local_path: Some("a.stl".to_owned()),
            sha256: Some(SHA.to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(ok.state, ArtifactState::Verified);
    assert_eq!(ArtifactRepo::get(&f.store, &a.id).await.unwrap(), ok);

    let ghost = collabview_core::repo::RunId::parse("01kc0000000000000000000099").unwrap();
    let err = ArtifactRepo::record_listed(&f.store, &ghost, vec![item("c.stl")])
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound { .. }), "{err:?}");
}

/// EXF-ART-001 et ENF-RES-005 (revue du lot C) : une collecte rejouée
/// réenregistre le même manifeste sans erreur de base. Une ligne connue
/// (même chemin, même taille, même empreinte distante) est rendue telle
/// quelle, état compris ; un chemin nouveau est inséré `listed` ; une
/// ligne connue dont la taille ou l'empreinte a changé → `Constraint`, rien
/// d'écrit.
#[tokio::test(flavor = "multi_thread")]
async fn partial_art_001_replayed_manifest_keeps_known_rows() {
    let f = fixture().await;
    let run = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
        .await
        .unwrap();
    let item = |p: &str, size: u64| NewArtifact {
        remote_path: p.to_owned(),
        size_bytes: size,
        remote_sha256: Some(SHA.to_owned()),
    };
    let first = ArtifactRepo::record_listed(&f.store, &run.id, vec![item("a.stl", 3)])
        .await
        .unwrap();
    let a = ArtifactRepo::update(
        &f.store,
        &first[0].id,
        ArtifactUpdate {
            state: ArtifactState::Verified,
            local_path: Some("a.stl".to_owned()),
            sha256: Some(SHA.to_owned()),
        },
    )
    .await
    .unwrap();
    let again =
        ArtifactRepo::record_listed(&f.store, &run.id, vec![item("b.stl", 3), item("a.stl", 3)])
            .await
            .unwrap();
    assert_eq!(again.len(), 2);
    assert_eq!(again[1], a, "ligne connue rendue telle quelle");
    assert_eq!(again[0].remote_path, "b.stl");
    assert_eq!(again[0].state, ArtifactState::Listed);
    let err =
        ArtifactRepo::record_listed(&f.store, &run.id, vec![item("c.stl", 3), item("a.stl", 4)])
            .await
            .unwrap_err();
    assert!(matches!(err, StoreError::Constraint { .. }), "{err:?}");
    let paths: Vec<String> = ArtifactRepo::list_by_run(&f.store, &run.id)
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.remote_path)
        .collect();
    assert_eq!(paths, ["a.stl", "b.stl"], "rien d'écrit sur refus");
}

/// ENF-PRIV-004 : l'accord d'envoi est daté une fois ; le redonner ne
/// change pas la date du premier.
#[tokio::test(flavor = "multi_thread")]
async fn partial_priv_004_upload_consent_recorded_once() {
    let f = fixture().await;
    assert_eq!(f.project.upload_consent_at, None);
    let first = ProjectRepo::record_upload_consent(&f.store, &f.project.id)
        .await
        .unwrap();
    assert_eq!(first.upload_consent_at, Some(f.clock.now()));
    f.clock.advance(std::time::Duration::from_secs(60));
    let again = ProjectRepo::record_upload_consent(&f.store, &f.project.id)
        .await
        .unwrap();
    assert_eq!(again.upload_consent_at, first.upload_consent_at);
    let ghost = collabview_core::repo::ProjectId::parse("01kc0000000000000000000099").unwrap();
    let err = ProjectRepo::record_upload_consent(&f.store, &ghost)
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound { .. }), "{err:?}");
}

/// ENF-PRIV-004, décision du 2026-12-12 : l'accord d'envoi est effacé à
/// chaque passage de `sensitive` de faux à vrai (le contexte de l'accord a
/// changé) ; un passage de vrai à faux, ou une modification qui laisse
/// `sensitive` à vrai, le garde.
#[tokio::test(flavor = "multi_thread")]
async fn partial_priv_004_consent_cleared_when_project_becomes_sensitive_again() {
    let f = fixture().await;
    let patch = |sensitive: Option<bool>| ProjectPatch {
        sensitive,
        ..ProjectPatch::default()
    };
    ProjectRepo::update(&f.store, &f.project.id, patch(Some(true)))
        .await
        .unwrap();
    let given = ProjectRepo::record_upload_consent(&f.store, &f.project.id)
        .await
        .unwrap()
        .upload_consent_at;
    assert!(given.is_some());
    // Vrai → vrai : gardé.
    let p = ProjectRepo::update(&f.store, &f.project.id, patch(Some(true)))
        .await
        .unwrap();
    assert_eq!(p.upload_consent_at, given);
    // Vrai → faux : gardé (aucun envoi demandé sans `sensitive`).
    let p = ProjectRepo::update(&f.store, &f.project.id, patch(Some(false)))
        .await
        .unwrap();
    assert_eq!(p.upload_consent_at, given);
    // Faux → vrai : effacé, l'accord sera redemandé.
    let p = ProjectRepo::update(&f.store, &f.project.id, patch(Some(true)))
        .await
        .unwrap();
    assert_eq!(p.upload_consent_at, None);
}

/// Relecture indépendante du lot A0 : deux transitions concurrentes depuis
/// le même état, chacune par sa **propre connexion** (deux `Storage` sur
/// le même fichier) : exactement une réussit, l'autre rend `Constraint`
/// sans rien écrire (comparaison et écriture atomiques, 03 §3.3).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exf_dat_005_concurrent_transitions_from_two_connections_one_wins() {
    let f = fixture().await;
    let (other, _) = open(f._dir.path(), &f.clock);
    for _ in 0..20 {
        let run = RunRepo::create(&f.store, new_run(&f.project, &f.code, &f.rt))
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            RunRepo::transition(
                &f.store,
                &run.id,
                arc(RunState::Pending, RunState::Uploading)
            ),
            RunRepo::transition(&other, &run.id, arc(RunState::Pending, RunState::Cancelled)),
        );
        let final_state = RunRepo::get(&f.store, &run.id).await.unwrap().state;
        match (a, b) {
            (Ok(r), Err(StoreError::Constraint { .. })) => {
                assert_eq!(r.state, RunState::Uploading);
                assert_eq!(final_state, RunState::Uploading);
            }
            (Err(StoreError::Constraint { .. }), Ok(r)) => {
                assert_eq!(r.state, RunState::Cancelled);
                assert_eq!(final_state, RunState::Cancelled);
            }
            other => panic!("une seule transition attendue, reçu {other:?}"),
        }
    }
    other.close().unwrap();
}
