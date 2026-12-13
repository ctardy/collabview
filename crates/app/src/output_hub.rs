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
//!   gardé : il ne bloque jamais l'écrivain. Rien de nouveau (fin de la
//!   sortie, ou séquence UTF-8 incomplète en fin de sortie) : il attend le
//!   signal de la prochaine écriture au lieu de relire la base ; le passage
//!   d'un run à un état final doit donc aussi le signaler (lot B) pour que
//!   la séquence incomplète finale soit rendue en U+FFFD.
//! - **Fermeture** (EXF-IPC-006) : `run_output_unsubscribe` (depuis la
//!   fenêtre de l'abonnement seulement), envoi en échec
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
    /// Runs suivis dont une séquence UTF-8 invalide a déjà été signalée en
    /// `WARN` (une fois par abonnement au run, EXF-RUN-004) : vidé au
    /// départ du dernier abonné, donc borné par les abonnements ouverts.
    warned: BTreeSet<String>,
}

/// Registre des abonnements à la sortie des runs.
pub struct OutputHub {
    state: Mutex<HubState>,
    next_id: AtomicU64,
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

    /// `true` la première fois qu'un run suivi signale une séquence
    /// invalide. Run sans abonné (lecture encore en vol après le départ du
    /// dernier) : `true`, sans rien garder. Registre empoisonné : `true`
    /// (mieux vaut un `WARN` de trop qu'un défaut tu).
    pub fn first_invalid_utf8(&self, run: &str) -> bool {
        let Ok(mut st) = self.lock() else {
            return true;
        };
        if !st.signals.contains_key(run) {
            return true;
        }
        st.warned.insert(run.to_owned())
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
        self.close_where(id, None, why)
    }

    /// Ferme un abonnement **de la fenêtre `window`** (EXF-IPC-006 : une
    /// fenêtre ne ferme jamais l'abonnement d'une autre) ; `false` s'il
    /// n'existe pas ou appartient à une autre fenêtre, et rien n'est fermé.
    ///
    /// # Errors
    /// Registre empoisonné.
    pub fn unsubscribe_from(
        &self,
        id: u64,
        window: &str,
        why: &'static str,
    ) -> Result<bool, String> {
        self.close_where(id, Some(window), why)
    }

    fn close_where(
        &self,
        id: u64,
        window: Option<&str>,
        why: &'static str,
    ) -> Result<bool, String> {
        let mut st = self.lock()?;
        if let Some(w) = window
            && st.subs.get(&id).is_some_and(|s| s.window != w)
        {
            tracing::warn!(
                op = "run_output_unsubscribe",
                subscription_id = id,
                window = w,
                "abonnement d'une autre fenêtre : rien n'est fermé"
            );
            return Ok(false);
        }
        let Some(sub) = st.subs.remove(&id) else {
            return Ok(false);
        };
        sub.cancel.cancel();
        // Attend la fin d'un envoi en cours, puis ferme : plus aucun lot.
        match sub.open.lock() {
            Ok(mut o) => *o = false,
            Err(p) => *p.into_inner() = false,
        }
        // Plus aucun abonné à ce run : son signal et sa trace `WARN` sont
        // retirés.
        if !st.subs.values().any(|s| s.run == sub.run) {
            st.signals.remove(&sub.run);
            st.warned.remove(&sub.run);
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
        // Rien n'a avancé (séquence incomplète en fin de sortie) : relire
        // ne changerait rien avant la prochaine écriture.
        let stalled = read.batch.next_offset == next && !fresh && !gap_moved;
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
        if read.backlog == 0 || stalled {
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::atomic::AtomicUsize;

    use super::*;

    const RUN: &str = "01kc0000000000000000000003";

    /// Source simulée : sortie arrêtée sur `pending` octets qui ne forment
    /// pas encore un caractère (séquence UTF-8 incomplète) ; compte les
    /// lectures.
    struct Stalled {
        reads: AtomicUsize,
        pending: u64,
    }

    #[async_trait::async_trait]
    impl BatchSource for Stalled {
        async fn read(&self, run: &RunId, from: u64, _: u64) -> Result<SourceRead, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(SourceRead {
                batch: OutputBatch {
                    run_id: run.as_str().to_owned(),
                    offset: from,
                    next_offset: from,
                    lines: Vec::new(),
                    gap: None,
                    accelerated: false,
                    end: from + self.pending,
                },
                backlog: self.pending,
            })
        }
    }

    struct Quiet;

    impl OutputSink for Quiet {
        fn send(&self, _: &OutputBatch) -> Result<(), String> {
            Ok(())
        }
    }

    fn setup(pending: u64) -> (Arc<OutputHub>, Arc<Stalled>, Weak<dyn BatchSource>) {
        let src = Arc::new(Stalled {
            reads: AtomicUsize::new(0),
            pending,
        });
        let weak = Arc::downgrade(&src);
        let weak: Weak<dyn BatchSource> = weak;
        (Arc::new(OutputHub::new()), src, weak)
    }

    fn run() -> RunId {
        RunId::parse(RUN).unwrap()
    }

    /// Le signal d'un run n'est retiré qu'au départ de son dernier abonné.
    #[tokio::test]
    async fn partial_ipc_006_signal_is_removed_with_the_last_subscriber() {
        let (hub, _src, weak) = setup(0);
        let a = hub
            .subscribe(run(), 0, "main", Arc::new(Quiet), weak.clone())
            .unwrap();
        let b = hub
            .subscribe(run(), 0, "main", Arc::new(Quiet), weak)
            .unwrap();
        assert!(hub.unsubscribe(a, "test").unwrap());
        assert_eq!(hub.lock().unwrap().signals.len(), 1);
        assert!(hub.unsubscribe(b, "test").unwrap());
        assert!(hub.lock().unwrap().signals.is_empty());
    }

    /// Le registre des runs déjà signalés en `WARN` ne grandit pas sans
    /// fin : vidé au départ du dernier abonné, jamais rempli sans abonné.
    #[tokio::test]
    async fn partial_run_004_invalid_utf8_registry_is_released_with_the_last_subscriber() {
        let (hub, _src, weak) = setup(0);
        let a = hub
            .subscribe(run(), 0, "main", Arc::new(Quiet), weak)
            .unwrap();
        assert!(hub.first_invalid_utf8(RUN));
        assert!(!hub.first_invalid_utf8(RUN));
        assert!(hub.unsubscribe(a, "test").unwrap());
        assert!(hub.lock().unwrap().warned.is_empty());
        // Sans abonné (lecture en vol après le départ) : signalé, rien gardé.
        assert!(hub.first_invalid_utf8(RUN));
        assert!(hub.lock().unwrap().warned.is_empty());
    }

    /// Séquence incomplète en fin de sortie : l'émetteur ne relit pas la
    /// base toutes les 100 ms ; il attend un nouveau signal d'écriture.
    #[tokio::test]
    async fn partial_perf_005_incomplete_tail_waits_for_a_write_signal() {
        let (hub, src, weak) = setup(2);
        let id = hub
            .subscribe(run(), 0, "main", Arc::new(Quiet), weak)
            .unwrap();
        tokio::time::sleep(Duration::from_millis(650)).await;
        let idle = src.reads.load(Ordering::SeqCst);
        assert!(idle <= 2, "{idle} lectures sans nouvelle écriture");
        hub.notify(&run()).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(src.reads.load(Ordering::SeqCst) > idle, "signal ignoré");
        assert!(hub.unsubscribe(id, "test").unwrap());
    }
}
