//! Dépôts : projets (EXF-PRJ-001, 002, 004, 005), prompts (EXF-DAT-002,
//! 003, EXF-PRM-001), runs, relevés de solde (EXF-CST-005), pagination
//! (EXF-IPC-004), horodatages (EXF-DAT-006), accès concurrents.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeSet;

use collabview_core::ErrorKind;
use collabview_core::repo::{
    NewProjectFile, NewPrompt, NewRun, PageRequest, ProjectPatch, ProjectRepo, PromptKind,
    PromptRepo, RunRepo, StoreError, UsageRepo, UsageSource,
};
use collabview_core::state::RunState;
use collabview_store::{MAIN_FILE, OUTPUTS_FILE};
use common::*;

fn page(limit: u32, after: Option<String>) -> PageRequest {
    PageRequest::new(limit, after).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_001_crud_on_temporary_base() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);

    // Créer.
    let p = project(&store, "Figurine").await;
    assert_eq!(p.name, "Figurine");
    assert_eq!(p.max_run_minutes, 360);
    assert_eq!(p.setup_params_json, "{}");
    assert!(p.archived_at.is_none());
    assert_eq!(ProjectRepo::get(&store, &p.id).await.unwrap(), p);

    // Renommer et décrire.
    clock.advance(std::time::Duration::from_secs(60));
    let p2 = ProjectRepo::update(
        &store,
        &p.id,
        ProjectPatch {
            name: Some("Figurine 3D".to_owned()),
            description: Some("Image vers maillage".to_owned()),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(p2.name, "Figurine 3D");
    assert_eq!(p2.description, "Image vers maillage");
    assert!(p2.updated_at > p.updated_at);
    assert_eq!(p2.created_at, p.created_at);

    // Archiver : absent de la liste par défaut, présent avec les archivés.
    let archived = ProjectRepo::archive(&store, &p.id).await.unwrap();
    assert!(archived.archived_at.is_some());
    assert!(
        ProjectRepo::list(&store, page(10, None), false)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        ProjectRepo::list(&store, page(10, None), true)
            .await
            .unwrap()
            .items
            .len(),
        1
    );

    // Supprimer.
    ProjectRepo::delete(&store, &p.id).await.unwrap();
    let err = ProjectRepo::get(&store, &p.id).await.unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::NotFound {
                entity: "project",
                ..
            }
        ),
        "{err:?}"
    );
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_001_duplicate_name_is_project_name_taken() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = open(dir.path(), &clock());
    project(&store, "Figurine").await;
    let other = project(&store, "Autre").await;

    let err = ProjectRepo::create(
        &store,
        collabview_core::repo::NewProject {
            name: "Figurine".to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, StoreError::ProjectNameTaken { .. }),
        "{err:?}"
    );
    assert_eq!(err.kind(), ErrorKind::UserAction);

    let err = ProjectRepo::update(
        &store,
        &other.id,
        ProjectPatch {
            name: Some("Figurine".to_owned()),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, StoreError::ProjectNameTaken { .. }),
        "{err:?}"
    );
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prj_001_name_length_outside_1_to_120_is_invalid_input() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = open(dir.path(), &clock());
    let new = |name: String| collabview_core::repo::NewProject {
        name,
        description: String::new(),
        sensitive: false,
        output_dir: None,
    };
    for bad in [String::new(), "a".repeat(121), "é".repeat(121)] {
        let err = ProjectRepo::create(&store, new(bad)).await.unwrap_err();
        assert!(matches!(err, StoreError::InvalidInput { .. }), "{err:?}");
    }
    // 120 caractères, y compris non ASCII : accepté.
    ProjectRepo::create(&store, new("a".repeat(120)))
        .await
        .unwrap();
    ProjectRepo::create(&store, new("é".repeat(120)))
        .await
        .unwrap();
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_prj_002_delete_removes_rows_and_keeps_local_files() {
    let dir = tempfile::tempdir().unwrap();
    let user_files = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "À supprimer").await;
    let keep = project(&store, "À garder").await;
    let rt = runtime(&store, &clock, "cv-abcdefgh-01kc0000000000000000000000").await;

    let input = user_files.path().join("photo.png");
    std::fs::write(&input, b"png").unwrap();
    ProjectRepo::add_file(
        &store,
        &p.id,
        NewProjectFile {
            local_path: input.to_str().unwrap().to_owned(),
            size_bytes: 3,
            sha256: "a".repeat(64),
        },
    )
    .await
    .unwrap();
    let mut prompts = Vec::new();
    for t in ["a", "b", "c"] {
        prompts.push(prompt(&store, &p, t).await);
    }
    let mut runs = Vec::new();
    for i in 0..5 {
        runs.push(run(&store, &p, &prompts[i % 3], &rt).await);
    }
    // Un artefact déjà téléchargé (table artifact sans dépôt au jalon 4).
    let artifact = user_files.path().join("mesh.glb");
    std::fs::write(&artifact, b"glb").unwrap();
    raw(dir.path())
        .execute(
            "INSERT INTO artifact (id, run_id, remote_path, local_path, size_bytes, state)
             VALUES ('01kc0000000000000000000009', ?1, 'out/mesh.glb', ?2, 3, 'verified')",
            [runs[0].id.as_str(), artifact.to_str().unwrap()],
        )
        .unwrap();
    let kept_prompt = prompt(&store, &keep, "k").await;
    run(&store, &keep, &kept_prompt, &rt).await;

    let volumes = ProjectRepo::deletion_volumes(&store, &p.id).await.unwrap();
    assert_eq!(volumes.prompts, 3);
    assert_eq!(volumes.prompt_versions, 3);
    assert_eq!(volumes.files, 1);
    assert_eq!(volumes.runs, 5);
    assert_eq!(volumes.artifacts, 1);
    assert_eq!(ProjectRepo::delete(&store, &p.id).await.unwrap(), volumes);
    store.close().unwrap();

    let c = raw(dir.path());
    assert_eq!(count(&c, "SELECT count(*) FROM project"), 1);
    assert_eq!(count(&c, "SELECT count(*) FROM prompt"), 1);
    assert_eq!(count(&c, "SELECT count(*) FROM prompt_version"), 1);
    assert_eq!(count(&c, "SELECT count(*) FROM project_file"), 0);
    assert_eq!(count(&c, "SELECT count(*) FROM run"), 1);
    assert_eq!(count(&c, "SELECT count(*) FROM artifact"), 0);
    // Les sorties des 5 runs sont en file de purge (EXF-DAT-028).
    assert_eq!(count(&c, "SELECT count(*) FROM pending_output_purge"), 5);
    // Fichiers de l'utilisateur intacts.
    assert_eq!(std::fs::read(&input).unwrap(), b"png");
    assert_eq!(std::fs::read(&artifact).unwrap(), b"glb");
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_prj_004_sensitive_flag_persists() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "Portraits").await;
    assert!(!p.sensitive);
    ProjectRepo::update(
        &store,
        &p.id,
        ProjectPatch {
            sensitive: Some(true),
            ..ProjectPatch::default()
        },
    )
    .await
    .unwrap();
    store.close().unwrap();
    let (store, _) = open(dir.path(), &clock);
    assert!(ProjectRepo::get(&store, &p.id).await.unwrap().sensitive);
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_prj_005_input_file_is_referenced_not_copied() {
    let dir = tempfile::tempdir().unwrap();
    let user_files = tempfile::tempdir().unwrap();
    let (store, _) = open(dir.path(), &clock());
    let p = project(&store, "Entrées").await;
    let input = user_files.path().join("contenu-unique-7f3a.bin");
    std::fs::write(&input, vec![7_u8; 4096]).unwrap();
    let path = input.to_str().unwrap().to_owned();
    let f = ProjectRepo::add_file(
        &store,
        &p.id,
        NewProjectFile {
            local_path: path.clone(),
            size_bytes: 4096,
            sha256: "0f".repeat(32),
        },
    )
    .await
    .unwrap();
    assert_eq!(f.local_path, path);
    assert_eq!(
        ProjectRepo::list_files(&store, &p.id).await.unwrap(),
        vec![f.clone()]
    );

    // Empreinte mal formée : refusée.
    let err = ProjectRepo::add_file(
        &store,
        &p.id,
        NewProjectFile {
            local_path: "autre".to_owned(),
            size_bytes: 1,
            sha256: "XYZ".to_owned(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::InvalidInput { .. }), "{err:?}");

    ProjectRepo::remove_file(&store, &p.id, &f.id)
        .await
        .unwrap();
    store.close().unwrap();
    assert!(input.exists(), "le fichier local n'est jamais touché");
    // Aucune copie dans le dossier de données.
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(
            name.starts_with("collabview.sqlite3") || name.starts_with("outputs.sqlite3"),
            "{name}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_003_update_creates_next_version_and_keeps_old() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    let pr = prompt(&store, &p, "Maillage").await;
    let v1 = PromptRepo::version(&store, &pr.id, 1).await.unwrap();

    let v2 = PromptRepo::update(
        &store,
        &pr.id,
        "print(2)".to_owned(),
        "{\"n\":{}}".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(v2.version, 2);
    assert_eq!(
        PromptRepo::get(&store, &pr.id)
            .await
            .unwrap()
            .current_version,
        2
    );
    assert_eq!(
        PromptRepo::version(&store, &pr.id, 1).await.unwrap(),
        v1,
        "ancienne inchangée"
    );
    let all = PromptRepo::versions(&store, &pr.id).await.unwrap();
    assert_eq!(
        all.iter().map(|v| v.version).collect::<Vec<_>>(),
        vec![1, 2]
    );
    store.close().unwrap();

    // Aucune modification directe possible.
    let err = raw(dir.path())
        .execute("UPDATE prompt_version SET body = 'x' WHERE version = 1", [])
        .unwrap_err();
    assert!(err.to_string().contains("immuable"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn create_run_refuses_prompt_of_another_project() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let a = project(&store, "A").await;
    let b = project(&store, "B").await;
    let prompt_of_b = prompt(&store, &b, "x").await;
    let rt = runtime(&store, &clock, "rt-1").await;
    let err = RunRepo::create(
        &store,
        NewRun {
            project_id: a.id.clone(),
            prompt_id: prompt_of_b.id.clone(),
            prompt_version: 1,
            runtime_id: rt,
            kind: collabview_core::repo::RunKind::Main,
            executor: None,
            params_json: "{}".to_owned(),
            inputs: Vec::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::InvalidInput {
                field: "prompt_id",
                ..
            }
        ),
        "{err:?}"
    );
    store.close().unwrap();
    assert_eq!(count(&raw(dir.path()), "SELECT count(*) FROM run"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_002_run_references_existing_frozen_prompt_version() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    let pr = prompt(&store, &p, "Maillage").await;
    let rt = runtime(&store, &clock, "cv-abcdefgh-01kc0000000000000000000000").await;
    let r = run(&store, &p, &pr, &rt).await;
    assert_eq!(r.state, RunState::Pending);
    assert_eq!(r.prompt_version, 1);
    assert_eq!(RunRepo::get(&store, &r.id).await.unwrap(), r);

    // Version inexistante : refus par la contrainte SQL.
    let err = RunRepo::create(
        &store,
        NewRun {
            project_id: p.id.clone(),
            prompt_id: pr.id.clone(),
            prompt_version: 7,
            runtime_id: rt.clone(),
            kind: collabview_core::repo::RunKind::Main,
            executor: None,
            params_json: "{}".to_owned(),
            inputs: Vec::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::Constraint { .. }), "{err:?}");
    // Runtime inexistant : refus.
    let err = RunRepo::create(
        &store,
        NewRun {
            project_id: p.id.clone(),
            prompt_id: pr.id.clone(),
            prompt_version: 1,
            runtime_id: collabview_core::RuntimeId::parse("absent").unwrap(),
            kind: collabview_core::repo::RunKind::Main,
            executor: None,
            params_json: "{}".to_owned(),
            inputs: Vec::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::Constraint { .. }), "{err:?}");

    // Une nouvelle version ne change pas le run.
    PromptRepo::update(&store, &pr.id, "print(2)".to_owned(), "{}".to_owned())
        .await
        .unwrap();
    assert_eq!(RunRepo::get(&store, &r.id).await.unwrap().prompt_version, 1);
    store.close().unwrap();

    // Modification ou suppression de la version utilisée : refus SQL.
    let c = raw(dir.path());
    c.pragma_update(None, "foreign_keys", "ON").unwrap();
    let err = c
        .execute(
            "UPDATE prompt_version SET body = 'pirate' WHERE version = 1",
            [],
        )
        .unwrap_err();
    assert!(err.to_string().contains("immuable"), "{err}");
    let err = c
        .execute("DELETE FROM prompt_version WHERE version = 1", [])
        .unwrap_err();
    assert!(err.to_string().contains("FOREIGN KEY"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn exf_prm_001_title_already_used_in_the_project_is_prompt_title_taken() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    let other = project(&store, "Q").await;
    let pr = prompt(&store, &p, "Maillage").await;
    let new = |project: &collabview_core::repo::Project| NewPrompt {
        project_id: project.id.clone(),
        title: "Maillage".to_owned(),
        kind: PromptKind::Code,
        body: "pass".to_owned(),
        params_schema: "{}".to_owned(),
    };
    // Création et duplication avec un titre pris → PROMPT_TITLE_TAKEN.
    let err = PromptRepo::create(&store, new(&p)).await.unwrap_err();
    assert!(
        matches!(&err, StoreError::PromptTitleTaken { title } if title == "Maillage"),
        "{err:?}"
    );
    assert_eq!(err.kind(), ErrorKind::UserAction);
    let err = PromptRepo::duplicate(&store, &pr.id, "Maillage".to_owned())
        .await
        .unwrap_err();
    assert!(
        matches!(err, StoreError::PromptTitleTaken { .. }),
        "{err:?}"
    );
    // Même titre dans un autre projet : admis.
    PromptRepo::create(&store, new(&other)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_prm_001_duplicate_and_archive() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = open(dir.path(), &clock());
    let p = project(&store, "P").await;
    let pr = prompt(&store, &p, "Maillage").await;
    let v2 = PromptRepo::update(&store, &pr.id, "print(2)".to_owned(), "{}".to_owned())
        .await
        .unwrap();

    let (copy, copy_v1) = PromptRepo::duplicate(&store, &pr.id, "Maillage (copie)".to_owned())
        .await
        .unwrap();
    assert_ne!(copy.id, pr.id);
    assert_eq!(copy.current_version, 1);
    assert_eq!(copy_v1.version, 1);
    assert_eq!(copy_v1.body, v2.body);
    assert_eq!(copy.kind, PromptKind::Code);

    // Titre déjà pris dans le projet.
    let err = PromptRepo::duplicate(&store, &pr.id, "Maillage".to_owned())
        .await
        .unwrap_err();
    assert!(
        matches!(err, StoreError::PromptTitleTaken { .. }),
        "{err:?}"
    );

    let archived = PromptRepo::archive(&store, &pr.id).await.unwrap();
    assert!(archived.archived_at.is_some());

    // Corps au-delà de 1 048 576 caractères : refus explicite.
    let err = PromptRepo::create(
        &store,
        NewPrompt {
            project_id: p.id.clone(),
            title: "Trop long".to_owned(),
            kind: PromptKind::Text,
            body: "x".repeat(1_048_577),
            params_schema: "{}".to_owned(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::InvalidInput { .. }), "{err:?}");
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_ipc_004_lists_are_cursor_paginated() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    for i in 0..250 {
        project(&store, &format!("Projet {i:03}")).await;
    }
    let mut seen = BTreeSet::new();
    let mut pages = 0;
    let mut after = None;
    loop {
        let pg = ProjectRepo::list(&store, page(100, after), true)
            .await
            .unwrap();
        pages += 1;
        for p in &pg.items {
            assert!(seen.insert(p.name.clone()), "doublon {}", p.name);
        }
        match pg.next {
            Some(c) => after = Some(c),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(seen.len(), 250, "sans manque");

    // Runs d'un projet : du plus récent au plus ancien, sans doublon.
    let p = project(&store, "Runs").await;
    let pr = prompt(&store, &p, "x").await;
    let rt = runtime(&store, &clock, "rt-1").await;
    for _ in 0..7 {
        clock.advance(std::time::Duration::from_millis(1));
        run(&store, &p, &pr, &rt).await;
    }
    let first = RunRepo::list_by_project(&store, &p.id, page(5, None))
        .await
        .unwrap();
    let second = RunRepo::list_by_project(&store, &p.id, page(5, first.next.clone()))
        .await
        .unwrap();
    assert_eq!(first.items.len(), 5);
    assert_eq!(second.items.len(), 2);
    assert!(second.next.is_none());
    assert!(first.items[0].created_at > first.items[4].created_at);
    assert!(first.items[4].created_at > second.items[0].created_at);

    assert!(matches!(
        PageRequest::new(101, None),
        Err(StoreError::InvalidInput { .. })
    ));
    assert!(matches!(
        PageRequest::new(0, None),
        Err(StoreError::InvalidInput { .. })
    ));
    let err = ProjectRepo::list(&store, page(10, Some("n'importe quoi".to_owned())), true)
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::InvalidInput { .. }), "{err:?}");
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_006_timestamps_stored_utc_rfc3339_millis() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    clock.advance(std::time::Duration::from_micros(123_456));
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "Horodatage").await;
    store.close().unwrap();
    let stored: String = raw(dir.path())
        .query_row("SELECT created_at FROM project", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, "2026-12-11T10:00:00.123Z");
    // Aller-retour : l'instant relu est l'instant stocké, à la milliseconde.
    let (store, _) = open(dir.path(), &clock);
    let back = ProjectRepo::get(&store, &p.id).await.unwrap();
    assert_eq!(back.created_at, p.created_at);
    assert_eq!(back.created_at.millisecond(), 123);
    assert_eq!(back.created_at.microsecond(), 123_000);
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_cst_005_two_manual_entries_give_two_samples() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let a = UsageRepo::add_manual(&store, 100.0).await.unwrap();
    clock.advance(std::time::Duration::from_secs(3600));
    let b = UsageRepo::add_manual(&store, 92.5).await.unwrap();
    let list = UsageRepo::list(&store, page(10, None)).await.unwrap();
    assert_eq!(list.items, vec![b.clone(), a.clone()]);
    assert!(list.items.iter().all(|s| s.source == UsageSource::Manual));
    for bad in [f64::NAN, f64::INFINITY, -1.0] {
        assert!(matches!(
            UsageRepo::add_manual(&store, bad).await,
            Err(StoreError::InvalidInput { .. })
        ));
    }
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_writers_are_serialized_without_loss() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = open(dir.path(), &clock());
    let store = std::sync::Arc::new(store);
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..100 {
        let s = std::sync::Arc::clone(&store);
        // Deux tâches par nom : une seule gagne, l'autre reçoit PROJECT_NAME_TAKEN.
        tasks.spawn(async move { project_result(&s, &format!("N{}", i / 2)).await });
    }
    let mut ok = 0;
    let mut taken = 0;
    while let Some(r) = tasks.join_next().await {
        match r.unwrap() {
            Ok(()) => ok += 1,
            Err(StoreError::ProjectNameTaken { .. }) => taken += 1,
            Err(e) => panic!("erreur inattendue {e:?}"),
        }
    }
    assert_eq!((ok, taken), (50, 50));
    let all = ProjectRepo::list(&*store, page(100, None), true)
        .await
        .unwrap();
    assert_eq!(all.items.len(), 50);
    let store = std::sync::Arc::into_inner(store).unwrap();
    store.close().unwrap();
    assert!(dir.path().join(MAIN_FILE).exists());
    assert!(dir.path().join(OUTPUTS_FILE).exists());
}

async fn project_result(store: &collabview_store::Storage, name: &str) -> Result<(), StoreError> {
    ProjectRepo::create(
        store,
        collabview_core::repo::NewProject {
            name: name.to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .map(|_| ())
}
