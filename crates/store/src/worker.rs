//! Threads SQLite dédiés (02 §3, ADR-006, ENF-CNC-005) : chaque connexion
//! vit sur son thread ; l'appelant asynchrone envoie une commande par une
//! file **bornée** (ENF-CNC-004) et attend la réponse sur un `oneshot`.

use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use collabview_core::repo::StoreError;
use rusqlite::Connection;
use tokio::sync::oneshot;

/// Capacité de la file de commandes d'un groupe de connexions. Valeur
/// non fixée par la spécification (02 §3 ne la donne que pour le
/// `RuntimeSupervisor`) : choix de conception, signalé.
pub const QUEUE_CAPACITY: usize = 256;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// Groupe de threads qui partagent une file de commandes ; un thread par
/// connexion.
pub struct Worker {
    tx: Option<SyncSender<Job>>,
    threads: Vec<JoinHandle<()>>,
}

impl Worker {
    /// Démarre un thread par connexion.
    ///
    /// # Errors
    /// [`StoreError::Io`] si un thread ne peut pas être créé.
    pub fn spawn(name: &str, connections: Vec<Connection>) -> Result<Self, StoreError> {
        let (tx, rx) = mpsc::sync_channel::<Job>(QUEUE_CAPACITY);
        let rx = Arc::new(Mutex::new(rx));
        let mut threads = Vec::with_capacity(connections.len());
        for (i, conn) in connections.into_iter().enumerate() {
            let rx = Arc::clone(&rx);
            let handle = std::thread::Builder::new()
                .name(format!("{name}-{i}"))
                .spawn(move || run(conn, &rx))
                .map_err(|e| StoreError::Io {
                    context: "création du thread SQLite",
                    detail: e.to_string(),
                })?;
            threads.push(handle);
        }
        Ok(Self {
            tx: Some(tx),
            threads,
        })
    }

    /// Exécute `f` sur une connexion du groupe, hors de l'exécuteur.
    ///
    /// # Errors
    /// [`StoreError::Busy`] si la file est pleine, [`StoreError::Closed`]
    /// si le groupe est arrêté, sinon l'erreur rendue par `f`.
    pub async fn call<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let Some(tx) = &self.tx else {
            return Err(StoreError::Closed);
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        let job: Job = Box::new(move |conn| {
            if reply_tx.send(f(conn)).is_err() {
                // L'appelant a abandonné son attente (futur annulé) : le
                // résultat n'a plus de destinataire ; la transaction a déjà
                // abouti ou échoué de façon atomique.
                tracing::debug!(target: "collabview_store", "réponse SQLite sans destinataire");
            }
        });
        match tx.try_send(job) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                tracing::warn!(target: "collabview_store", capacity = QUEUE_CAPACITY, "file de commandes SQLite pleine");
                return Err(StoreError::Busy);
            }
            Err(TrySendError::Disconnected(_)) => return Err(StoreError::Closed),
        }
        reply_rx.await.map_err(|_| StoreError::Closed)?
    }

    /// Ferme la file et attend la fin des threads (connexions fermées).
    /// Bloquant.
    ///
    /// # Errors
    /// [`StoreError::Closed`] si un thread a paniqué.
    pub fn close(&mut self) -> Result<(), StoreError> {
        self.tx = None;
        let mut panicked = false;
        for handle in self.threads.drain(..) {
            if handle.join().is_err() {
                panicked = true;
            }
        }
        if panicked {
            tracing::error!(target: "collabview_store", "un thread SQLite s'est terminé par une panique");
            return Err(StoreError::Closed);
        }
        Ok(())
    }
}

fn run(mut conn: Connection, rx: &Mutex<Receiver<Job>>) {
    loop {
        let job = {
            let Ok(guard) = rx.lock() else {
                tracing::error!(target: "collabview_store", "file SQLite empoisonnée : thread arrêté");
                return;
            };
            match guard.recv() {
                Ok(job) => job,
                // File fermée : arrêt normal.
                Err(_) => return,
            }
        };
        job(&mut conn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn enf_cnc_004_full_queue_returns_busy() {
        let mut w = Worker::spawn("test", vec![Connection::open_in_memory().unwrap()]).unwrap();
        // Le thread est occupé jusqu'à libération : la file se remplit.
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocked = {
            let (started_tx, started_rx) = oneshot::channel::<()>();
            let tx = w.tx.clone().unwrap();
            tx.try_send(Box::new(move |_| {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }))
            .unwrap();
            started_rx
        };
        blocked.await.unwrap();
        let tx = w.tx.clone().unwrap();
        for _ in 0..QUEUE_CAPACITY {
            tx.try_send(Box::new(|_| {})).unwrap();
        }
        let err = w.call(|_| Ok(())).await.unwrap_err();
        assert_eq!(err, StoreError::Busy);
        assert_eq!(err.kind(), collabview_core::ErrorKind::Retryable);
        // Libération : la file se vide, la fermeture attend la fin des
        // commandes en attente.
        release_tx.send(()).unwrap();
        drop(tx);
        w.close().unwrap();
        assert_eq!(w.call(|_| Ok(())).await.unwrap_err(), StoreError::Closed);
    }
}
