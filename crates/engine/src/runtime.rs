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
//!   (04 §4, EXF-COL-006), **sauf pour `exec_control`** : la poignée de main
//!   de la WebSocket refusée par un 404 à corps vide avec le jeton neuf
//!   donne `KernelNotFound` (décision D1 du 2026-12-12, 04 §3.1). Un 404
//!   HTML (`FileNotFound`, ou `KernelNotFound` pour la poignée de main) est
//!   rendu tel quel, sans rafraîchissement.
//! - `KernelNotFound` n'est **jamais** relancé ici sur le même noyau
//!   (décision D4) : la reprise passe par `create_kernel`, à l'appelant.
//! - Le rejeu ne s'applique qu'à un refus du **proxy** (404 à corps vide),
//!   qui n'a pas atteint Jupyter : rejouer une suppression, une création de
//!   noyau ou un extrait de contrôle est donc sûr. Un envoi refusé au
//!   morceau `k` est recommencé au morceau 1 avec une source neuve
//!   (EXF-COL-014), d'où la fabrique de sources de [`RuntimeSupervisor::upload`].
//!
//! Lot 2b-1 : lecture seule (liste de dossier, lecture d'une plage) ;
//! jalon 5, lot A : dossier, envoi, téléchargement par plage, suppression,
//! noyau et exécution de contrôle.

use std::sync::Arc;
use std::time::Duration;

use collabview_core::clock::UtcDateTime;
use collabview_core::colab::{ColabError, ConnectionInfo, RemoteRuntime};
use collabview_core::expiry::{ClockSkewCell, SkewError, short_token_refresh_due};
use collabview_core::gateway::{
    Bytes, ControlReply, ControlSnippet, DownloadSink, GatewayError, KernelId, ProgressSink,
    RemoteEntry, RemotePath, UploadSource,
};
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

    /// Crée un dossier du runtime.
    ///
    /// # Errors
    /// [`RuntimeAccessError`] (voir le module).
    pub async fn make_dir(&self, path: &RemotePath) -> Result<(), RuntimeAccessError> {
        self.with_replay("runtime_make_dir", |s| {
            let path = path.clone();
            async move { s.make_dir(&path).await }
        })
        .await
    }

    /// Supprime un fichier ou un dossier du runtime.
    ///
    /// # Errors
    /// [`RuntimeAccessError`] (voir le module).
    pub async fn delete(&self, path: &RemotePath) -> Result<(), RuntimeAccessError> {
        self.with_replay("runtime_delete", |s| {
            let path = path.clone();
            async move { s.delete(&path).await }
        })
        .await
    }

    /// Envoi en flux (EXF-COL-010). `source` fournit une source **neuve**
    /// à chaque tentative : un rejeu après un 404 à corps vide recommence
    /// au morceau 1 (EXF-COL-014), jamais avec une source entamée.
    ///
    /// # Errors
    /// [`RuntimeAccessError`] (voir le module) ; erreur de `source`.
    pub async fn upload<F>(
        &self,
        path: &RemotePath,
        source: F,
        progress: ProgressSink,
    ) -> Result<(), RuntimeAccessError>
    where
        F: Fn() -> Result<Box<dyn UploadSource>, GatewayError>,
    {
        self.with_replay("runtime_upload", |s| {
            let path = path.clone();
            let progress = progress.clone();
            let src = source();
            async move {
                // Relais du décorateur (ENF-PRIV-004) : `RuntimeSession::upload`
                // sur la session interne, atteint seulement par cette
                // méthode, elle-même interdite hors de
                // `privacy::upload_with_permit`.
                #[allow(clippy::disallowed_methods)]
                let sent = s.upload(&path, src?, progress);
                sent.await
            }
        })
        .await
    }

    /// Téléchargement en flux de `[from, from + len)` vers `sink`
    /// (EXF-COL-011). Un 404 à corps vide peut arriver **après** des
    /// octets déjà remis (coupure au milieu du corps, puis jeton refusé à
    /// la reprise de la passerelle) : le rejeu avec le jeton neuf reprend
    /// au premier octet non remis, compté ici, jamais au début de la plage
    /// (aucun octet remis deux fois).
    ///
    /// # Errors
    /// [`RuntimeAccessError`] (voir le module).
    pub async fn download_range(
        &self,
        path: &RemotePath,
        from: u64,
        len: u64,
        sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, RuntimeAccessError> {
        let op = "runtime_download_range";
        let session = self.session().await?;
        let mut counted = CountingSink {
            inner: sink,
            written: 0,
        };
        match session.download_range(path, from, len, &mut counted).await {
            Err(GatewayError::ProxyTokenRejected) => {
                let done = counted.written;
                let fresh = self.on_token_rejected(op, &session).await?;
                tracing::info!(
                    op,
                    runtime = self.name.id().as_str(),
                    resume_at = done,
                    "rejeu du téléchargement au premier octet non remis"
                );
                let rest = fresh
                    .download_range(path, from + done, len - done, counted.inner)
                    .await
                    .map_err(|e| self.second_rejection(op, e, false))?;
                Ok(done + rest)
            }
            other => other.map_err(Into::into),
        }
    }

    /// Crée un noyau (décision n° 9 du 2026-12-12).
    ///
    /// # Errors
    /// [`RuntimeAccessError`] (voir le module).
    pub async fn create_kernel(&self) -> Result<KernelId, RuntimeAccessError> {
        self.with_replay("runtime_create_kernel", |s| async move {
            s.create_kernel().await
        })
        .await
    }

    /// Exécution de contrôle (EXF-COL-007). Poignée de main en 404 à corps
    /// vide : jeton court rafraîchi, un seul rejeu ; si le 404 à corps vide
    /// revient avec le jeton neuf → [`GatewayError::KernelNotFound`]
    /// (décision D1 du 2026-12-12), que l'appelant traite en recréant le
    /// noyau (décision D4, jamais un nouvel essai sur `kernel`). `timeout`
    /// borne chaque appel à la passerelle (le rejeu a le sien).
    ///
    /// # Errors
    /// [`RuntimeAccessError`] (voir le module) ; `OutcomeUnknown` n'est
    /// jamais rejouée.
    pub async fn exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, RuntimeAccessError> {
        self.replay_as("runtime_exec_control", true, |s| {
            let (kernel, code) = (kernel.clone(), code.clone());
            async move { s.exec_control(&kernel, &code, timeout).await }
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
        self.replay_as(op, false, call).await
    }

    /// [`Self::with_replay`] ; `kernel_handshake` : un second 404 à corps
    /// vide est `KernelNotFound` (D1) au lieu d'`Unreachable`.
    async fn replay_as<T, F, Fut>(
        &self,
        op: &'static str,
        kernel_handshake: bool,
        call: F,
    ) -> Result<T, RuntimeAccessError>
    where
        F: Fn(Arc<dyn RuntimeSession>) -> Fut,
        Fut: std::future::Future<Output = Result<T, GatewayError>>,
    {
        let session = self.session().await?;
        match call(session.clone()).await {
            Err(GatewayError::ProxyTokenRejected) => {
                let fresh = self.on_token_rejected(op, &session).await?;
                call(fresh)
                    .await
                    .map_err(|e| self.second_rejection(op, e, kernel_handshake))
            }
            other => other.map_err(Into::into),
        }
    }

    /// Premier 404 à corps vide : jeton rafraîchi, session du rejeu.
    async fn on_token_rejected(
        &self,
        op: &'static str,
        session: &Arc<dyn RuntimeSession>,
    ) -> Result<Arc<dyn RuntimeSession>, RuntimeAccessError> {
        tracing::info!(
            op,
            runtime = self.name.id().as_str(),
            "404 à corps vide : jeton court rafraîchi, puis un seul rejeu"
        );
        self.refresh_if_current(session).await
    }

    /// Erreur du rejeu : un nouveau 404 à corps vide donne `Unreachable`
    /// (404), ou `KernelNotFound` pour une poignée de main (D1).
    fn second_rejection(
        &self,
        op: &'static str,
        e: GatewayError,
        kernel_handshake: bool,
    ) -> RuntimeAccessError {
        if e != GatewayError::ProxyTokenRejected {
            return e.into();
        }
        if kernel_handshake {
            tracing::warn!(
                op,
                runtime = self.name.id().as_str(),
                error_code = "RUNTIME_KERNEL_NOT_FOUND",
                "poignée de main encore refusée (404 à corps vide) avec le jeton neuf : noyau introuvable, à recréer (D1)"
            );
            return GatewayError::KernelNotFound.into();
        }
        tracing::warn!(
            op,
            runtime = self.name.id().as_str(),
            "second 404 à corps vide après rafraîchissement : runtime injoignable"
        );
        GatewayError::Unreachable {
            http_status: Some(404),
        }
        .into()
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

/// Destinataire qui compte les octets remis (rejeu d'un téléchargement
/// partiel, [`RuntimeSupervisor::download_range`]).
struct CountingSink<'a> {
    inner: &'a mut (dyn DownloadSink + Send),
    written: u64,
}

#[async_trait::async_trait]
impl DownloadSink for CountingSink<'_> {
    async fn write(&mut self, data: &[u8]) -> Result<(), GatewayError> {
        self.inner.write(data).await?;
        self.written += u64::try_from(data.len()).unwrap_or(u64::MAX);
        Ok(())
    }
}
