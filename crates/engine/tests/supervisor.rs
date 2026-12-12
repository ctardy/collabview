//! Superviseur des tâches de fond (02 §3) : annulation par le jeton racine
//! en moins de 5 s (ENF-CNC-001) et canaux bornés entre acteurs, canal
//! plein → `Busy` (ENF-CNC-004).
//!
//! Horloge réelle (critère de ENF-CNC-001) : les durées mesurées ici sont
//! des bornes supérieures, jamais des attentes ; aucun test n'attend 5 s.
//! Le même critère contre le faux Colab est dans
//! `crates/cli/tests/supervisor_fake_colab.rs` (adaptateurs réels).

// ENF-ERR-001 : exception listée et justifiée (fichier de test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use collabview_core::ErrorKind;
use collabview_engine::supervisor::{
    ACTOR_CHANNEL_CAPACITY, ChannelError, SHUTDOWN_GRACE, Supervisor, TaskFailure, actor_channel,
    actor_channel_with_capacity,
};
use collabview_testkit::logs::LogCapture;
use tracing::Level;

#[derive(Debug, thiserror::Error)]
#[error("panne simulée")]
struct Simulated;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enf_cnc_001_root_cancellation_ends_every_task_within_5_s() {
    let mut sup = Supervisor::new();
    // Boucle périodique qui consulte le jeton entre deux tours.
    sup.spawn("periodic", |token| async move {
        while !token.is_cancelled() {
            token
                .run_until_cancelled(tokio::time::sleep(Duration::from_millis(20)))
                .await;
        }
        Ok(())
    });
    // Attente longue (60 s) interrompue par le jeton.
    sup.spawn("long_wait", |token| async move {
        token
            .run_until_cancelled(tokio::time::sleep(Duration::from_secs(60)))
            .await;
        Ok(())
    });
    // Acteur qui attend ses ordres sur un canal borné.
    let (tx, mut rx) = actor_channel::<u32>("actor");
    sup.spawn("actor", |token| async move {
        loop {
            match token.run_until_cancelled(rx.recv()).await {
                Some(Some(_order)) => {}
                Some(None) | None => return Ok(()),
            }
        }
    });
    tx.send(1).unwrap();
    assert_eq!(sup.len(), 3);
    // Les tâches tournent avant l'annulation.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let started = Instant::now();
    let report = sup.shutdown(SHUTDOWN_GRACE).await;
    let elapsed = started.elapsed();

    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert!(report.is_clean(), "{report:#?}");
    let mut finished = report.finished.clone();
    finished.sort_unstable();
    assert_eq!(finished, ["actor", "long_wait", "periodic"]);
    assert_eq!(SHUTDOWN_GRACE, Duration::from_secs(5));
}

#[tokio::test]
async fn enf_cnc_001_task_ignoring_cancellation_is_aborted_and_reported() {
    let (logs, _guard) = LogCapture::install();
    let mut sup = Supervisor::new();
    // Tâche fautive : n'observe pas son jeton.
    sup.spawn("stubborn", |_token| async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        Ok(())
    });
    sup.spawn("polite", |token| async move {
        token.cancelled().await;
        Ok(())
    });
    let started = Instant::now();
    let report = sup.shutdown(Duration::from_millis(100)).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!report.is_clean());
    assert_eq!(report.aborted, ["stubborn"]);
    assert_eq!(report.finished, ["polite"]);
    let errors: Vec<_> = logs
        .entries()
        .into_iter()
        .filter(|e| e.level == Level::ERROR && e.field("task") == Some("stubborn"))
        .collect();
    assert_eq!(errors.len(), 1, "{}", logs.text());
    assert_eq!(errors[0].field("op"), Some("supervisor_shutdown"));
}

#[tokio::test]
async fn enf_cnc_001_task_error_and_panic_are_reported_never_swallowed() {
    let (logs, _guard) = LogCapture::install();
    let mut sup = Supervisor::new();
    sup.spawn("failing", |_token| async move {
        Err(TaskFailure::from(Box::new(Simulated) as Box<_>))
    });
    sup.spawn("panicking", |_token| async move {
        #[allow(clippy::panic)]
        if true {
            panic!("panique simulée");
        }
        Ok(())
    });
    // L'échec est journalisé dès qu'il survient, sans attendre l'arrêt.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let early = logs
        .entries()
        .into_iter()
        .filter(|e| e.level == Level::ERROR && e.field("task") == Some("failing"))
        .count();
    assert_eq!(early, 1, "{}", logs.text());

    let report = sup.shutdown(SHUTDOWN_GRACE).await;
    assert!(!report.is_clean());
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, "failing");
    assert_eq!(report.failed[0].1, "panne simulée");
    assert_eq!(report.panicked, ["panicking"]);
    assert!(report.finished.is_empty());
}

#[tokio::test]
async fn enf_cnc_001_each_task_gets_a_child_of_the_root_token() {
    let mut sup = Supervisor::new();
    let root = sup.root_token();
    let (seen_tx, mut seen_rx) = tokio::sync::mpsc::channel::<bool>(1);
    sup.spawn("child", move |token| async move {
        // Le jeton reçu n'est pas le jeton racine : l'annuler n'annule pas
        // les autres tâches.
        token.cancel();
        seen_tx
            .send(true)
            .await
            .map_err(|e| TaskFailure::from(Box::new(e) as Box<_>))?;
        Ok(())
    });
    assert_eq!(seen_rx.recv().await, Some(true));
    assert!(!root.is_cancelled());
    let report = sup.shutdown(SHUTDOWN_GRACE).await;
    assert!(report.is_clean(), "{report:#?}");
    assert!(root.is_cancelled());
}

#[tokio::test]
async fn enf_cnc_004_full_channel_returns_busy_to_the_caller() {
    let (logs, _guard) = LogCapture::install();
    assert_eq!(ACTOR_CHANNEL_CAPACITY, 32);
    let (tx, mut rx) = actor_channel::<usize>("runtime_supervisor");
    for i in 0..ACTOR_CHANNEL_CAPACITY {
        tx.send(i).unwrap();
    }
    let refused = tx.send(999).unwrap_err();
    assert_eq!(
        refused.error,
        ChannelError::Busy {
            channel: "runtime_supervisor",
            capacity: 32,
        }
    );
    // L'ordre refusé est rendu à l'appelant, qui peut le renvoyer.
    assert_eq!(refused.order, 999);
    let err = refused.error;
    assert_eq!(err.kind(), ErrorKind::Retryable);
    let warns = logs
        .entries()
        .into_iter()
        .filter(|e| e.level == Level::WARN && e.field("channel") == Some("runtime_supervisor"))
        .count();
    assert_eq!(warns, 1, "{}", logs.text());

    // Aucune perte : les 32 ordres acceptés sont reçus, dans l'ordre ; le
    // refusé n'a pas pris la place d'un autre.
    let mut got = Vec::new();
    for _ in 0..ACTOR_CHANNEL_CAPACITY {
        got.push(rx.recv().await.unwrap());
    }
    assert_eq!(got, (0..ACTOR_CHANNEL_CAPACITY).collect::<Vec<_>>());
    assert!(rx.try_recv().is_err());
    // Place libérée : l'ordre refusé est renvoyé et accepté.
    tx.send(refused.order).unwrap();
    assert_eq!(rx.recv().await, Some(999));
}

#[tokio::test]
async fn enf_cnc_004_small_channel_and_closed_channel_are_explicit_errors() {
    let (tx, rx) = actor_channel_with_capacity::<u8>("run_worker", NonZeroUsize::MIN);
    tx.send(1).unwrap();
    let busy = tx.send(2).unwrap_err();
    assert_eq!(
        busy.error,
        ChannelError::Busy {
            channel: "run_worker",
            capacity: 1,
        }
    );
    assert_eq!(busy.order, 2);
    drop(rx);
    let closed = tx.send(3).unwrap_err();
    assert_eq!(
        closed.error,
        ChannelError::Closed {
            channel: "run_worker"
        }
    );
    assert_eq!(closed.order, 3);
    let err = closed.error;
    assert_eq!(err.kind(), ErrorKind::Fatal);
}
