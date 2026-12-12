//! Réfuteur jalon 3 passe 2 : stress du limiteur (lectures, créations,
//! suppressions prioritaires, annulations aléatoires, horloge simulée).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use collabview_colab::config::RestLimits;
use collabview_colab::limiter::{LimitKind, RestLimiter};

const MAX: usize = 4;

struct Dec(Arc<AtomicUsize>);
impl Drop for Dec {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn run(seed: u64, tasks: usize) {
    let mut rng = fastrand::Rng::with_seed(seed);
    let limiter = Arc::new(RestLimiter::new(RestLimits {
        max_in_flight: MAX,
        per_minute: 600,
    }));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    let mut set = tokio::task::JoinSet::new();
    let mut handles = Vec::new();
    for _ in 0..tasks {
        let kind = match rng.u8(0..10) {
            0..=5 => LimitKind::Counted,
            6 => LimitKind::Creation,
            _ => LimitKind::Priority,
        };
        let hold = Duration::from_millis(rng.u64(1..200));
        let start = Duration::from_millis(rng.u64(0..2_000));
        // 1 sur 4 : abandon pendant l'attente (timeout court).
        let cancel_after = (rng.u8(0..4) == 0).then(|| Duration::from_millis(rng.u64(0..300)));
        let (l, f, p, d) = (
            limiter.clone(),
            in_flight.clone(),
            peak.clone(),
            done.clone(),
        );
        let h = set.spawn(async move {
            tokio::time::sleep(start).await;
            let acq = l.acquire(kind);
            let permit = match cancel_after {
                Some(c) => match tokio::time::timeout(c, acq).await {
                    Ok(p) => p.unwrap(),
                    Err(_) => return,
                },
                None => acq.await.unwrap(),
            };
            let now = f.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(now, Ordering::SeqCst);
            // Décrémente avant la libération du permis, même si abandonnée.
            let _g = Dec(f.clone());
            tokio::time::sleep(hold).await;
            drop(_g);
            drop(permit);
            d.fetch_add(1, Ordering::SeqCst);
        });
        handles.push(h);
    }
    // Abandons brutaux (abort) d'une partie des tâches, en cours d'attente.
    tokio::time::sleep(Duration::from_millis(500)).await;
    for h in handles.iter().step_by(7) {
        h.abort();
    }
    let all = tokio::time::timeout(Duration::from_secs(3_600), async {
        while let Some(r) = set.join_next().await {
            if let Err(e) = r {
                assert!(e.is_cancelled(), "{e}");
            }
        }
    })
    .await;
    assert!(all.is_ok(), "interblocage : tâches non terminées");
    assert!(peak.load(Ordering::SeqCst) <= MAX, "limite dépassée");
    assert!(done.load(Ordering::SeqCst) > 0);
    // Aucun créneau perdu : les 4 places sont reprenables d'un coup, par
    // des lectures (aucune inscription prioritaire fantôme).
    let mut permits = Vec::new();
    for _ in 0..MAX {
        let p = tokio::time::timeout(
            Duration::from_secs(120),
            limiter.acquire(LimitKind::Counted),
        )
        .await
        .expect("créneau perdu ou inscription prioritaire fantôme")
        .unwrap();
        permits.push(p);
    }
    // Et pas une de plus.
    assert!(
        tokio::time::timeout(
            Duration::from_millis(300),
            limiter.acquire(LimitKind::Priority)
        )
        .await
        .is_err(),
        "créneau en trop"
    );
}

#[tokio::test(start_paused = true)]
async fn stress_paused_clock_many_seeds() {
    for seed in 0..30 {
        run(seed, 400).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn stress_real_multithread() {
    for seed in 100..103 {
        run(seed, 300).await;
    }
}

/// Famine : des suppressions en continu bloquent-elles indéfiniment une
/// lecture ? (constat, pas une exigence écrite)
#[tokio::test(start_paused = true)]
async fn starvation_reads_under_continuous_deletes() {
    let limiter = Arc::new(RestLimiter::new(RestLimits {
        max_in_flight: 1,
        per_minute: 600,
    }));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut deleters = Vec::new();
    for _ in 0..2 {
        let (l, s) = (limiter.clone(), stop.clone());
        deleters.push(tokio::spawn(async move {
            while !s.load(Ordering::SeqCst) {
                let p = l.acquire(LimitKind::Priority).await.unwrap();
                tokio::time::sleep(Duration::from_millis(10)).await;
                drop(p);
            }
        }));
    }
    tokio::time::sleep(Duration::from_millis(5)).await;
    let read =
        tokio::time::timeout(Duration::from_secs(60), limiter.acquire(LimitKind::Counted)).await;
    stop.store(true, Ordering::SeqCst);
    for d in deleters {
        d.await.unwrap();
    }
    eprintln!(
        "lecture servie sous suppressions continues : {}",
        read.is_ok()
    );
}
