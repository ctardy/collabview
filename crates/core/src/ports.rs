//! Ports (traits) implémentés par les adaptateurs ; signatures telles
//! qu'écrites en 02 §2. Ils sont stockés en `Arc<dyn Port>` par les racines
//! de composition (objection A-16).
//!
//! Les dépôts (`ProjectRepo`, `PromptRepo`, `RunRepo`, `RuntimeRepo`,
//! `UsageRepo`) sont dans [`crate::repo`] (jalon 4, 03) ; `GuardEventRepo`
//! arrive avec le pilotage persistant.

use std::time::Duration;

use async_trait::async_trait;

use crate::auth::{AccessToken, AuthError, VaultError, VaultKey};
use crate::clock::{MonoInstant, UtcDateTime};
use crate::colab::{
    ColabError, ConnectionInfo, CreateRuntime, OperationRef, OperationStatus, RemoteRuntime,
    RuntimeSpec, Subscription,
};
use crate::confirm::{ConfirmError, ConfirmRequest};
use crate::gateway::{
    Bytes, ControlReply, ControlSnippet, FileDigest, GatewayError, LocalFile, LocalPath,
    ProgressSink, RemoteEntry, RemotePath,
};
use crate::ids::RuntimeName;
use crate::secret::SecretString;

/// API REST officielle de Colab (04 §2).
#[async_trait]
pub trait ColabControl: Send + Sync {
    /// `GET /v1beta/subscription`.
    async fn get_subscription(&self) -> Result<Subscription, ColabError>;
    /// `GET /v1beta/runtimespecs`.
    async fn list_runtime_specs(&self) -> Result<Vec<RuntimeSpec>, ColabError>;
    /// `POST /v1beta/runtimes?runtimeId=…&requestId=…`.
    async fn create_runtime(&self, req: CreateRuntime) -> Result<OperationRef, ColabError>;
    /// `GET /v1/{name}:wait`, au plus `max`.
    async fn wait_operation(
        &self,
        op: &OperationRef,
        max: Duration,
    ) -> Result<OperationStatus, ColabError>;
    /// `GET /v1beta/runtimes/{id}`.
    async fn get_runtime(&self, name: &RuntimeName) -> Result<RemoteRuntime, ColabError>;
    /// `GET /v1beta/runtimes`.
    async fn list_runtimes(&self) -> Result<Vec<RemoteRuntime>, ColabError>;
    /// `DELETE /v1beta/runtimes/{id}?allowMissing=true`.
    async fn delete_runtime(&self, name: &RuntimeName) -> Result<(), ColabError>;
}

/// Serveur Jupyter d'un runtime (04 §3).
#[async_trait]
pub trait RuntimeGateway: Send + Sync {
    /// Envoi d'un fichier (`PUT contents`, par morceaux).
    async fn upload(
        &self,
        rt: &RuntimeName,
        path: &RemotePath,
        src: LocalFile,
        progress: ProgressSink,
    ) -> Result<(), GatewayError>;
    /// Lecture d'une plage (`GET files` avec `Range`).
    async fn read_range(
        &self,
        rt: &RuntimeName,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Bytes, GatewayError>;
    /// Téléchargement vérifié par SHA-256.
    async fn download(
        &self,
        rt: &RuntimeName,
        path: &RemotePath,
        dst: &LocalPath,
        progress: ProgressSink,
    ) -> Result<FileDigest, GatewayError>;
    /// Liste d'un dossier (`GET contents`).
    async fn list_dir(
        &self,
        rt: &RuntimeName,
        path: &RemotePath,
    ) -> Result<Vec<RemoteEntry>, GatewayError>;
    /// Suppression (`DELETE contents`).
    async fn delete(&self, rt: &RuntimeName, path: &RemotePath) -> Result<(), GatewayError>;
    /// Exécution d'un court extrait de contrôle par le noyau.
    async fn exec_control(
        &self,
        rt: &RuntimeName,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, GatewayError>;
}

/// Session sur le serveur Jupyter d'un runtime, liée à **une**
/// `connectionInfo` (URL et jeton court) : elle n'en change jamais. Le
/// `RuntimeSupervisor` de `collabview-engine` en ouvre une nouvelle après
/// chaque rafraîchissement du jeton court (EXF-COL-002, EXF-COL-006,
/// décision du 2026-12-11) ; une requête en cours garde la sienne.
///
/// Port ajouté au lot 2b-1 (02 §2) : seules les opérations de lecture du
/// jalon 2 ; les autres opérations de [`RuntimeGateway`] y entreront avec
/// leur jalon.
#[async_trait]
pub trait RuntimeSession: Send + Sync {
    /// Liste d'un dossier (`GET contents`).
    async fn list_dir(&self, path: &RemotePath) -> Result<Vec<RemoteEntry>, GatewayError>;
    /// Lecture d'une plage (`GET files` avec `Range`).
    async fn read_range(
        &self,
        path: &RemotePath,
        from: u64,
        max: u64,
    ) -> Result<Bytes, GatewayError>;
    /// Sonde de démarrage `GET {url}/api/status` (06 §2 étape 4, 04 §3) :
    /// `Ok` sur un 200. Ajoutée au jalon 3 (`starting → ready`,
    /// EXF-RTM-004) ; un 500 n'est pas un échec à lui seul (ENF-RES-012),
    /// c'est l'appelant qui en juge.
    async fn status(&self) -> Result<(), GatewayError>;
}

/// Ouvre une [`RuntimeSession`] à partir d'une `connectionInfo` (port
/// ajouté au lot 2b-1, 02 §2).
pub trait RuntimeSessionFactory: Send + Sync {
    /// Session liée à `conn`.
    ///
    /// # Errors
    /// [`GatewayError`] si l'URL du runtime est refusée (garde réseau,
    /// ENF-COL-011) ou le client ne peut être construit.
    fn open(
        &self,
        conn: &ConnectionInfo,
    ) -> Result<std::sync::Arc<dyn RuntimeSession>, GatewayError>;
}

/// Fournit un jeton d'accès OAuth valide (EXF-AUTH-010).
#[async_trait]
pub trait TokenProvider: Send + Sync {
    /// Jeton d'accès courant, rafraîchi si nécessaire.
    async fn access_token(&self) -> Result<AccessToken, AuthError>;
    /// Force l'obtention d'un nouveau jeton après le refus (HTTP 401) de
    /// `rejected` par l'API (04 §4) : le jeton refusé n'est plus jamais
    /// rendu. Si le jeton courant a déjà été remplacé (refus concurrent),
    /// le jeton courant est rendu sans nouveau rafraîchissement.
    async fn refresh_after_rejection(
        &self,
        rejected: &AccessToken,
    ) -> Result<AccessToken, AuthError>;
}

/// Coffre du système. Synchrone car le coffre du système l'est ; n'est
/// JAMAIS appelé depuis l'exécuteur tokio : `collabview-auth` l'enveloppe
/// dans `spawn_blocking` avec un délai (ENF-AUTH-006).
pub trait SecretVault: Send + Sync {
    /// Écrit une entrée.
    ///
    /// # Errors
    /// [`VaultError`] si le coffre est absent, verrouillé ou en erreur.
    fn put(&self, k: &VaultKey, v: &SecretString) -> Result<(), VaultError>;
    /// Lit une entrée (`None` si elle n'existe pas).
    ///
    /// # Errors
    /// [`VaultError`] si le coffre est absent, verrouillé ou en erreur.
    fn get(&self, k: &VaultKey) -> Result<Option<SecretString>, VaultError>;
    /// Supprime l'entrée seulement si elle vaut `expected` (objection A-04) ;
    /// `true` si elle a été supprimée.
    ///
    /// # Errors
    /// [`VaultError`] si le coffre est absent, verrouillé ou en erreur.
    fn delete_if_equals(&self, k: &VaultKey, expected: &SecretString) -> Result<bool, VaultError>;
    /// Supprime une entrée.
    ///
    /// # Errors
    /// [`VaultError`] si le coffre est absent, verrouillé ou en erreur.
    fn delete(&self, k: &VaultKey) -> Result<(), VaultError>;
}

/// Horloge (EXF-DAT-007).
pub trait Clock: Send + Sync {
    /// Heure murale : persistance, « jour local ».
    fn now(&self) -> UtcDateTime;
    /// Instant monotone : durées en cours.
    fn monotonic(&self) -> MonoInstant;
}

/// Boîte de dialogue native ouverte par Rust (ENF-SEC-008).
#[async_trait]
pub trait UserConfirm: Send + Sync {
    /// `true` si l'utilisateur accepte.
    async fn confirm(&self, req: ConfirmRequest) -> Result<bool, ConfirmError>;
}
