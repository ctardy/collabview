//! ENF-CNC-001 avec les adaptateurs réels : tâches de fond qui appellent le
//! faux Colab par le vrai `ColabClient`, horloge réelle ; l'annulation du
//! jeton racine les termine toutes en moins de 5 s, même au milieu d'un
//! appel que le faux Colab fait durer 60 s.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use collabview_colab::ColabClient;
use collabview_core::ports::{ColabControl, TokenProvider};
use collabview_engine::supervisor::{SHUTDOWN_GRACE, Supervisor, TaskFailure};
use collabview_testkit::fake::{Fault, Route};
use support::session;

fn failure(e: collabview_core::colab::ColabError) -> TaskFailure {
    TaskFailure::from(Box::new(e) as Box<_>)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enf_cnc_001_cancellation_ends_tasks_calling_the_fake_colab_within_5_s() {
    let s = session().await;
    let token = s.svc.access_token().await.unwrap();
    s.colab.accept_access_token(token.0.expose_secret());
    // Le prochain appel d'abonnement reste 60 s sans réponse.
    s.colab.inject(
        Route::Subscription,
        Fault::Delay(Duration::from_secs(60)),
        1,
    );
    let client: Arc<ColabClient> = Arc::new(s.client);

    let mut sup = Supervisor::new();
    // Tâche périodique de type réconciliation : `runtimes.list` en boucle.
    let c = client.clone();
    sup.spawn("reconcile_like", move |token| async move {
        while !token.is_cancelled() {
            if let Some(r) = token.run_until_cancelled(c.list_runtimes()).await {
                r.map_err(failure)?;
            }
            token
                .run_until_cancelled(tokio::time::sleep(Duration::from_millis(20)))
                .await;
        }
        Ok(())
    });
    // Tâche bloquée dans un appel réseau lent.
    let c = client.clone();
    sup.spawn("slow_call", move |token| async move {
        if let Some(r) = token.run_until_cancelled(c.get_subscription()).await {
            r.map_err(failure)?;
        }
        Ok(())
    });

    // Les deux tâches ont atteint le faux Colab avant l'annulation : la
    // boucle a fait au moins deux tours, l'appel lent est reçu (le faux
    // Colab enregistre la requête avant d'appliquer le délai).
    let deadline = Instant::now() + Duration::from_secs(10);
    while s.colab.requests_for(Route::ListRuntimes).len() < 2
        || s.colab.requests_for(Route::Subscription).is_empty()
    {
        assert!(
            Instant::now() < deadline,
            "appels non reçus par le faux Colab"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let started = Instant::now();
    let report = sup.shutdown(SHUTDOWN_GRACE).await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert!(report.is_clean(), "{report:#?}");
    let mut finished = report.finished.clone();
    finished.sort_unstable();
    assert_eq!(finished, ["reconcile_like", "slow_call"]);
    assert!(s.colab.take_violations().is_empty());
}
