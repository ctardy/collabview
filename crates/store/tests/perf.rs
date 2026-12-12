//! Mesures de performance de la base (11 §1, ENF-PERF-011), ignorées par
//! défaut : ce sont des mesures, pas des tests de comportement.
//!
//! - ouverture d'une base neuve (création et migrations des deux fichiers)
//!   et réouverture d'une base existante, 5 répétitions, médiane
//!   (composantes du démarrage, ENF-PERF-001, quand la base sera branchée
//!   à l'application au jalon 4) ;
//! - ENF-PERF-007 (jalon 4, mesure anticipée) : page de 50 runs d'un
//!   projet qui en compte 100 000, première page et pages profondes.
//!
//! Exécution, profil `release` (les chiffres d'un build de débogage ne
//! disent rien des budgets) :
//! `cargo test --release --locked -p collabview-store --test perf -- --ignored --nocapture --test-threads=1`
//! Chaque mesure est imprimée en une ligne JSON (`"perf": …`). Dossiers
//! temporaires seulement (ENF-TST-004).

// ENF-ERR-001 : exception listée et justifiée. Fichier de test : les
// fonctions d'aide hors `#[test]` font échouer le test par `unwrap`/`expect`,
// ce qui ne masque aucune erreur (clippy.toml ne couvre que les `#[test]`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use collabview_core::repo::{PageRequest, RunRepo};
use collabview_store::MAIN_FILE;
use common::*;

/// Répétitions (11 §1).
const RUNS: usize = 5;
/// Runs en base pour ENF-PERF-007.
const RUN_ROWS: i64 = 100_000;
/// Budget de ENF-PERF-007 et tolérance de 11 §1 (10 %).
const PAGE_BUDGET: Duration = Duration::from_millis(100);

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Médiane d'un échantillon non vide (tri sur une copie).
fn median(samples: &[f64]) -> f64 {
    assert!(!samples.is_empty(), "échantillon vide");
    let mut s = samples.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2]
    } else {
        f64::midpoint(s[n / 2 - 1], s[n / 2])
    }
}

fn report(name: &str, samples: &[f64]) {
    println!("{}", json_line(name, samples, median(samples)));
}

/// Ligne JSON sans dépendance de plus : nom et nombres seulement.
fn json_line(name: &str, samples: &[f64], median: f64) -> String {
    let list: Vec<String> = samples.iter().map(|v| format!("{v:.3}")).collect();
    format!(
        "{{\"perf\":\"{name}\",\"unit\":\"ms\",\"samples\":[{}],\"median\":{median:.3}}}",
        list.join(",")
    )
}

#[test]
#[ignore = "mesure (ENF-PERF-011) : profil release, lancée à part"]
fn enf_perf_011_store_open_new_and_reopen_measured() {
    let mut fresh = Vec::new();
    let mut reopen = Vec::new();
    for _ in 0..RUNS {
        let dir = tempfile::tempdir().unwrap();
        let clock = clock();
        let t = Instant::now();
        let (store, report) = open(dir.path(), &clock);
        fresh.push(ms(t.elapsed()));
        // La mesure porte bien sur une création avec migrations.
        assert_eq!(report.main_migrations, vec![1, 2], "base neuve attendue");
        assert_eq!(report.outputs_migrations, vec![1]);
        store.close().unwrap();
        let t = Instant::now();
        let (store, report) = open(dir.path(), &clock);
        reopen.push(ms(t.elapsed()));
        assert!(
            report.main_migrations.is_empty(),
            "aucune migration attendue"
        );
        assert!(report.backup.is_none());
        store.close().unwrap();
    }
    report("store_open_new_with_migrations", &fresh);
    report("store_reopen_existing", &reopen);
}

#[test]
#[ignore = "mesure (ENF-PERF-007, anticipée) : profil release, lancée à part"]
fn enf_perf_007_page_of_50_runs_among_100k_measured() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let project = rt.block_on(async {
        let project = project(&store, "perf").await;
        let prompt = prompt(&store, &project, "p").await;
        let runtime = runtime(&store, &clock, "perf-runtime-0001").await;
        run(&store, &project, &prompt, &runtime).await;
        project
    });
    // Copies du premier run par SQL (le dépôt n'a pas d'insertion en
    // masse) : identifiants de 26 caractères distincts, horodatages
    // RFC 3339 à la milliseconde croissants (EXF-DAT-006).
    let seed_started = Instant::now();
    let raw = raw(dir.path());
    let inserted = raw
        .execute(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < ?1)
             INSERT INTO run (id, project_id, prompt_id, prompt_version, runtime_id,
                              params_json, state, created_at)
             SELECT '01perf' || printf('%020d', n.x), r.project_id, r.prompt_id,
                    r.prompt_version, r.runtime_id, r.params_json, r.state,
                    strftime('%Y-%m-%dT%H:%M:%fZ', '2026-01-01T00:00:00Z', '+' || n.x || ' seconds')
             FROM n, (SELECT * FROM run LIMIT 1) AS r",
            [RUN_ROWS - 1],
        )
        .unwrap();
    assert_eq!(i64::try_from(inserted).unwrap(), RUN_ROWS - 1);
    assert_eq!(count(&raw, "SELECT count(*) FROM run"), RUN_ROWS);
    drop(raw);
    println!(
        "{{\"perf\":\"seed_100k_runs\",\"unit\":\"ms\",\"value\":{:.3}}}",
        ms(seed_started.elapsed())
    );

    let first = |limit| PageRequest::new(limit, None).unwrap();
    let mut first_page = Vec::new();
    let mut deep_page = Vec::new();
    rt.block_on(async {
        for _ in 0..RUNS {
            let t = Instant::now();
            let page = RunRepo::list_by_project(&store, &project.id, first(50))
                .await
                .unwrap();
            first_page.push(ms(t.elapsed()));
            assert_eq!(page.items.len(), 50);
        }
        // Pages profondes : parcours de 1 000 pages (50 000 runs), puis
        // mesure de la page suivante, 5 fois.
        let mut cursor = None;
        for _ in 0..1000 {
            let page = RunRepo::list_by_project(
                &store,
                &project.id,
                PageRequest::new(50, cursor.take()).unwrap(),
            )
            .await
            .unwrap();
            cursor = page.next;
            assert!(cursor.is_some(), "page suivante attendue");
        }
        for _ in 0..RUNS {
            let t = Instant::now();
            let page = RunRepo::list_by_project(
                &store,
                &project.id,
                PageRequest::new(50, cursor.clone()).unwrap(),
            )
            .await
            .unwrap();
            deep_page.push(ms(t.elapsed()));
            assert_eq!(page.items.len(), 50);
        }
    });
    report("run_page_50_first_of_100k", &first_page);
    report("run_page_50_after_50k_of_100k", &deep_page);
    store.close().unwrap();
    // Budget de 11 §2, tolérance de 11 §1.
    let limit = ms(PAGE_BUDGET) * 1.1;
    assert!(
        median(&first_page) <= limit,
        "première page : {first_page:?}"
    );
    assert!(median(&deep_page) <= limit, "page profonde : {deep_page:?}");
    // Le fichier principal existe bien dans le dossier temporaire.
    assert!(dir.path().join(MAIN_FILE).is_file());
}
