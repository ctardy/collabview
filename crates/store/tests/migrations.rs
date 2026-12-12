//! Cycle de vie des deux bases : migrations (EXF-DAT-010, 011, 013), refus
//! d'une base trop récente (EXF-DAT-012, EXF-DAT-027), corruption
//! (ENF-RES-006), verrou et ouverture concurrente.

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use collabview_core::repo::{NewProject, ProjectRepo, StoreError};
use collabview_store::{
    BACKUP_DIR, MAIN_FILE, MAIN_SCHEMA_VERSION, OUTPUTS_FILE, OUTPUTS_SCHEMA_VERSION,
    OutputsOpening, Storage, list_backups, restore_backup, set_aside_corrupt,
};
use common::*;

#[test]
fn exf_dat_010_empty_base_reaches_latest_version() {
    let dir = tempfile::tempdir().unwrap();
    let (store, report) = open(dir.path(), &clock());
    assert_eq!(report.main_migrations, vec![1, 2]);
    assert_eq!(report.outputs_migrations, vec![1]);
    store.close().unwrap();

    assert_eq!(
        user_version(&dir.path().join(MAIN_FILE)),
        MAIN_SCHEMA_VERSION
    );
    assert_eq!(
        user_version(&dir.path().join(OUTPUTS_FILE)),
        OUTPUTS_SCHEMA_VERSION
    );
    // Réglages de 03 §4.
    let c = raw(dir.path());
    let mode: String = c
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let auto_vacuum: i64 = c
        .pragma_query_value(None, "auto_vacuum", |r| r.get(0))
        .unwrap();
    assert_eq!(auto_vacuum, 2, "auto_vacuum=INCREMENTAL");
}

#[test]
fn exf_dat_010_each_migration_applied_once() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, first) = open(dir.path(), &clock);
    assert_eq!(first.main_migrations, vec![1, 2]);
    store.close().unwrap();

    let (store, second) = open(dir.path(), &clock);
    assert!(second.main_migrations.is_empty());
    assert!(second.outputs_migrations.is_empty());
    assert!(
        second.backup.is_none(),
        "aucune migration, aucune sauvegarde"
    );
    store.close().unwrap();
    assert_eq!(
        user_version(&dir.path().join(MAIN_FILE)),
        MAIN_SCHEMA_VERSION
    );
}

/// ENF-RES-005 (partiel : le bandeau rouge relève de l'interface) : fichier
/// en lecture seule → ouverture en lecture seule explicite, signalée ;
/// lectures possibles ; toute écriture → `ReadOnly`.
#[tokio::test(flavor = "multi_thread")]
async fn partial_res_005_read_only_file_opens_in_explicit_read_only_mode() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, report) = open(dir.path(), &clock);
    assert!(!report.read_only);
    let p = project(&store, "Avant").await;
    store.close().unwrap();

    let main = dir.path().join(MAIN_FILE);
    let set_ro = |ro: bool| {
        let mut perm = std::fs::metadata(&main).unwrap().permissions();
        perm.set_readonly(ro);
        std::fs::set_permissions(&main, perm).unwrap();
    };
    set_ro(true);
    let before = sha256_file(&main);
    // Tâche à part : une panique est rattrapée pour rendre ses droits au
    // fichier avant d'échouer (le dossier temporaire doit être supprimable).
    let (dir_path, clock2, pid) = (dir.path().to_path_buf(), clock.clone(), p.id.clone());
    let outcome = tokio::spawn(async move {
        let (store, report) = open(&dir_path, &clock2);
        assert!(report.read_only, "lecture seule signalée");
        assert_eq!(ProjectRepo::get(&store, &pid).await.unwrap().name, "Avant");
        let err = ProjectRepo::create(
            &store,
            NewProject {
                name: "Après".to_owned(),
                description: String::new(),
                sensitive: false,
                output_dir: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, StoreError::ReadOnly { file: MAIN_FILE });
        let run_id = collabview_core::repo::RunId::parse("01kc0000000000000000000002").unwrap();
        let err = store
            .append_output(&run_id, 0, 0, b"x".to_vec())
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::ReadOnly { .. }), "{err:?}");
        store.close().unwrap();
    })
    .await;
    set_ro(false);
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
    assert_eq!(sha256_file(&main), before, "aucune écriture");
}

#[test]
fn exf_dat_012_too_new_base_is_refused_without_write() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join(MAIN_FILE);
    {
        let c = rusqlite::Connection::open(&main).unwrap();
        c.execute_batch("CREATE TABLE futur (x INTEGER);").unwrap();
        c.pragma_update(None, "user_version", 999).unwrap();
    }
    let before = sha256_file(&main);

    let clock = clock();
    let c: Arc<dyn collabview_core::ports::Clock> = Arc::new(clock);
    let err = Storage::open(dir.path(), c).err().expect("refus");
    assert_eq!(
        err,
        StoreError::TooNew {
            file: MAIN_FILE,
            found: 999,
            supported: MAIN_SCHEMA_VERSION
        }
    );
    assert!(err.to_string().contains("999"), "message explicite : {err}");
    assert_eq!(sha256_file(&main), before, "empreinte du fichier inchangée");
    assert!(!dir.path().join(BACKUP_DIR).exists(), "aucune sauvegarde");
    assert!(
        !dir.path().join(OUTPUTS_FILE).exists(),
        "aucune autre écriture"
    );
}

/// Base trop récente en mode WAL avec un `-wal` non intégré (application
/// plus récente arrêtée brutalement) : le refus ne doit pas non plus faire
/// le point de contrôle du `-wal` dans le fichier (EXF-DAT-012).
#[test]
fn exf_dat_012_too_new_base_with_pending_wal_is_refused_without_write() {
    let src = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let c = rusqlite::Connection::open(src.path().join(MAIN_FILE)).unwrap();
    c.pragma_update(None, "journal_mode", "WAL").unwrap();
    c.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    c.execute_batch("CREATE TABLE futur (x INTEGER); INSERT INTO futur VALUES (1);")
        .unwrap();
    c.pragma_update(None, "user_version", 999).unwrap();
    // Copie pendant que la connexion est ouverte : `-wal` non intégré.
    for suffix in ["", "-wal", "-shm"] {
        let name = format!("{MAIN_FILE}{suffix}");
        std::fs::copy(src.path().join(&name), dir.path().join(&name)).unwrap();
    }
    drop(c);
    let main = dir.path().join(MAIN_FILE);
    let wal = dir.path().join(format!("{MAIN_FILE}-wal"));
    let (before, wal_before) = (sha256_file(&main), sha256_file(&wal));

    let c: Arc<dyn collabview_core::ports::Clock> = Arc::new(clock());
    let err = Storage::open(dir.path(), c).err().expect("refus");
    assert!(
        matches!(err, StoreError::TooNew { found: 999, .. }),
        "{err:?}"
    );
    assert_eq!(sha256_file(&main), before, "empreinte du fichier inchangée");
    assert_eq!(sha256_file(&wal), wal_before, "-wal non intégré au fichier");
}

#[test]
fn exf_dat_013_outputs_migration_0001_on_empty_base() {
    let dir = tempfile::tempdir().unwrap();
    let (store, report) = open(dir.path(), &clock());
    assert_eq!(report.outputs, OutputsOpening::Created);
    store.close().unwrap();
    let c = raw_outputs(dir.path());
    c.execute(
        "INSERT INTO run_output_chunk (run_id, seq, byte_offset, data) VALUES ('r', 0, 0, x'00')",
        [],
    )
    .unwrap();
}

#[test]
fn partial_dat_027_a_too_new_outputs_refused_file_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let outputs = dir.path().join(OUTPUTS_FILE);
    {
        let c = rusqlite::Connection::open(&outputs).unwrap();
        c.execute_batch("CREATE TABLE futur (x INTEGER);").unwrap();
        c.pragma_update(None, "user_version", 999).unwrap();
    }
    let before = sha256_file(&outputs);
    let c: Arc<dyn collabview_core::ports::Clock> = Arc::new(clock());
    let err = Storage::open(dir.path(), c).err().expect("refus");
    assert_eq!(
        err,
        StoreError::TooNew {
            file: OUTPUTS_FILE,
            found: 999,
            supported: OUTPUTS_SCHEMA_VERSION
        }
    );
    assert_eq!(sha256_file(&outputs), before);
}

#[test]
fn partial_dat_027_c_outputs_migration_applied_once() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, first) = open(dir.path(), &clock);
    assert_eq!(first.outputs_migrations, vec![1]);
    store.close().unwrap();
    let (store, second) = open(dir.path(), &clock);
    assert!(second.outputs_migrations.is_empty());
    assert_eq!(second.outputs, OutputsOpening::Existing);
    store.close().unwrap();
}

#[test]
fn partial_res_006_corrupt_main_base_is_reported_never_recreated() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    store.close().unwrap();
    // Une sauvegarde de la veille existe.
    let (store, _) = open(dir.path(), &clock);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        project(&store, "Veille").await;
        store.backup_if_due().await.unwrap().expect("sauvegarde");
    });
    store.close().unwrap();

    // Corruption à la main : en-tête écrasé.
    let main = dir.path().join(MAIN_FILE);
    let mut bytes = std::fs::read(&main).unwrap();
    bytes[..16].copy_from_slice(b"pas une base !!!");
    std::fs::write(&main, &bytes).unwrap();
    let before = sha256_file(&main);

    let c: Arc<dyn collabview_core::ports::Clock> = Arc::new(clock.clone());
    let err = Storage::open(dir.path(), c).err().expect("refus");
    assert!(
        matches!(
            err,
            StoreError::Corrupt {
                file: MAIN_FILE,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(sha256_file(&main), before, "jamais recréée ni réécrite");

    // Choix de l'utilisateur : mettre de côté, puis restaurer la sauvegarde.
    let aside = set_aside_corrupt(dir.path(), collabview_core::ports::Clock::now(&clock)).unwrap();
    assert!(aside.exists());
    assert!(!main.exists());
    let backups = list_backups(dir.path()).unwrap();
    restore_backup(dir.path(), &backups[0].path).unwrap();
    let (store, _) = open(dir.path(), &clock);
    rt.block_on(async {
        let page = ProjectRepo::list(
            &store,
            collabview_core::repo::PageRequest::new(10, None).unwrap(),
            true,
        )
        .await
        .unwrap();
        assert_eq!(page.items[0].name, "Veille", "données de la veille");
    });
    store.close().unwrap();
}

#[test]
fn partial_res_006_page_corruption_detected_by_quick_check() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for i in 0..200 {
            project(&store, &format!("Projet {i:03} {}", "x".repeat(80))).await;
        }
    });
    store.close().unwrap();
    // Checkpoint complet puis corruption de pages au milieu du fichier.
    {
        let c = raw(dir.path());
        c.pragma_update(None, "journal_mode", "DELETE").unwrap();
    }
    let main = dir.path().join(MAIN_FILE);
    let mut bytes = std::fs::read(&main).unwrap();
    let page = 4096;
    assert!(bytes.len() > 6 * page);
    for b in &mut bytes[3 * page..5 * page] {
        *b = 0xA5;
    }
    std::fs::write(&main, &bytes).unwrap();

    let (store, _) = open(dir.path(), &clock);
    let err = rt.block_on(store.quick_check()).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::Corrupt {
                file: MAIN_FILE,
                ..
            }
        ),
        "{err:?}"
    );
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn locked_base_fails_explicitly_after_busy_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    // Autre connexion (même effet qu'un autre processus : verrou de l'OS)
    // qui garde le verrou d'écriture.
    let other = raw(dir.path());
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let started = Instant::now();
    let err = ProjectRepo::create(
        &store,
        NewProject {
            name: "Bloqué".to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, StoreError::Locked);
    assert_eq!(err.kind(), collabview_core::ErrorKind::Retryable);
    assert!(
        started.elapsed() >= Duration::from_millis(4900),
        "busy_timeout = 5000"
    );

    other.execute_batch("ROLLBACK").unwrap();
    project(&store, "Débloqué").await;
    store.close().unwrap();
}

#[test]
fn concurrent_first_open_applies_migrations_once() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let dir = dir.path().to_path_buf();
            let clock = clock.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                let c: Arc<dyn collabview_core::ports::Clock> = Arc::new(clock);
                Storage::open(&dir, c)
            })
        })
        .collect();
    let mut applied = Vec::new();
    for h in handles {
        let (store, report) = h.join().unwrap().expect("ouverture concurrente");
        applied.extend(report.main_migrations);
        store.close().unwrap();
    }
    applied.sort_unstable();
    assert_eq!(
        applied,
        vec![1, 2],
        "chaque migration appliquée une seule fois"
    );
}
