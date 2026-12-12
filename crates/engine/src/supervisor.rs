//! Superviseur minimal des tâches de fond (02 §3) : jeton d'annulation
//! racine, `JoinSet` racine, un jeton enfant par tâche (ENF-CNC-001), et
//! canaux bornés entre acteurs, dont le canal plein est une erreur `Busy`
//! remontée à l'appelant (ENF-CNC-004).
//!
//! Périmètre du jalon 1 : le mécanisme seul. Les acteurs (`RuntimeSupervisor`,
//! `RunWorker`), les tâches périodiques (`Reconciler`, `CostGuard`) et la
//! suppression bornée des runtimes à l'arrêt (20 s, ENF-CNC-003, jalon 3,
//! hors du délai de 5 s de ENF-CNC-001) arrivent avec leurs jalons.
//!
//! Règles :
//! - une tâche observe son jeton (`cancelled`, `run_until_cancelled`) à
//!   chaque attente ; à l'annulation, elle se termine en moins de
//!   [`SHUTDOWN_GRACE`] ;
//! - une tâche qui dépasse ce délai est interrompue (`abort`), journalisée en
//!   `ERROR` et rapportée dans [`ShutdownReport::aborted`] : l'arrêt ne cache
//!   rien. Limite : `abort` n'agit qu'à un point d'attente ; une tâche qui
//!   bloque son fil (calcul ou E/S synchrones sans `.await`) n'est pas
//!   interrompue, et l'arrêt l'attend. Une telle tâche enfreint ENF-CNC-001 ;
//! - l'échec d'une tâche est journalisé en `ERROR` au moment où il survient,
//!   puis rapporté à l'arrêt ; une panique l'est aussi (le hook de panique de
//!   ENF-ERR-004 l'a déjà journalisée).

use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroUsize;
use std::time::Duration;

use collabview_core::ErrorKind;
use tokio::sync::mpsc;
use tokio::task::{Id, JoinError, JoinSet};
pub use tokio_util::sync::CancellationToken;

/// Délai entre l'annulation du jeton racine et la fin de toutes les tâches
/// de fond (ENF-CNC-001).
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Capacité des canaux d'ordres entre acteurs (02 §3 : `mpsc` borné, 32).
pub const ACTOR_CHANNEL_CAPACITY: usize = 32;

const ACTOR_CHANNEL_CAPACITY_NZ: NonZeroUsize = match NonZeroUsize::new(ACTOR_CHANNEL_CAPACITY) {
    Some(n) => n,
    None => panic!("ACTOR_CHANNEL_CAPACITY doit être non nul"),
};

/// Échec d'une tâche de fond (erreur typée de la tâche, conservée).
#[derive(Debug)]
pub struct TaskFailure(Box<dyn std::error::Error + Send + Sync + 'static>);

impl From<Box<dyn std::error::Error + Send + Sync + 'static>> for TaskFailure {
    fn from(e: Box<dyn std::error::Error + Send + Sync + 'static>) -> Self {
        Self(e)
    }
}

impl std::fmt::Display for TaskFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Rapport d'arrêt (02 §3 : « ce qui a été fait, ce qui a échoué »).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Tâches terminées sans erreur.
    pub finished: Vec<&'static str>,
    /// Tâches terminées en erreur : (nom, message).
    pub failed: Vec<(&'static str, String)>,
    /// Tâches qui ont paniqué.
    pub panicked: Vec<&'static str>,
    /// Tâches encore actives au délai de grâce : interrompues.
    pub aborted: Vec<&'static str>,
    /// Durée de l'arrêt, de l'annulation à la dernière tâche.
    pub elapsed: Duration,
}

impl ShutdownReport {
    /// Vrai si toutes les tâches se sont terminées sans erreur dans le délai.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.failed.is_empty() && self.panicked.is_empty() && self.aborted.is_empty()
    }
}

/// Superviseur : jeton racine et `JoinSet` racine (02 §3).
#[derive(Debug)]
pub struct Supervisor {
    root: CancellationToken,
    tasks: JoinSet<Result<(), TaskFailure>>,
    names: HashMap<Id, &'static str>,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Supervisor {
    /// Superviseur vide, jeton racine neuf.
    #[must_use]
    pub fn new() -> Self {
        Self {
            root: CancellationToken::new(),
            tasks: JoinSet::new(),
            names: HashMap::new(),
        }
    }

    /// Jeton racine (pour observer l'arrêt ; l'annuler revient à demander
    /// l'arrêt de toutes les tâches).
    #[must_use]
    pub fn root_token(&self) -> CancellationToken {
        self.root.clone()
    }

    /// Nombre de tâches pas encore récoltées.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Vrai si aucune tâche n'est suivie.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Démarre une tâche de fond nommée ; elle reçoit un jeton enfant du
    /// jeton racine.
    ///
    /// # Panics
    /// Appelée hors d'un exécuteur tokio (`JoinSet::spawn`).
    pub fn spawn<F, Fut>(&mut self, name: &'static str, task: F)
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        let fut = task(self.root.child_token());
        let handle = self.tasks.spawn(async move {
            let result = fut.await;
            if let Err(e) = &result {
                tracing::error!(
                    op = "background_task",
                    task = name,
                    error = %e,
                    "tâche de fond terminée en erreur"
                );
            }
            result
        });
        self.names.insert(handle.id(), name);
        tracing::debug!(
            op = "background_task",
            task = name,
            "tâche de fond démarrée"
        );
    }

    /// Arrêt : annule le jeton racine, attend la fin de chaque tâche au plus
    /// `grace` ([`SHUTDOWN_GRACE`] en production), puis interrompt celles qui
    /// restent. Chaque anomalie est journalisée en `ERROR` et rapportée.
    pub async fn shutdown(mut self, grace: Duration) -> ShutdownReport {
        let started = tokio::time::Instant::now();
        let deadline = started + grace;
        self.root.cancel();
        let mut report = ShutdownReport::default();
        loop {
            match tokio::time::timeout_at(deadline, self.tasks.join_next_with_id()).await {
                Ok(None) => break,
                Ok(Some(joined)) => self.record(joined, &mut report, grace),
                Err(_) => {
                    // Délai de grâce dépassé : les tâches restantes sont
                    // interrompues, puis récoltées (aucune n'est oubliée).
                    self.tasks.abort_all();
                    while let Some(joined) = self.tasks.join_next_with_id().await {
                        self.record(joined, &mut report, grace);
                    }
                    break;
                }
            }
        }
        report.elapsed = started.elapsed();
        let duration_ms = u64::try_from(report.elapsed.as_millis()).unwrap_or(u64::MAX);
        if report.is_clean() {
            tracing::info!(
                op = "supervisor_shutdown",
                finished = report.finished.len(),
                duration_ms,
                "tâches de fond arrêtées"
            );
        } else {
            tracing::error!(
                op = "supervisor_shutdown",
                finished = report.finished.len(),
                failed = report.failed.len(),
                panicked = report.panicked.len(),
                aborted = report.aborted.len(),
                duration_ms,
                "arrêt des tâches de fond incomplet"
            );
        }
        report
    }

    fn name_of(&mut self, id: Id) -> &'static str {
        // Toute tâche est enregistrée à son lancement : l'absence serait un
        // défaut du superviseur, signalé par ce nom dans le rapport.
        self.names.remove(&id).unwrap_or("<tâche non enregistrée>")
    }

    fn record(
        &mut self,
        joined: Result<(Id, Result<(), TaskFailure>), JoinError>,
        report: &mut ShutdownReport,
        grace: Duration,
    ) {
        match joined {
            Ok((id, Ok(()))) => {
                let name = self.name_of(id);
                report.finished.push(name);
            }
            Ok((id, Err(e))) => {
                // Déjà journalisée en ERROR au moment de l'échec.
                let name = self.name_of(id);
                report.failed.push((name, e.to_string()));
            }
            Err(e) => {
                let name = self.name_of(e.id());
                if e.is_panic() {
                    tracing::error!(
                        op = "supervisor_shutdown",
                        task = name,
                        "tâche de fond terminée par une panique"
                    );
                    report.panicked.push(name);
                } else {
                    tracing::error!(
                        op = "supervisor_shutdown",
                        task = name,
                        grace_ms = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX),
                        "tâche de fond toujours active après le délai d'annulation : interrompue"
                    );
                    report.aborted.push(name);
                }
            }
        }
    }
}

/// Erreur d'envoi sur un canal entre acteurs (ENF-CNC-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ChannelError {
    /// Canal plein : l'ordre est refusé, jamais perdu en silence.
    #[error("canal « {channel} » plein ({capacity} ordres en attente) : BUSY")]
    Busy {
        /// Nom du canal.
        channel: &'static str,
        /// Capacité du canal.
        capacity: usize,
    },
    /// Acteur arrêté : plus personne ne lit le canal.
    #[error("canal « {channel} » fermé : l'acteur est arrêté")]
    Closed {
        /// Nom du canal.
        channel: &'static str,
    },
}

impl ChannelError {
    /// Classement (02 §4) : `Busy` peut réussir plus tard, `Closed` non.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Busy { .. } => ErrorKind::Retryable,
            Self::Closed { .. } => ErrorKind::Fatal,
        }
    }
}

/// Émetteur d'un canal borné entre acteurs : l'envoi ne bloque jamais ;
/// canal plein → [`ChannelError::Busy`].
#[derive(Debug)]
pub struct ActorSender<T> {
    channel: &'static str,
    capacity: usize,
    tx: mpsc::Sender<T>,
}

impl<T> Clone for ActorSender<T> {
    fn clone(&self) -> Self {
        Self {
            channel: self.channel,
            capacity: self.capacity,
            tx: self.tx.clone(),
        }
    }
}

impl<T> ActorSender<T> {
    /// Se termine quand l'acteur a détruit (ou fermé) son récepteur :
    /// plus aucun ordre ne sera lu, plus aucune réponse ne sera remise.
    pub async fn closed(&self) {
        self.tx.closed().await;
    }

    /// Émetteur brut, pour les tâches filles d'un acteur qui lui rendent
    /// leur résultat : l'envoi attend une place (`send().await`), si bien
    /// qu'un résultat n'est jamais perdu tant que l'acteur vit. Les ordres
    /// venus de l'extérieur passent par [`ActorSender::send`] (jamais
    /// bloquant, `Busy`).
    pub(crate) fn raw(&self) -> mpsc::Sender<T> {
        self.tx.clone()
    }
}

impl<T: std::fmt::Debug> ActorSender<T> {
    /// Envoie un ordre sans attendre.
    ///
    /// # Errors
    /// [`Refused`] : canal plein ([`ChannelError::Busy`]) ou acteur arrêté
    /// ([`ChannelError::Closed`]), journalisé en `WARN`. L'ordre refusé est
    /// rendu dans l'erreur ([`Refused::order`]) : l'appelant peut le renvoyer
    /// plus tard ; rien n'est perdu en silence.
    pub fn send(&self, order: T) -> Result<(), Refused<T>> {
        let (error, order) = match self.tx.try_send(order) {
            Ok(()) => return Ok(()),
            Err(mpsc::error::TrySendError::Full(order)) => (
                ChannelError::Busy {
                    channel: self.channel,
                    capacity: self.capacity,
                },
                order,
            ),
            Err(mpsc::error::TrySendError::Closed(order)) => (
                ChannelError::Closed {
                    channel: self.channel,
                },
                order,
            ),
        };
        tracing::warn!(
            op = "actor_send",
            channel = self.channel,
            capacity = self.capacity,
            error = %error,
            "ordre refusé"
        );
        Err(Refused { error, order })
    }
}

/// Ordre refusé par un canal entre acteurs : la cause et l'ordre lui-même,
/// rendu à l'appelant (ENF-CNC-004).
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct Refused<T: std::fmt::Debug> {
    /// Cause du refus.
    pub error: ChannelError,
    /// Ordre refusé, à renvoyer ou à abandonner explicitement.
    pub order: T,
}

impl<T: std::fmt::Debug> Refused<T> {
    /// Classement (02 §4), celui de la cause.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.error.kind()
    }
}

/// Canal borné à [`ACTOR_CHANNEL_CAPACITY`] ordres (02 §3).
#[must_use]
pub fn actor_channel<T>(channel: &'static str) -> (ActorSender<T>, mpsc::Receiver<T>) {
    actor_channel_with_capacity(channel, ACTOR_CHANNEL_CAPACITY_NZ)
}

/// Canal borné de capacité donnée (jamais zéro, jamais illimité).
#[must_use]
pub fn actor_channel_with_capacity<T>(
    channel: &'static str,
    capacity: NonZeroUsize,
) -> (ActorSender<T>, mpsc::Receiver<T>) {
    let (tx, rx) = mpsc::channel(capacity.get());
    (
        ActorSender {
            channel,
            capacity: capacity.get(),
            tx,
        },
        rx,
    )
}
