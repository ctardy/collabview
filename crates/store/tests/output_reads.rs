//! Sortie conservée d'un run et listes d'historique (jalon 5, lot D) :
//! écriture plafonnée (EXF-DAT-020, EXF-RUN-014, décision n° 5 du
//! 2026-12-12), lecture par tranches (ENF-PERF-009), recherche sur toute la
//! sortie conservée (EXF-UI-009), runs filtrés et `GuardEvent` paginés
//! (EXF-IPC-004). Base temporaire, horloge simulée.

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use collabview_core::guard::{GuardEvent, GuardEventKind};
use collabview_core::ports::Clock as _;
use collabview_core::repo::{
    GuardEventRepo, NewRun, PageRequest, Run, RunKind, RunRepo, RunTransition, StoreError,
};
use collabview_core::state::RunState;
use collabview_store::{OUTPUT_CHUNK_MAX, OutputCap, RunFilter, Storage};
use common::*;

const MIB: u64 = 1024 * 1024;

async fn one_run(store: &Storage, clock: &collabview_testkit::clock::SimClock) -> Run {
    let p = project(store, "sorties").await;
    let pr = prompt(store, &p, "gen").await;
    let rt = runtime(store, clock, "cv-abcdefgh-01kc0000000000000000000000").await;
    RunRepo::create(
        store,
        NewRun {
            project_id: p.id.clone(),
            prompt_id: pr.id.clone(),
            prompt_version: 1,
            runtime_id: rt,
            kind: RunKind::Main,
            executor: None,
            params_json: "{}".to_owned(),
            inputs: Vec::new(),
        },
    )
    .await
    .unwrap()
}

/// Octets reconnaissables : la valeur dépend de la position.
fn bytes_at(offset: u64, len: usize) -> Vec<u8> {
    (0..len as u64)
        .map(|i| b'a' + ((offset + i) % 26) as u8)
        .collect()
}

/// Écrit `total` octets par morceaux de `step`, plafond de 10 Mio.
async fn write_all(store: &Storage, run: &Run, total: u64, step: usize) {
    let cap = OutputCap::from_mib(10).unwrap();
    let mut off = 0u64;
    while off < total {
        let n = step.min((total - off) as usize);
        store
            .append_output_capped(&run.id, off, bytes_at(off, n), cap)
            .await
            .unwrap();
        off += n as u64;
    }
}

#[tokio::test]
async fn partial_run_014_fifty_mib_keep_ten_with_one_gap_at_chunk_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let run = one_run(&store, &clock).await;
    write_all(&store, &run, 50 * MIB, 300 * 1024).await;
    let st = store.output_state(&run.id).await.unwrap();
    assert_eq!(st.end, 50 * MIB);
    assert!(st.retained_bytes <= 10 * MIB, "{}", st.retained_bytes);
    assert!(
        st.retained_bytes > 10 * MIB - OUTPUT_CHUNK_MAX as u64,
        "{}",
        st.retained_bytes
    );
    let gap = st.gap.expect("un marqueur gap");
    // Premier Mio gardé, coupe à une limite de morceau.
    assert_eq!(gap.from, MIB);
    assert_eq!(gap.from % OUTPUT_CHUNK_MAX as u64, 0);
    assert_eq!(st.end - gap.to + gap.from, st.retained_bytes);
    // Un seul trou : toute la sortie conservée se lit en suivant les
    // tranches, et chaque octet est le bon.
    let mut off = 0;
    let mut holes = 0;
    while off < st.end {
        let s = store.output_slice(&run.id, off, MIB).await.unwrap();
        if s.offset != off {
            holes += 1;
            assert_eq!((off, s.offset), (gap.from, gap.to));
        }
        assert_eq!(s.data, bytes_at(s.offset, s.data.len()));
        off = s.offset + s.data.len() as u64;
    }
    assert_eq!(holes, 1);
}

#[tokio::test]
async fn partial_run_014_gap_bounds_advance_as_output_grows() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let run = one_run(&store, &clock).await;
    write_all(&store, &run, 12 * MIB, 64 * 1024).await;
    let a = store.output_state(&run.id).await.unwrap().gap.unwrap();
    write_all_from(&store, &run, 12 * MIB, 14 * MIB).await;
    let b = store.output_state(&run.id).await.unwrap().gap.unwrap();
    assert_eq!(a.from, b.from);
    assert!(b.to > a.to, "{a:?} {b:?}");
}

async fn write_all_from(store: &Storage, run: &Run, from: u64, to: u64) {
    let cap = OutputCap::from_mib(10).unwrap();
    let mut off = from;
    while off < to {
        let n = (64 * 1024).min((to - off) as usize);
        store
            .append_output_capped(&run.id, off, bytes_at(off, n), cap)
            .await
            .unwrap();
        off += n as u64;
    }
}

#[tokio::test]
async fn partial_run_008_append_is_idempotent_by_offset_and_refuses_a_hole() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let run = one_run(&store, &clock).await;
    let cap = OutputCap::from_mib(10).unwrap();
    store
        .append_output_capped(&run.id, 0, b"hello ".to_vec(), cap)
        .await
        .unwrap();
    // Même morceau rejoué (plantage entre l'écriture et la progression).
    let again = store
        .append_output_capped(&run.id, 0, b"hello ".to_vec(), cap)
        .await
        .unwrap();
    assert_eq!(again.appended, 0);
    // Chevauchement : seule la suite est ajoutée.
    let more = store
        .append_output_capped(&run.id, 3, b"lo world".to_vec(), cap)
        .await
        .unwrap();
    assert_eq!(more.appended, 5);
    assert_eq!(more.state.end, 11);
    let s = store.output_slice(&run.id, 0, MIB).await.unwrap();
    assert_eq!(s.data, b"hello world");
    // Trou : refusé, rien n'est écrit.
    let e = store
        .append_output_capped(&run.id, 20, b"x".to_vec(), cap)
        .await
        .unwrap_err();
    assert!(
        matches!(
            e,
            StoreError::InvalidInput {
                field: "byte_offset",
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(store.output_state(&run.id).await.unwrap().end, 11);
}

#[tokio::test]
async fn partial_perf_009_slices_are_bounded_and_start_after_the_gap() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let run = one_run(&store, &clock).await;
    write_all(&store, &run, 30 * MIB, MIB as usize).await;
    let st = store.output_state(&run.id).await.unwrap();
    let gap = st.gap.unwrap();
    // Lecture qui commence dans le trou : elle repart après, avec le trou.
    let s = store
        .output_slice(&run.id, gap.from + 5, MIB)
        .await
        .unwrap();
    assert_eq!(s.offset, gap.to);
    assert_eq!(s.state.gap, Some(gap));
    assert_eq!(s.data.len() as u64, MIB);
    // Une tranche ne franchit jamais le trou.
    let head = store
        .output_slice(&run.id, gap.from - 10, MIB)
        .await
        .unwrap();
    assert_eq!((head.offset, head.data.len()), (gap.from - 10, 10));
    // Au-delà de la fin : vide, sans erreur.
    let end = store.output_slice(&run.id, st.end, MIB).await.unwrap();
    assert!(end.data.is_empty());
    assert!(
        store
            .output_slice(&run.id, 0, MIB + 1)
            .await
            .is_err_and(|e| matches!(
                e,
                StoreError::InvalidInput {
                    field: "max_bytes",
                    ..
                }
            ))
    );
}

#[tokio::test]
async fn partial_ui_009_search_covers_all_retained_output_not_a_window() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let run = one_run(&store, &clock).await;
    let mut text = String::new();
    let mut line10 = 0;
    for i in 1..=50_000u32 {
        if i == 10 {
            line10 = text.len() as u64;
            text.push_str("epoch 10 : Aiguille trouvée\n");
        } else {
            text.push_str(&format!("ligne {i} : rien\n"));
        }
    }
    let cap = OutputCap::from_mib(10).unwrap();
    for (n, c) in text.as_bytes().chunks(70_000).enumerate() {
        store
            .append_output_capped(&run.id, (n * 70_000) as u64, c.to_vec(), cap)
            .await
            .unwrap();
    }
    let page = store
        .output_search(&run.id, "aiguille", false, 0, 100, true)
        .await
        .unwrap();
    assert_eq!(page.hits.len(), 1);
    assert_eq!(page.hits[0].offset, line10);
    assert_eq!(page.hits[0].line, "epoch 10 : Aiguille trouvée");
    assert_eq!(page.next, None);
    // Sensible à la casse : absent.
    let none = store
        .output_search(&run.id, "aiguille", true, 0, 100, true)
        .await
        .unwrap();
    assert!(none.hits.is_empty());
    // Pagination des occurrences par curseur, sans doublon ni manque.
    let mut seen = Vec::new();
    let mut cursor = 0;
    loop {
        let p = store
            .output_search(&run.id, "rien", false, cursor, 100, true)
            .await
            .unwrap();
        seen.extend(p.hits.iter().map(|h| h.offset));
        match p.next {
            Some(n) => cursor = n,
            None => break,
        }
        if seen.len() >= 300 {
            break;
        }
    }
    assert_eq!(seen.len(), 300);
    assert!(seen.windows(2).all(|w| w[0] < w[1]), "doublon ou désordre");
}

async fn runs_with_states(
    store: &Storage,
    clock: &collabview_testkit::clock::SimClock,
) -> Vec<Run> {
    let p = project(store, "historique").await;
    let other = project(store, "autre").await;
    let pr = prompt(store, &p, "gen").await;
    let pr2 = prompt(store, &other, "gen2").await;
    let rt = runtime(store, clock, "cv-abcdefgh-01kc0000000000000000000001").await;
    let mut out = Vec::new();
    for i in 0..250u32 {
        clock.advance(std::time::Duration::from_secs(1));
        let (pid, prid) = if i % 5 == 0 {
            (other.id.clone(), pr2.id.clone())
        } else {
            (p.id.clone(), pr.id.clone())
        };
        let r = RunRepo::create(
            store,
            NewRun {
                project_id: pid,
                prompt_id: prid,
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
        let r = if i % 2 == 0 {
            RunRepo::transition(
                store,
                &r.id,
                RunTransition {
                    from: RunState::Pending,
                    to: RunState::Cancelled,
                    failure_reason: None,
                    exit_code: None,
                    started_at: None,
                    ended_at: Some(clock.now()),
                    estimated_cu: None,
                },
            )
            .await
            .unwrap()
        } else {
            r
        };
        out.push(r);
    }
    out
}

#[tokio::test]
async fn partial_ipc_004_runs_filtered_by_project_and_state_in_pages_without_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    let all = runs_with_states(&store, &clock).await;
    // Sans filtre : 250 runs, 3 pages de 100, du plus récent au plus ancien.
    let mut ids = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = store
            .runs_page(RunFilter::default(), PageRequest::new(100, cursor).unwrap())
            .await
            .unwrap();
        pages += 1;
        ids.extend(page.items.iter().map(|r| r.id.clone()));
        match page.next {
            Some(n) => cursor = Some(n),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    let mut expected: Vec<_> = all.iter().map(|r| r.id.clone()).collect();
    expected.reverse();
    assert_eq!(ids, expected);
    // Filtre projet + état.
    let p = all[1].project_id.clone();
    let page = store
        .runs_page(
            RunFilter {
                project: Some(p.clone()),
                state: Some(RunState::Cancelled),
            },
            PageRequest::new(100, None).unwrap(),
        )
        .await
        .unwrap();
    let want = all
        .iter()
        .filter(|r| r.project_id == p && r.state == RunState::Cancelled)
        .count();
    assert_eq!(page.items.len(), want);
    assert!(
        page.items
            .iter()
            .all(|r| r.project_id == p && r.state == RunState::Cancelled)
    );
}

#[tokio::test]
async fn partial_ipc_004_guard_events_newest_first_in_pages_without_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let clock = clock();
    let (store, _) = open(dir.path(), &clock);
    for i in 0..250u32 {
        GuardEventRepo::record(
            &store,
            GuardEvent {
                at: clock.now(),
                runtime_id: None,
                kind: GuardEventKind::GuardsBlind,
                detail: vec![("reason", format!("n{i}"))],
            },
        )
        .await
        .unwrap();
    }
    let mut seen = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = store
            .guard_events_page(PageRequest::new(100, cursor).unwrap())
            .await
            .unwrap();
        pages += 1;
        seen.extend(page.items.iter().map(|e| e.event.detail[0].1.clone()));
        match page.next {
            Some(n) => cursor = Some(n),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    let expected: Vec<String> = (0..250).rev().map(|i| format!("n{i}")).collect();
    assert_eq!(seen, expected);
    let bad = store
        .guard_events_page(PageRequest::new(10, Some("x".to_owned())).unwrap())
        .await;
    assert!(matches!(
        bad,
        Err(StoreError::InvalidInput {
            field: "cursor",
            ..
        })
    ));
}
