//! Sorties et maintenance : `outputs.sqlite3` (EXF-DAT-026, 027), purge
//! entre les deux fichiers (EXF-DAT-028), rétention (EXF-DAT-021), plafond
//! global (EXF-DAT-025), sauvegarde quotidienne (EXF-DAT-023).

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use collabview_core::repo::RunRepo;
use collabview_store::{BACKUP_DIR, BACKUPS_KEPT, OUTPUTS_FILE, OutputsOpening, list_backups};
use common::*;

const DAY: Duration = Duration::from_secs(86_400);
const MIB: usize = 1024 * 1024;

#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_028_crash_between_delete_and_purge_then_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    let pr = prompt(&store, &p, "x").await;
    let rt = runtime(&store, &clock, "rt-1").await;
    let r = run(&store, &p, &pr, &rt).await;
    for seq in 0..3_u64 {
        store
            .append_output(&r.id, seq, seq * 4, b"abcd".to_vec())
            .await
            .unwrap();
    }
    collabview_core::repo::ProjectRepo::delete(&store, &p.id)
        .await
        .unwrap();
    // Plantage : fermeture avant la purge.
    store.close().unwrap();
    assert_eq!(
        count(
            &raw(dir.path()),
            "SELECT count(*) FROM pending_output_purge"
        ),
        1
    );
    assert_eq!(
        count(
            &raw_outputs(dir.path()),
            "SELECT count(*) FROM run_output_chunk"
        ),
        3
    );

    // Morceau orphelin injecté (run inconnu de collabview.sqlite3).
    raw_outputs(dir.path())
        .execute(
            "INSERT INTO run_output_chunk (run_id, seq, byte_offset, data) VALUES ('01kc00000000000000000orphan', 0, 0, x'00')",
            [],
        )
        .unwrap();

    // Redémarrage : file reprise et balayage.
    let (store, _) = open(dir.path(), &clock);
    let report = store.startup_maintenance().await.unwrap();
    assert_eq!(report.purged_from_queue, 1);
    assert_eq!(report.orphans_swept, 1);
    store.close().unwrap();
    assert_eq!(
        count(
            &raw(dir.path()),
            "SELECT count(*) FROM pending_output_purge"
        ),
        0
    );
    assert_eq!(
        count(
            &raw_outputs(dir.path()),
            "SELECT count(*) FROM run_output_chunk"
        ),
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_021_retention_purges_old_outputs_keeps_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    let pr = prompt(&store, &p, "x").await;
    let rt = runtime(&store, &clock, "rt-1").await;
    let old = run(&store, &p, &pr, &rt).await;
    clock.advance(2 * DAY);
    let recent = run(&store, &p, &pr, &rt).await;
    for r in [&old, &recent] {
        store
            .append_output(&r.id, 0, 0, b"sortie".to_vec())
            .await
            .unwrap();
    }
    raw(dir.path())
        .execute(
            "INSERT INTO artifact (id, run_id, remote_path, size_bytes, state)
             VALUES ('01kc0000000000000000000009', ?1, 'out/a.glb', 3, 'listed')",
            [old.id.as_str()],
        )
        .unwrap();
    // old : 181 jours ; recent : 179 jours.
    clock.advance(179 * DAY);

    assert_eq!(store.purge_expired_outputs(180).await.unwrap(), 1);
    assert!(store.output_chunks(&old.id).await.unwrap().is_empty());
    assert_eq!(store.output_chunks(&recent.id).await.unwrap().len(), 1);
    let old_after = RunRepo::get(&store, &old.id).await.unwrap();
    assert!(
        old_after.output_purged,
        "ligne run présente, indication output_purged"
    );
    assert!(
        !RunRepo::get(&store, &recent.id)
            .await
            .unwrap()
            .output_purged
    );
    store.close().unwrap();
    assert_eq!(count(&raw(dir.path()), "SELECT count(*) FROM artifact"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_025_global_cap_purges_oldest_first() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    let pr = prompt(&store, &p, "x").await;
    let rt = runtime(&store, &clock, "rt-1").await;
    let mut runs = Vec::new();
    let chunk = vec![0x5A_u8; MIB];
    for _ in 0..10 {
        clock.advance(Duration::from_secs(60));
        let r = run(&store, &p, &pr, &rt).await;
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
        let purged = RunRepo::get(&store, &r.id).await.unwrap().output_purged;
        assert_eq!(purged, i < 5, "run {i}");
        assert_eq!(store.output_chunks(&r.id).await.unwrap().is_empty(), i < 5);
    }
    let sizes = store.file_sizes().await.unwrap();
    assert!(sizes.main_bytes > 0);
    assert!(sizes.outputs_bytes > 0);
    assert_eq!(sizes.backups_bytes, 0);
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_026_lost_outputs_file_marks_runs_output_lost() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    let pr = prompt(&store, &p, "x").await;
    let rt = runtime(&store, &clock, "rt-1").await;
    let with_output = run(&store, &p, &pr, &rt).await;
    let without_output = run(&store, &p, &pr, &rt).await;
    store
        .append_output(&with_output.id, 0, 0, b"x".to_vec())
        .await
        .unwrap();
    store.close().unwrap();
    raw(dir.path())
        .execute(
            "UPDATE run SET output_bytes_seen = 1 WHERE id = ?1",
            [with_output.id.as_str()],
        )
        .unwrap();
    std::fs::remove_file(dir.path().join(OUTPUTS_FILE)).unwrap();

    let (store, report) = open(dir.path(), &clock);
    assert_eq!(report.outputs, OutputsOpening::Created);
    assert_eq!(report.runs_marked_output_lost, 1);
    assert!(
        RunRepo::get(&store, &with_output.id)
            .await
            .unwrap()
            .output_lost
    );
    assert!(
        !RunRepo::get(&store, &without_output.id)
            .await
            .unwrap()
            .output_lost
    );
    // Métadonnées intactes, application fonctionnelle.
    project(&store, "Encore utilisable").await;
    store.close().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_027_b_corrupt_outputs_renamed_and_recreated() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    let pr = prompt(&store, &p, "x").await;
    let rt = runtime(&store, &clock, "rt-1").await;
    let r = run(&store, &p, &pr, &rt).await;
    store.close().unwrap();
    raw(dir.path())
        .execute("UPDATE run SET output_bytes_seen = 10", [])
        .unwrap();
    let outputs = dir.path().join(OUTPUTS_FILE);
    std::fs::write(&outputs, vec![0xEE_u8; 8192]).unwrap();

    let (store, report) = open(dir.path(), &clock);
    let OutputsOpening::RecreatedAfterCorruption { set_aside } = &report.outputs else {
        panic!(
            "attendu : recréé après corruption, obtenu {:?}",
            report.outputs
        );
    };
    assert_eq!(
        std::fs::read(set_aside).unwrap(),
        vec![0xEE_u8; 8192],
        "fichier renommé, conservé"
    );
    assert_eq!(report.runs_marked_output_lost, 1);
    assert!(RunRepo::get(&store, &r.id).await.unwrap().output_lost);
    store.quick_check_outputs().await.unwrap();
    store.close().unwrap();
    assert_eq!(
        user_version(&outputs),
        collabview_store::OUTPUTS_SCHEMA_VERSION
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_dat_023_daily_backup_every_24h_keeps_seven() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    project(&store, "P").await;
    let first = store
        .backup_if_due()
        .await
        .unwrap()
        .expect("première sauvegarde");
    assert!(
        store.backup_if_due().await.unwrap().is_none(),
        "moins de 24 h"
    );
    clock.advance(Duration::from_secs(23 * 3600));
    assert!(store.backup_if_due().await.unwrap().is_none());
    for _ in 0..7 {
        clock.advance(DAY);
        store
            .backup_if_due()
            .await
            .unwrap()
            .expect("sauvegarde due");
    }
    let backups = list_backups(dir.path()).unwrap();
    assert_eq!(backups.len(), BACKUPS_KEPT);
    assert!(!first.exists(), "la plus ancienne est supprimée à la 8e");
    assert!(backups.windows(2).all(|w| w[0].taken_at > w[1].taken_at));
    // Sauvegarde de collabview.sqlite3 seulement (sans les sorties).
    for entry in std::fs::read_dir(dir.path().join(BACKUP_DIR)).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(name.starts_with("collabview-"), "{name}");
    }
    let sizes = store.file_sizes().await.unwrap();
    assert!(sizes.backups_bytes > 0);
    store.close().unwrap();
}

/// Périmètre de la suppression complète (EXF-DAT-024) : seuls les fichiers
/// créés par la base sont listés (bases, journaux SQLite, fichiers mis de
/// côté, sauvegardes) ; un fichier au nom inconnu ne l'est jamais.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_store_files_lists_only_files_of_the_base() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    project(&store, "P").await;
    store.backup_if_due().await.unwrap().expect("sauvegarde");
    store.close().unwrap();
    std::fs::write(
        dir.path()
            .join("collabview.sqlite3.corrupt-20261211T080000000Z"),
        b"x",
    )
    .unwrap();
    std::fs::write(dir.path().join("notes-de-l-utilisateur.txt"), b"x").unwrap();
    std::fs::write(dir.path().join("collabview.sqlite3.bak"), b"x").unwrap();
    std::fs::write(dir.path().join(BACKUP_DIR).join("autre.sqlite3"), b"x").unwrap();
    let names: Vec<(bool, String)> = collabview_store::store_files(dir.path())
        .unwrap()
        .into_iter()
        .map(|f| {
            (
                f.backup,
                f.path.file_name().unwrap().to_string_lossy().into_owned(),
            )
        })
        .collect();
    let has = |n: &str| names.iter().any(|(_, x)| x == n);
    assert!(has("collabview.sqlite3"), "{names:?}");
    assert!(has(OUTPUTS_FILE), "{names:?}");
    assert!(
        has("collabview.sqlite3.corrupt-20261211T080000000Z"),
        "{names:?}"
    );
    assert_eq!(names.iter().filter(|(b, _)| *b).count(), 1, "{names:?}");
    for unknown in [
        "notes-de-l-utilisateur.txt",
        "collabview.sqlite3.bak",
        "autre.sqlite3",
    ] {
        assert!(!has(unknown), "{unknown} listé : {names:?}");
    }
}

/// Export (EXF-DAT-024) : une table que l'export ne connaît pas le fait
/// échouer (jamais d'export incomplet silencieux), sans dossier laissé ;
/// une destination existante n'est jamais écrasée.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_export_refuses_unknown_table_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    project(&store, "P").await;
    let first = store.export_to(dest.path(), "0.1.0").await.unwrap();
    assert!(first.dir.join(collabview_store::EXPORT_JSON).exists());
    let again = store.export_to(dest.path(), "0.1.0").await;
    assert!(again.is_err(), "même horodatage : jamais d'écrasement");
    store.close().unwrap();
    raw(dir.path())
        .execute("CREATE TABLE table_inconnue (x INTEGER)", [])
        .unwrap();
    clock.advance(Duration::from_secs(1));
    let (store, _) = open(dir.path(), &clock);
    let e = store.export_to(dest.path(), "0.1.0").await.unwrap_err();
    assert!(format!("{e:?}").contains("table_inconnue"), "{e:?}");
    store.close().unwrap();
    let left: Vec<_> = std::fs::read_dir(dest.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left.len(), 1, "aucun dossier partiel laissé : {left:?}");
}

/// Export (EXF-DAT-024, mutation M5 de la revue) : un `prompt_id` lu en
/// base qui n'est pas alphanumérique, ou qui contient une traversée de
/// chemin, fait échouer l'export ; aucun fichier n'est écrit hors du
/// dossier de l'export, et rien de partiel ne reste.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_export_refuses_prompt_id_not_alphanumeric_or_with_path_traversal() {
    for bad in [
        "../../../evade",
        r"..\..\..\evade",
        "..",
        "id.avec.points",
        "id/avec/barre",
        "id avec espace",
        "",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let outer = tempfile::tempdir().unwrap();
        let dest = outer.path().join("a").join("b").join("c");
        std::fs::create_dir_all(&dest).unwrap();
        let clock = clock();
        let (store, _) = open(dir.path(), &clock);
        project(&store, "P").await;
        let c = raw(dir.path());
        // Ligne impossible par les dépôts : injectée à la main.
        c.pragma_update(None, "foreign_keys", false).unwrap();
        c.execute(
            "INSERT INTO prompt_version (prompt_id, version, body, params_schema, created_at) \
                 VALUES (?1, 1, 'corps', '{}', '2026-12-12T00:00:00.000Z')",
            [bad],
        )
        .unwrap();
        let e = store.export_to(&dest, "0.1.0").await.unwrap_err();
        assert!(
            format!("{e:?}").contains("prompt_version.prompt_id"),
            "{bad:?} : {e:?}"
        );
        store.close().unwrap();
        let mut left = Vec::new();
        let mut stack = vec![outer.path().to_path_buf()];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap() {
                let p = entry.unwrap().path();
                if p.is_dir() {
                    stack.push(p.clone());
                } else {
                    left.push(p);
                }
            }
        }
        assert!(left.is_empty(), "{bad:?} : fichiers écrits {left:?}");
        assert_eq!(
            std::fs::read_dir(&dest).unwrap().count(),
            0,
            "{bad:?} : dossier partiel laissé"
        );
    }
}

/// Export (EXF-DAT-024, course du `.part`) : un dossier `.part` du même
/// nom déjà présent (autre export, tiers) n'est ni réutilisé ni supprimé ;
/// l'export échoue explicitement et le contenu du tiers reste intact.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_export_never_reuses_nor_deletes_a_foreign_part_dir() {
    let dir = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    project(&store, "P").await;
    let first = store.export_to(dest.path(), "0.1.0").await.unwrap();
    let name = first
        .dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    std::fs::remove_dir_all(&first.dir).unwrap();
    let foreign = dest.path().join(format!("{name}.part"));
    std::fs::create_dir(&foreign).unwrap();
    std::fs::write(foreign.join("tiers.txt"), b"a un autre").unwrap();
    let e = store.export_to(dest.path(), "0.1.0").await.unwrap_err();
    assert!(format!("{e:?}").contains(".part"), "{e:?}");
    store.close().unwrap();
    assert_eq!(
        std::fs::read(foreign.join("tiers.txt")).unwrap(),
        b"a un autre"
    );
    assert_eq!(std::fs::read_dir(&foreign).unwrap().count(), 1);
    assert!(!first.dir.exists());
}

/// Export en flux (décision du 2026-12-12) : format `collabview-export` v1
/// de 03 §7, clés dans l'ordre documenté, tables dans l'ordre
/// d'`EXPORTED_TABLES`, `row_counts` égal au nombre de lignes de chaque
/// table, fichiers de prompts présents et égaux aux corps.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_streamed_export_keeps_format_v1_order_and_counts() {
    let dir = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, r#"Projet "guillemets" et \ barre"#).await;
    for i in 0..3 {
        prompt(&store, &p, &format!("prompt {i}")).await;
    }
    for i in 0..50 {
        project(&store, &format!("Projet {i:03} é")).await;
    }
    let report = store.export_to(dest.path(), "0.1.0").await.unwrap();
    store.close().unwrap();
    let text = std::fs::read_to_string(report.dir.join(collabview_store::EXPORT_JSON)).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["format"], "collabview-export");
    assert_eq!(json["format_version"], 1);
    assert_eq!(json["app_version"], "0.1.0");
    assert!(json["exported_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        json["schema_version"],
        collabview_store::MAIN_SCHEMA_VERSION
    );
    let keys = [
        "\"format\"",
        "\"format_version\"",
        "\"app_version\"",
        "\"exported_at\"",
        "\"schema_version\"",
        "\"row_counts\"",
        "\"prompt_files\"",
        "\"tables\"",
    ];
    let pos: Vec<usize> = keys.iter().map(|k| text.find(k).unwrap()).collect();
    assert!(
        pos.windows(2).all(|w| w[0] < w[1]),
        "ordre des clés : {pos:?}"
    );
    let tables = json["tables"].as_object().unwrap();
    assert_eq!(tables.len(), collabview_store::EXPORTED_TABLES.len());
    let tpos: Vec<usize> = collabview_store::EXPORTED_TABLES
        .iter()
        .map(|t| text.find(&format!("\n    \"{t}\": [")).unwrap())
        .collect();
    assert!(tpos.windows(2).all(|w| w[0] < w[1]), "ordre des tables");
    for t in collabview_store::EXPORTED_TABLES {
        let n = tables[*t].as_array().unwrap().len() as u64;
        assert_eq!(json["row_counts"][*t], n, "{t}");
        assert_eq!(report.rows.get(*t), Some(&n), "{t}");
    }
    assert_eq!(report.rows.get("project"), Some(&51));
    assert!(text.contains("guillemets"));
    let files = json["prompt_files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    assert_eq!(report.prompt_files, 3);
    for (f, v) in files
        .iter()
        .zip(tables["prompt_version"].as_array().unwrap())
    {
        let body = std::fs::read_to_string(report.dir.join(f["path"].as_str().unwrap())).unwrap();
        assert_eq!(body, v["body"].as_str().unwrap());
        assert_eq!(f["prompt_id"], v["prompt_id"]);
    }
    let on_disk: u64 = std::fs::metadata(report.dir.join(collabview_store::EXPORT_JSON))
        .unwrap()
        .len();
    assert!(report.bytes >= on_disk, "{} < {on_disk}", report.bytes);
}

fn p95(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    let i = (samples.len() * 95).div_ceil(100);
    samples[i.saturating_sub(1)]
}

/// ENF-CNC-005, test de charge : pendant l'écriture massive de 100 Mio de
/// sortie (`outputs.sqlite3`, fil d'écriture dédié), les lectures de la
/// base principale et l'exécuteur tokio restent réactifs (p95 ≤ 50 ms,
/// budget d'ENF-PERF-004) : SQLite n'occupe aucun fil de l'exécuteur.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enf_cnc_005_reads_and_executor_stay_responsive_during_massive_output_write() {
    use collabview_core::repo::{PageRequest, ProjectRepo};
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let store = std::sync::Arc::new(store);
    let p = project(&store, "P").await;
    for i in 0..200 {
        project(&store, &format!("Projet {i:03}")).await;
    }
    let pr = prompt(&store, &p, "x").await;
    let rt = runtime(&store, &clock, "rt-1").await;
    let r = run(&store, &p, &pr, &rt).await;
    let writer = {
        let store = std::sync::Arc::clone(&store);
        let id = r.id.clone();
        tokio::spawn(async move {
            let chunk = vec![0x5A_u8; MIB];
            for seq in 0..100_u64 {
                store
                    .append_output(&id, seq, seq * MIB as u64, chunk.clone())
                    .await
                    .unwrap();
            }
        })
    };
    let mut reads = Vec::new();
    let mut ticks = Vec::new();
    while !writer.is_finished() {
        let t = std::time::Instant::now();
        let page = ProjectRepo::list(&*store, PageRequest::new(50, None).unwrap(), false)
            .await
            .unwrap();
        assert_eq!(page.items.len(), 50);
        reads.push(t.elapsed().as_secs_f64() * 1000.0);
        let t = std::time::Instant::now();
        tokio::time::sleep(Duration::from_millis(1)).await;
        ticks.push(t.elapsed().as_secs_f64() * 1000.0 - 1.0);
    }
    writer.await.unwrap();
    assert!(
        reads.len() >= 10,
        "mesure trop courte : {} lectures",
        reads.len()
    );
    let (read_p95, tick_p95) = (p95(reads.clone()), p95(ticks));
    println!(
        "enf_cnc_005 : {} lectures, p95 lecture {read_p95:.2} ms, p95 retard exécuteur {tick_p95:.2} ms",
        reads.len()
    );
    assert!(read_p95 <= 50.0, "lecture p95 {read_p95:.2} ms");
    assert!(tick_p95 <= 50.0, "exécuteur p95 {tick_p95:.2} ms");
    std::sync::Arc::into_inner(store).unwrap().close().unwrap();
}

// ------------------------------------------------ RÉFUTEUR, passe 2 (lot B)

/// Base saine fermée, copiée comme sauvegarde dans `backup_dir`.
async fn valid_backup(backup_dir: &std::path::Path) -> std::path::PathBuf {
    let src = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(src.path(), &clock);
    project(&store, "Veille").await;
    store.close().unwrap();
    let b = backup_dir.join("sauvegarde.sqlite3");
    std::fs::copy(src.path().join(collabview_store::MAIN_FILE), &b).unwrap();
    b
}

/// Réfuteur, passe 2 : base corrompue avec son `-wal`
/// (plantage) ; la mise de côté du `-wal` échoue (cible déjà présente).
/// Contrat de `restore_backup_over_corrupt` : sur un échec, la base
/// corrompue reste en place. Or `collabview.sqlite3` a déjà été renommé :
/// la prochaine ouverture crée une base neuve à côté de l'ancien `-wal`.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_restore_partial_set_aside_must_leave_corrupt_base_in_place() {
    let data = tempfile::tempdir().unwrap();
    let side = tempfile::tempdir().unwrap();
    let backup = valid_backup(side.path()).await;
    let main = data.path().join(collabview_store::MAIN_FILE);
    std::fs::write(&main, b"pas une base, corrompue").unwrap();
    let wal = data
        .path()
        .join(format!("{}-wal", collabview_store::MAIN_FILE));
    std::fs::write(&wal, b"wal corrompu").unwrap();
    // Suffixe de mise de côté pour `now`, obtenu sur un dossier jetable.
    let scratch = tempfile::tempdir().unwrap();
    std::fs::write(scratch.path().join(collabview_store::MAIN_FILE), b"x").unwrap();
    let now = start();
    let aside = collabview_store::set_aside_corrupt(scratch.path(), now).unwrap();
    let suffix = aside
        .file_name()
        .unwrap()
        .to_string_lossy()
        .strip_prefix(collabview_store::MAIN_FILE)
        .unwrap()
        .to_owned();
    let taken = data
        .path()
        .join(format!("{}-wal{suffix}", collabview_store::MAIN_FILE));
    std::fs::write(&taken, b"tiers").unwrap();
    let r = collabview_store::restore_backup_over_corrupt(data.path(), &backup, now);
    assert!(r.is_err(), "{r:?}");
    assert!(
        main.exists(),
        "base corrompue retirée malgré l'échec : la prochaine ouverture repart à vide"
    );
    assert!(wal.exists());
}

/// Réfuteur, passe 2 : une sauvegarde de 0 octet (ou
/// sans schéma, `user_version` 0) passe `verify_backup` ; restaurée, elle
/// donne une base vide présentée comme « restaurée ».
#[test]
fn enf_res_006_verify_backup_refuses_empty_file() {
    let side = tempfile::tempdir().unwrap();
    let empty = side.path().join("vide.sqlite3");
    std::fs::write(&empty, b"").unwrap();
    let r = collabview_store::verify_backup(&empty);
    assert!(r.is_err(), "sauvegarde vide acceptée : {r:?}");
}

/// Réfuteur, passe 2 : `.restoring` laissé par un plantage ; la
/// restauration suivante l'écrase et aboutit, sans fichier résiduel.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_stale_restoring_file_is_replaced() {
    let data = tempfile::tempdir().unwrap();
    let side = tempfile::tempdir().unwrap();
    let backup = valid_backup(side.path()).await;
    let main = data.path().join(collabview_store::MAIN_FILE);
    std::fs::write(&main, b"corrompue").unwrap();
    let staging = data
        .path()
        .join(format!("{}.restoring", collabview_store::MAIN_FILE));
    std::fs::write(&staging, b"reste d'un plantage").unwrap();
    collabview_store::restore_backup_over_corrupt(data.path(), &backup, start()).unwrap();
    assert!(!staging.exists());
    assert_eq!(sha256_file(&main), sha256_file(&backup));
}

/// Réfuteur, passe 2 : erreur au milieu du flux (texte non UTF-8 dans la
/// dernière ligne de `project`, après 50 lignes écrites) : erreur explicite,
/// rien ne reste dans la destination.
#[tokio::test(flavor = "multi_thread")]
async fn exf_dat_024_export_error_mid_stream_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let p = project(&store, "P").await;
    prompt(&store, &p, "x").await;
    for i in 0..50 {
        project(&store, &format!("Projet {i:03}")).await;
    }
    raw(dir.path())
        .execute(
            "UPDATE project SET name = CAST(x'ff' AS TEXT) WHERE rowid = (SELECT max(rowid) FROM project)",
            [],
        )
        .unwrap();
    let e = store.export_to(dest.path(), "0.1.0").await.unwrap_err();
    assert!(format!("{e:?}").contains("non UTF-8"), "{e:?}");
    store.close().unwrap();
    assert_eq!(std::fs::read_dir(dest.path()).unwrap().count(), 0);
}

/// Fichier tenu ouvert **sans** partage de suppression (Windows) : lecture
/// et écriture restent possibles (une copie par-dessus aboutit), mais tout
/// renommage ou suppression du fichier échoue. Injection d'échec d'un
/// renommage, sans `unsafe` ni dépendance.
#[cfg(windows)]
fn hold_without_delete_share(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    /// `FILE_SHARE_READ | FILE_SHARE_WRITE` (API Windows), sans
    /// `FILE_SHARE_DELETE`.
    const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_WRITE)
        .open(path)
        .unwrap()
}

/// Fichiers mis de côté (`*.corrupt-*`) présents dans `dir`.
fn set_aside_names(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".corrupt-"))
        .collect()
}

/// ENF-RES-006 (mutation M3) : la copie restaurée ne peut pas prendre la
/// place de la base (renommage final en échec) : la base corrompue **et**
/// son `-wal` sont remis en place, rien ne reste mis de côté, l'erreur est
/// rendue.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_restore_final_rename_failure_puts_corrupt_base_back() {
    let data = tempfile::tempdir().unwrap();
    let side = tempfile::tempdir().unwrap();
    let backup = valid_backup(side.path()).await;
    let main = data.path().join(collabview_store::MAIN_FILE);
    std::fs::write(&main, b"pas une base, corrompue").unwrap();
    let wal = data
        .path()
        .join(format!("{}-wal", collabview_store::MAIN_FILE));
    std::fs::write(&wal, b"wal corrompu").unwrap();
    let staging = data
        .path()
        .join(format!("{}.restoring", collabview_store::MAIN_FILE));
    std::fs::write(&staging, b"reste d'un plantage").unwrap();
    let held = hold_without_delete_share(&staging);
    let r = collabview_store::restore_backup_over_corrupt(data.path(), &backup, start());
    drop(held);
    let e = r.unwrap_err();
    assert!(format!("{e:?}").contains("renommage"), "{e:?}");
    assert_eq!(std::fs::read(&main).unwrap(), b"pas une base, corrompue");
    assert_eq!(std::fs::read(&wal).unwrap(), b"wal corrompu");
    assert_eq!(set_aside_names(data.path()), Vec::<String>::new());
}

/// ENF-RES-006 : mise de côté tout-ou-rien. Le `-wal` est renommé, puis la
/// base ne peut pas l'être (tenue ouverte) : le `-wal` est remis en place,
/// rien ne reste mis de côté. Jamais de `-wal` orphelin à côté d'une base
/// absente (il serait rejoué sur la base neuve suivante).
#[cfg(windows)]
#[test]
fn enf_res_006_set_aside_failure_on_base_puts_wal_back() {
    let data = tempfile::tempdir().unwrap();
    let main = data.path().join(collabview_store::MAIN_FILE);
    std::fs::write(&main, b"corrompue").unwrap();
    let wal = data
        .path()
        .join(format!("{}-wal", collabview_store::MAIN_FILE));
    std::fs::write(&wal, b"wal").unwrap();
    let shm = data
        .path()
        .join(format!("{}-shm", collabview_store::MAIN_FILE));
    std::fs::write(&shm, b"shm").unwrap();
    let held = hold_without_delete_share(&main);
    let r = collabview_store::set_aside_corrupt(data.path(), start());
    drop(held);
    assert!(r.is_err(), "{r:?}");
    assert_eq!(std::fs::read(&main).unwrap(), b"corrompue");
    assert_eq!(std::fs::read(&wal).unwrap(), b"wal");
    assert_eq!(std::fs::read(&shm).unwrap(), b"shm");
    assert_eq!(set_aside_names(data.path()), Vec::<String>::new());
}

/// ENF-RES-006 : une base SQLite valide sans schéma de l'application
/// (`user_version` 0, ou `user_version` 1 sans les tables) n'est pas une
/// sauvegarde utilisable.
#[test]
fn enf_res_006_verify_backup_refuses_base_without_schema() {
    let side = tempfile::tempdir().unwrap();
    let v0 = side.path().join("v0.sqlite3");
    rusqlite::Connection::open(&v0)
        .unwrap()
        .execute_batch("CREATE TABLE autre (x INTEGER);")
        .unwrap();
    let r = collabview_store::verify_backup(&v0);
    assert!(
        matches!(r, Err(collabview_core::repo::StoreError::Corrupt { .. })),
        "user_version 0 acceptée : {r:?}"
    );
    let bare = side.path().join("v1-sans-tables.sqlite3");
    rusqlite::Connection::open(&bare)
        .unwrap()
        .execute_batch("CREATE TABLE autre (x INTEGER); PRAGMA user_version = 1;")
        .unwrap();
    let r = collabview_store::verify_backup(&bare);
    assert!(
        matches!(r, Err(collabview_core::repo::StoreError::Corrupt { .. })),
        "schéma absent accepté : {r:?}"
    );
}

/// ENF-RES-006 : la sauvegarde d'une vraie base reste acceptée.
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_006_verify_backup_accepts_real_backup() {
    let side = tempfile::tempdir().unwrap();
    let backup = valid_backup(side.path()).await;
    collabview_store::verify_backup(&backup).unwrap();
}

/// Ouverture en lecture seule réussie, ou échec du test.
fn opened(
    r: Result<collabview_store::ReadOnlyOpening, collabview_core::repo::StoreError>,
) -> collabview_store::Storage {
    match r.unwrap() {
        collabview_store::ReadOnlyOpening::Opened(s) => *s,
        other => panic!("base non ouverte : {}", other.describe()),
    }
}

/// ENF-RES-005, EXF-DAT-024 : `open_read_only` lit la base sans jamais
/// l'écrire ; toute écriture rend `ReadOnly`. Sans `outputs.sqlite3`, la
/// base principale reste lisible et toute opération sur les sorties
/// échoue explicitement (jamais une liste vide inventée).
#[tokio::test(flavor = "multi_thread")]
async fn enf_res_005_open_read_only_never_writes() {
    use collabview_core::repo::{NewProject, PageRequest, ProjectRepo, RunId, StoreError};
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    project(&store, "Veille").await;
    store.close().unwrap();
    let main = dir.path().join(collabview_store::MAIN_FILE);
    let before = sha256_file(&main);
    let ro = opened(collabview_store::Storage::open_read_only(
        dir.path(),
        std::sync::Arc::new(clock.clone()),
    ));
    let page = ProjectRepo::list(&ro, PageRequest::new(10, None).unwrap(), false)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let e = ProjectRepo::create(
        &ro,
        NewProject {
            name: "Interdit".to_owned(),
            description: String::new(),
            sensitive: false,
            output_dir: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(e, StoreError::ReadOnly { .. }), "{e:?}");
    ro.close().unwrap();
    assert_eq!(sha256_file(&main), before);

    std::fs::remove_file(dir.path().join(OUTPUTS_FILE)).unwrap();
    let ro = opened(collabview_store::Storage::open_read_only(
        dir.path(),
        std::sync::Arc::new(clock.clone()),
    ));
    let page = ProjectRepo::list(&ro, PageRequest::new(10, None).unwrap(), false)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let run = RunId::parse("01kc0000000000000000000001").unwrap();
    assert!(ro.output_chunks(&run).await.is_err(), "sorties inventées");
    ro.close().unwrap();
    assert!(!dir.path().join(OUTPUTS_FILE).exists(), "outputs recréé");
    assert_eq!(sha256_file(&main), before);
}

/// 03 §7 : base de 0 octet (aucun schéma, aucun runtime possible) → issue
/// `NoSchema` ; base lisible d'un schéma plus ancien → `NeedsMigration`.
/// Rien n'est écrit dans les deux cas.
#[test]
fn enf_res_005_open_read_only_distinguishes_no_schema_and_needs_migration() {
    let clock = clock();
    let empty = tempfile::tempdir().unwrap();
    let main = empty.path().join(collabview_store::MAIN_FILE);
    std::fs::write(&main, b"").unwrap();
    let r =
        collabview_store::Storage::open_read_only(empty.path(), std::sync::Arc::new(clock.clone()))
            .unwrap();
    assert!(
        matches!(r, collabview_store::ReadOnlyOpening::NoSchema),
        "{}",
        r.describe()
    );
    assert_eq!(std::fs::metadata(&main).unwrap().len(), 0);

    let old = tempfile::tempdir().unwrap();
    let main = old.path().join(collabview_store::MAIN_FILE);
    rusqlite::Connection::open(&main)
        .unwrap()
        .execute_batch("CREATE TABLE runtime_session (id TEXT); PRAGMA user_version = 0;")
        .unwrap();
    let before = sha256_file(&main);
    let r =
        collabview_store::Storage::open_read_only(old.path(), std::sync::Arc::new(clock)).unwrap();
    assert!(
        matches!(
            r,
            collabview_store::ReadOnlyOpening::NeedsMigration { found: 0, .. }
        ),
        "{}",
        r.describe()
    );
    assert_eq!(sha256_file(&main), before);
}
