//! `RuntimeSupervisor` (02 §3) : possède la `connectionInfo` d'un runtime
//! et son jeton court, en mémoire seulement (EXF-COL-003).
//!
//! - Avant chaque requête, le jeton est rafraîchi par
//!   `ColabControl::get_runtime` s'il reste au plus 10 min (ou 20 % de sa
//!   durée) avant `expireTime`, ou s'il est expiré (EXF-COL-002). Les heures
//!   comparées sont celles de Google : l'heure locale est corrigée de
//!   l'écart mesuré sur l'en-tête `Date` (ENF-RES-009) ; sans mesure,
//!   l'écart est nul et c'est l'adaptateur REST qui a signalé l'absence.
//! - Après chaque rafraîchissement, une nouvelle session Jupyter est ouverte
//!   (décision du 2026-12-11) ; une requête en cours garde la sienne, sans
//!   interruption.
//! - Un jeton reçu à l'instant et déjà expiré à l'heure locale corrigée
//!   (horloge décalée de plus de 24 h : écart non mesuré, ENF-RES-009)
//!   donne lieu à **une seule** nouvelle tentative, puis à l'erreur
//!   `CLOCK_SKEW_TOO_LARGE` avec un `WARN` (ENF-RES-013) : jamais de
//!   rafale de `get_runtime`.
//! - Un 404 à corps vide (`ProxyTokenRejected`) entraîne un rafraîchissement
//!   puis **un seul** rejeu ; un second 404 à corps vide donne `Unreachable`
//!   (04 §4, EXF-COL-006). Un 404 HTML (`FileNotFound`) est rendu tel quel.
//!
//! Lot 2b-1 : lecture seule (liste de dossier, lecture d'une plage). L'acteur
//! à canal borné et `watch` d'état (02 §3) arrive avec les ordres du jalon 3.

use std::sync::Arc;
use std::time::Duration;

use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{ColabError, ConnectionInfo, RemoteRuntime};
use collabview_core::expiry::{ClockSkewCell, SkewError, short_token_refresh_due};
use collabview_core::gateway::{Bytes, GatewayError, RemoteEntry, RemotePath};
use collabview_core::ports::{Clock, ColabControl, RuntimeSession, RuntimeSessionFactory};
use collabview_core::{ErrorKind, RuntimeName};
use tokio::sync::Mutex;

/// Échec d'un accès au runtime.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeAccessError {
    /// Erreur du serveur Jupyter du runtime.
    #[error(transparent)]
    Gateway(#[from] GatewayError),
    /// Le rafraîchissement du jeton court par `get_runtime` a échoué.
    #[error("rafraîchissement du jeton court impossible : {0}")]
    Refresh(#[from] ColabError),
    /// Heure de Google incalculable (défense en profondeur : l'écart est
    /// borné à 24 h, ENF-RES-009).
    #[error("échéance du jeton court incalculable : {0}")]
    Clock(#[from] SkewError),
    /// Jeton court déjà expiré à sa réception, et encore après une seule
    /// nouvelle tentative : l'horloge locale est décalée au-delà de ce que
    /// l'écart mesuré corrige (ENF-RES-013).
    #[error(
        "jeton court déjà expiré à sa réception (échéance {expire_time}, heure locale corrigée {now}) : horloge locale décalée"
    )]
    ClockSkewTooLarge {
        /// Échéance du jeton reçu.
        expire_time: UtcDateTime,
        /// Heure locale corrigée de l'écart mesuré (nul s'il ne l'est pas).
        now: UtcDateTime,
    },
}

impl RuntimeAccessError {
    /// Classement (02 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Gateway(e) => e.kind(),
            Self::Refresh(e) => e.kind(),
            Self::Clock(_) => ErrorKind::Fatal,
            // L'utilisateur doit remettre l'horloge du système à l'heure.
            Self::ClockSkewTooLarge { .. } => ErrorKind::UserAction,
        }
    }

    /// Code stable propre à ce type (02 §4) ; `None` : celui de l'erreur
    /// enveloppée (Colab, Jupyter) ou aucun code dédié (`Clock`).
    #[must_use]
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::ClockSkewTooLarge { .. } => Some("CLOCK_SKEW_TOO_LARGE"),
            Self::Gateway(_) | Self::Refresh(_) | Self::Clock(_) => None,
        }
    }
}

/// Jeton court courant et sa session.
struct Current {
    session: Arc<dyn RuntimeSession>,
    /// Heure (de Google) de réception du jeton.
    obtained_at: UtcDateTime,
    expire_time: UtcDateTime,
}

/// Accès supervisé à un runtime.
pub struct RuntimeSupervisor {
    name: RuntimeName,
    colab: Arc<dyn ColabControl>,
    sessions: Arc<dyn RuntimeSessionFactory>,
    clock: Arc<dyn Clock>,
    skew: Arc<ClockSkewCell>,
    /// Section critique du rafraîchissement : un seul `get_runtime` à la
    /// fois ; verrou tokio, jamais tenu pendant une requête au runtime.
    current: Mutex<Option<Current>>,
    /// `connectionInfo` reçue à la création, ouverte au premier accès.
    initial: std::sync::Mutex<Option<ConnectionInfo>>,
    /// Heure locale de réception de `initial`.
    received_local: UtcDateTime,
}

impl std::fmt::Debug for RuntimeSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeSupervisor")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl RuntimeSupervisor {
    /// Superviseur d'un runtime lu chez Colab (`get` ou `list`) ; sa
    /// `connectionInfo` vient d'être reçue.
    #[must_use]
    pub fn new(
        remote: RemoteRuntime,
        colab: Arc<dyn ColabControl>,
        sessions: Arc<dyn RuntimeSessionFactory>,
        clock: Arc<dyn Clock>,
        skew: Arc<ClockSkewCell>,
    ) -> Self {
        let received_local = clock.now();
        Self {
            name: remote.name,
            colab,
            sessions,
            clock,
            skew,
            current: Mutex::new(None),
            initial: std::sync::Mutex::new(Some(remote.connection)),
            received_local,
        }
    }

    /// Nom du runtime.
    #[must_use]
    pub fn name(&self) -> &RuntimeName {
        &self.name
    }

    /// Liste d'un dossier du runtime.
    ///
    /// # Errors
    /// [`RuntimeAccessError`] (voir le module).
    pub async fn list_dir(
        &self,
        path: &RemotePath,
    ) -> Result<Vec<RemoteEntry>, RuntimeAccessError> {
        self.with_replay("runtime_list_dir", |s| {
            let path = path.clone();
            async move { s.list_dir(&path).await }
        })
        .await
    }

    /// Lecture d'une plage d'un fichier du runtime.
    ///
    /// # Errors
    /// [`RuntimeAccessError`] (voir le module).
    pub async fn read_range(
        &self,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Bytes, RuntimeAccessError> {
        self.with_replay("runtime_read_range", |s| {
            let path = path.clone();
            async move { s.read_range(&path, from, max).await }
        })
        .await
    }

    /// Exécute `op` sur la session courante ; 404 à corps vide :
    /// rafraîchissement puis un seul rejeu (EXF-COL-006).
    async fn with_replay<T, F, Fut>(
        &self,
        op: &'static str,
        call: F,
    ) -> Result<T, RuntimeAccessError>
    where
        F: Fn(Arc<dyn RuntimeSession>) -> Fut,
        Fut: std::future::Future<Output = Result<T, GatewayError>>,
    {
        let session = self.session().await?;
        match call(session.clone()).await {
            Err(GatewayError::ProxyTokenRejected) => {
                tracing::info!(
                    op,
                    runtime = self.name.id().as_str(),
                    "404 à corps vide : jeton court rafraîchi, puis un seul rejeu"
                );
                let fresh = self.refresh_if_current(&session).await?;
                match call(fresh).await {
                    Err(GatewayError::ProxyTokenRejected) => {
                        tracing::warn!(
                            op,
                            runtime = self.name.id().as_str(),
                            "second 404 à corps vide après rafraîchissement : runtime injoignable"
                        );
                        Err(GatewayError::Unreachable {
                            http_status: Some(404),
                        }
                        .into())
                    }
                    other => other.map_err(Into::into),
                }
            }
            other => other.map_err(Into::into),
        }
    }

    /// Session à utiliser pour la prochaine requête : rafraîchie d'abord si
    /// l'échéance est proche ou passée (EXF-COL-002).
    async fn session(&self) -> Result<Arc<dyn RuntimeSession>, RuntimeAccessError> {
        let mut guard = self.current.lock().await;
        if guard.is_none() {
            let conn = self
                .initial
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            let Some(conn) = conn else {
                // Invariant : `initial` n'est vidé qu'ici, sous le verrou.
                tracing::error!(
                    runtime = self.name.id().as_str(),
                    "connectionInfo initiale déjà consommée"
                );
                return Err(GatewayError::ContractViolation {
                    detail: "connectionInfo initiale absente".to_owned(),
                }
                .into());
            };
            let obtained_at = self.skew_now(self.received_local)?;
            let received = self.open(&conn, obtained_at)?;
            // ENF-RES-013 : déjà expiré à sa réception → une seule nouvelle
            // tentative. Le jeton reçu est gardé dans tous les cas : la
            // requête suivante repart de lui (jamais d'état vide).
            if self.expired_on_arrival(&received)? {
                *guard = Some(received);
                *guard = Some(self.fetch_once_more().await?);
            } else {
                *guard = Some(received);
            }
        }
        let due = match guard.as_ref() {
            Some(c) => short_token_refresh_due(
                c.obtained_at,
                c.expire_time,
                self.clock.now(),
                self.skew.get().unwrap_or_default(),
            )
            .inspect_err(|e| self.clock_failed(e))?,
            None => false,
        };
        if due {
            tracing::info!(
                op = "runtime_token_refresh",
                runtime = self.name.id().as_str(),
                reason = "échéance proche",
                "rafraîchissement anticipé du jeton court"
            );
            let received = self.fetch().await?;
            if self.expired_on_arrival(&received)? {
                *guard = Some(received);
                *guard = Some(self.fetch_once_more().await?);
            } else {
                *guard = Some(received);
            }
        }
        match guard.as_ref() {
            Some(c) => Ok(c.session.clone()),
            None => Err(GatewayError::ContractViolation {
                detail: "session du runtime absente".to_owned(),
            }
            .into()),
        }
    }

    /// Rafraîchit le jeton si `failed` est encore la session courante (un
    /// refus concurrent l'a peut-être déjà remplacée) ; rend la session à
    /// utiliser pour le rejeu.
    async fn refresh_if_current(
        &self,
        failed: &Arc<dyn RuntimeSession>,
    ) -> Result<Arc<dyn RuntimeSession>, RuntimeAccessError> {
        let mut guard = self.current.lock().await;
        if let Some(c) = guard.as_ref()
            && !Arc::ptr_eq(&c.session, failed)
        {
            return Ok(c.session.clone());
        }
        let fresh = self.fetch().await?;
        let session = fresh.session.clone();
        *guard = Some(fresh);
        Ok(session)
    }

    /// Nouveau jeton court par `get_runtime`, nouvelle session.
    async fn fetch(&self) -> Result<Current, RuntimeAccessError> {
        let remote = self.colab.get_runtime(&self.name).await.inspect_err(|e| {
            tracing::warn!(
                metric = "token_refresh",
                token_kind = "runtime",
                outcome = "failed",
                op = "runtime_token_refresh",
                runtime = self.name.id().as_str(),
                kind = e.kind().as_str(),
                error = %e,
                "rafraîchissement du jeton court impossible"
            );
        })?;
        let opened = self
            .skew_now(self.clock.now())
            .and_then(|at| self.open(&remote.connection, at));
        // Mesure d'ENF-OBS-010 (10 §4) : jeton court obtenu et session
        // ouverte, ou échec (heure ou session inutilisable).
        match &opened {
            Ok(_) => tracing::info!(
                metric = "token_refresh",
                token_kind = "runtime",
                outcome = "ok",
                op = "runtime_token_refresh",
                runtime = self.name.id().as_str(),
                "jeton court rafraîchi"
            ),
            Err(e) => tracing::warn!(
                metric = "token_refresh",
                token_kind = "runtime",
                outcome = "failed",
                op = "runtime_token_refresh",
                runtime = self.name.id().as_str(),
                error = %e,
                "jeton court obtenu mais session inutilisable"
            ),
        }
        opened
    }

    fn open(
        &self,
        conn: &ConnectionInfo,
        obtained_at: UtcDateTime,
    ) -> Result<Current, RuntimeAccessError> {
        let session = self.sessions.open(conn)?;
        let remaining = if conn.expire_time > obtained_at {
            (conn.expire_time - obtained_at).unsigned_abs()
        } else {
            Duration::ZERO
        };
        tracing::debug!(
            op = "runtime_session_open",
            runtime = self.name.id().as_str(),
            token_lifetime_s = remaining.as_secs(),
            "session Jupyter ouverte"
        );
        Ok(Current {
            session,
            obtained_at,
            expire_time: conn.expire_time,
        })
    }
}

impl RuntimeSupervisor {
    /// Vrai si le jeton `c`, qui vient d'être reçu, est déjà expiré à
    /// l'heure locale corrigée de l'écart mesuré (ENF-RES-013).
    fn expired_on_arrival(&self, c: &Current) -> Result<bool, RuntimeAccessError> {
        Ok(self.skew_now(self.clock.now())? >= c.expire_time)
    }

    /// Seule nouvelle tentative après un jeton expiré à sa réception
    /// (ENF-RES-013) : un `get_runtime` ; un jeton encore expiré donne
    /// `CLOCK_SKEW_TOO_LARGE` (`WARN`), jamais un rafraîchissement de plus.
    async fn fetch_once_more(&self) -> Result<Current, RuntimeAccessError> {
        tracing::info!(
            op = "runtime_token_refresh",
            runtime = self.name.id().as_str(),
            reason = "jeton expiré à sa réception",
            "jeton court déjà expiré à sa réception : une seule nouvelle tentative"
        );
        let retry = self.fetch().await?;
        if !self.expired_on_arrival(&retry)? {
            return Ok(retry);
        }
        let now = self.skew_now(self.clock.now())?;
        tracing::warn!(
            op = "runtime_token_refresh",
            runtime = self.name.id().as_str(),
            error_code = "CLOCK_SKEW_TOO_LARGE",
            expire_time = %retry.expire_time,
            local_now = %now,
            skew_measured = self.skew.get().is_some(),
            "jeton court encore expiré après une nouvelle tentative : horloge locale décalée, requête abandonnée"
        );
        Err(RuntimeAccessError::ClockSkewTooLarge {
            expire_time: retry.expire_time,
            now,
        })
    }

    /// Heure de Google estimée : heure locale corrigée de l'écart mesuré
    /// (aucun écart mesuré : nul, ENF-RES-009).
    fn skew_now(&self, local: UtcDateTime) -> Result<UtcDateTime, RuntimeAccessError> {
        self.skew
            .get()
            .unwrap_or_default()
            .server_now(local)
            .inspect_err(|e| self.clock_failed(e))
            .map_err(Into::into)
    }

    fn clock_failed(&self, e: &SkewError) {
        tracing::error!(
            op = "runtime_token_refresh",
            runtime = self.name.id().as_str(),
            error = %e,
            "échéance du jeton court incalculable"
        );
    }
}
