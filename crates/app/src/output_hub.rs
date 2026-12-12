//! Sortie en direct des runs vers l'interface (jalon 5, lot D ; 08 §4,
//! 11 §3) : abonnements, émetteur par abonnement, contre-pression.
//!
//! - **Source de vérité** : `outputs.sqlite3`. L'écrivain (le suivi du run,
//!   lot B) écrit un morceau, avance `output_bytes_seen`, puis **signale**
//!   le run ([`OutputHub::notify`]). Le signal est un compteur
//!   (`tokio::sync::watch`) : canal borné à une valeur, les signaux en
//!   attente fusionnent ; aucune donnée ne transite en mémoire entre
//!   l'écrivain et l'émetteur, la mémoire est donc bornée par construction
//!   (ENF-PERF-005).
//! - **Émetteur** : une tâche par abonnement lit la base à partir de sa
//!   position, au plus une fois toutes les [`BATCH_INTERVAL`] (100 ms), des
//!   lots d'au plus [`BATCH_BYTES`] (64 Kio, 08 §4). En retard (plus d'un
//!   lot en attente), il **fusionne** : lot d'au plus [`FUSED_BYTES`]
//!   (1 Mio), marqué `accelerated` (« sortie accélérée ») ; s'il reste plus
//!   loin que la sortie conservée, le `gap` le fait sauter au premier octet
//!   gardé : il ne bloque jamais l'écrivain.
//! - **Fermeture** (EXF-IPC-006) : `run_output_unsubscribe`, envoi en échec
//!   (fenêtre fermée : le canal ne livre plus) ou fermeture de la fenêtre
//!   (`WindowEvent::Destroyed`, [`OutputHub::release_window`]) libèrent
//!   l'abonnement et arrêtent sa tâche.
//! - La tâche ne garde jamais la base ouverte : elle la redemande à chaque
//!   lecture (la fermeture de la base attend ses dernières références).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use collabview_core::repo::RunId;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::run_views::OutputBatch;

/// Intervalle minimal entre deux lots d'un abonnement (08 §4).
pub const BATCH_INTERVAL: Duration = Duration::from_millis(100);
/// Taille d'un lot ordinaire (08 §4 : 64 Kio).
pub const BATCH_BYTES: u64 = 64 * 1024;
/// Taille d'un lot fusionné quand l'affichage est en retard (1 Mio, la
/// taille maximale d'une page, ENF-PERF-009).
pub const FUSED_BYTES: u64 = 1024 * 1024;

/// Destination d'un abonnement : le canal Tauri de la fenêtre, ou un faux
/// en test.
pub trait OutputSink: Send + Sync {
    /// Envoie un lot ; une erreur ferme l'abonnement (fenêtre fermée).
    ///
    /// # Errors
    /// Texte de l'échec d'envoi.
    fn send(&self, batch: &OutputBatch) -> Result<(), String>;
}

/// Lecture d'un lot pour l'émetteur : `None` si rien de nouveau.
#[async_trait::async_trait]
pub trait BatchSource: Send + Sync {
    /// Lot à partir de `from`, d'au plus `max_bytes`, avec l'état de la
    /// sortie ; `sent_gap` : dernier trou envoyé.
    ///
    /// # Errors
    /// Texte de l'échec (base fermée, run supprimé…).
    async fn read(&self, run: &RunId, from: u64, max_bytes: u64) -> Result<SourceRead, String>;
}

/// Ce que l'émetteur a lu.
#[derive(Debug, Clone)]
pub struct SourceRead {
    /// Lot construit (lignes décodées, `next_offset`).
    pub batch: OutputBatch,
    /// Octets encore disponibles après `next_offset` (hors trou).
    pub backlog: u64,
}

struct Subscription {
    run: String,
    window: String,
    cancel: CancellationToken,
    /// Ouvert tant que vrai ; l'émetteur envoie **sous ce verrou** après
    /// l'avoir relu : une fois [`OutputHub::unsubscribe`] revenu, plus
    /// aucun lot ne part (EXF-IPC-006).
    open: Arc<Mutex<bool>>,
}

#[derive(Default)]
struct HubState {
    subs: BTreeMap<u64, Subscription>,
    signals: BTreeMap<String, watch::Sender<u64>>,
}

/// Registre des abonnements à la sortie des runs.
pub struct OutputHub {
    state: Mutex<HubState>,
    next_id: AtomicU64,
    /// Runs dont une séquence UTF-8 invalide a déjà été signalée en `WARN`
    /// (une fois par run, EXF-RUN-004).
    warned: Mutex<BTreeSet<String>>,
}

impl Default for OutputHub {
    fn default() -> Self {
        Self::new()
    }
}

impl OutputHub {
    /// Registre vide.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(HubState::default()),
            next_id: AtomicU64::new(1),
            warned: Mutex::new(BTreeSet::new()),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HubState>, String> {
        self.state
            .lock()
            .map_err(|_| "registre des abonnements empoisonné".to_owned())
    }

    /// Signale de la sortie nouvelle (ou un trou déplacé) pour `run`.
    ///
    /// # Errors
    /// Registre empoisonné.
    pub fn notify(&self, run: &RunId) -> Result<(), String> {
        let st = self.lock()?;
        if let Some(tx) = st.signals.get(run.as_str()) {
            tx.send_modify(|n| *n = n.wrapping_add(1));
        }
        Ok(())
    }

    /// Nombre d'abonnements ouverts (EXF-UI-008, EXF-IPC-006).
    #[must_use]
    pub fn count(&self) -> usize {
        self.lock().map_or(0, |s| s.subs.len())
    }

    /// `true` la première fois qu'un run signale une séquence invalide.
    pub fn first_invalid_utf8(&self, run: &str) -> bool {
        self.warned
            .lock()
            .map(|mut w| w.insert(run.to_owned()))
            .unwrap_or(false)
    }

    /// Ouvre un abonnement et démarre son émetteur.
    ///
    /// # Errors
    /// Registre empoisonné.
    pub fn subscribe(
        self: &Arc<Self>,
        run: RunId,
        from_offset: u64,
        window: &str,
        sink: Arc<dyn OutputSink>,
        source: Weak<dyn BatchSource>,
    ) -> Result<u64, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let cancel = CancellationToken::new();
        let open = Arc::new(Mutex::new(true));
        let signal = {
            let mut st = self.lock()?;
            let rx = st
                .signals
                .entry(run.as_str().to_owned())
                .or_insert_with(|| watch::channel(0).0)
                .subscribe();
            st.subs.insert(
                id,
                Subscription {
                    run: run.as_str().to_owned(),
                    window: window.to_owned(),
                    cancel: cancel.clone(),
                    open: Arc::clone(&open),
                },
            );
            rx
        };
        tracing::info!(
            op = "run_output_subscribe",
            run_id = run.as_str(),
            subscription_id = id,
            window,
            from_offset,
            "abonnement à la sortie ouvert"
        );
        let hub = Arc::downgrade(self);
        let gate = Gate { open, sink };
        tokio::spawn(pump(
            hub,
            id,
            run,
            from_offset,
            gate,
            source,
            signal,
            cancel,
        ));
        Ok(id)
    }

    /// Ferme un abonnement ; `false` s'il n'existait pas (ou plus).
    ///
    /// # Errors
    /// Registre empoisonné.
    pub fn unsubscribe(&self, id: u64, why: &'static str) -> Result<bool, String> {
        let mut st = self.lock()?;
        let Some(sub) = st.subs.remove(&id) else {
            return Ok(false);
        };
        sub.cancel.cancel();
        // Attend la fin d'un envoi en cours, puis ferme : plus aucun lot.
        match sub.open.lock() {
            Ok(mut o) => *o = false,
            Err(p) => *p.into_inner() = false,
        }
        // Plus aucun abonné à ce run : son signal est retiré.
        if !st.subs.values().any(|s| s.run == sub.run) {
            st.signals.remove(&sub.run);
        }
        tracing::info!(
            op = "run_output_unsubscribe",
            subscription_id = id,
            run_id = sub.run.as_str(),
            why,
            "abonnement à la sortie fermé"
        );
        Ok(true)
    }

    /// Ferme tous les abonnements d'une fenêtre fermée (EXF-IPC-006) ;
    /// rend leur nombre.
    ///
    /// # Errors
    /// Registre empoisonné.
    pub fn release_window(&self, window: &str) -> Result<usize, String> {
        let ids: Vec<u64> = self
            .lock()?
            .subs
            .iter()
            .filter(|(_, s)| s.window == window)
            .map(|(id, _)| *id)
            .collect();
        let mut n = 0;
        for id in ids {
            if self.unsubscribe(id, "fenêtre fermée")? {
                n += 1;
            }
        }
        Ok(n)
    }
}

/// Destination gardée : envoi seulement si l'abonnement est ouvert.
struct Gate {
    open: Arc<Mutex<bool>>,
    sink: Arc<dyn OutputSink>,
}

/// Issue d'un envoi gardé.
enum Sent {
    Done,
    Closed,
    Failed(String),
}

impl Gate {
    fn send(&self, batch: &OutputBatch) -> Sent {
        let Ok(open) = self.open.lock() else {
            return Sent::Failed("verrou d'abonnement empoisonné".to_owned());
        };
        if !*open {
            return Sent::Closed;
        }
        match self.sink.send(batch) {
            Ok(()) => Sent::Done,
            Err(e) => Sent::Failed(e),
        }
    }
}

/// Émetteur d'un abonnement (voir le module).
#[allow(clippy::too_many_arguments)]
async fn pump(
    hub: Weak<OutputHub>,
    id: u64,
    run: RunId,
    mut next: u64,
    gate: Gate,
    source: Weak<dyn BatchSource>,
    mut signal: watch::Receiver<u64>,
    cancel: CancellationToken,
) {
    let mut budget = BATCH_BYTES;
    let mut sent_gap = None;
    let mut first = true;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        signal.mark_unchanged();
        let Some(src) = source.upgrade() else { return };
        let read = src.read(&run, next, budget).await;
        drop(src);
        let read = match read {
            Ok(r) => r,
            Err(detail) => {
                tracing::warn!(
                    op = "run_output_pump",
                    subscription_id = id,
                    run_id = run.as_str(),
                    detail,
                    "lecture de la sortie en échec : abonnement fermé"
                );
                close(&hub, id, "lecture en échec");
                return;
            }
        };
        let fresh = read.batch.next_offset > read.batch.offset || !read.batch.lines.is_empty();
        let gap_moved = read.batch.gap != sent_gap;
        if fresh || gap_moved || first {
            let mut batch = read.batch;
            batch.accelerated = budget > BATCH_BYTES;
            match gate.send(&batch) {
                Sent::Done => {}
                Sent::Closed => return,
                Sent::Failed(detail) => {
                    // Fenêtre fermée ou canal rompu : libéré côté Rust.
                    tracing::warn!(
                        op = "run_output_pump",
                        subscription_id = id,
                        run_id = run.as_str(),
                        detail,
                        "envoi impossible : abonnement libéré (EXF-IPC-006)"
                    );
                    close(&hub, id, "envoi impossible");
                    return;
                }
            }
            first = false;
            sent_gap = batch.gap;
            next = batch.next_offset;
        }
        // Contre-pression : en retard de plus d'un lot, le suivant fusionne.
        budget = if read.backlog > BATCH_BYTES {
            FUSED_BYTES
        } else {
            BATCH_BYTES
        };
        let pause = tokio::time::sleep(BATCH_INTERVAL);
        tokio::select! {
            () = cancel.cancelled() => return,
            () = pause => {}
        }
        if read.backlog == 0 {
            tokio::select! {
                () = cancel.cancelled() => return,
                changed = signal.changed() => {
                    if changed.is_err() {
                        // Signal retiré : plus d'abonné à ce run.
                        return;
                    }
                }
            }
        }
    }
}

fn close(hub: &Weak<OutputHub>, id: u64, why: &'static str) {
    if let Some(h) = hub.upgrade()
        && let Err(e) = h.unsubscribe(id, why)
    {
        tracing::error!(
            op = "run_output_pump",
            subscription_id = id,
            detail = e,
            "abonnement non libéré"
        );
    }
}
