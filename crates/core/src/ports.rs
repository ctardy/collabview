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
    Bytes, ControlReply, ControlSnippet, DownloadSink, GatewayError, KernelId, ProgressSink,
    RemoteEntry, RemotePath, UploadSource,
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

/// Session sur le serveur Jupyter d'un runtime, liée à **une**
/// `connectionInfo` (URL et jeton court) : elle n'en change jamais. Le
/// `RuntimeSupervisor` de `collabview-engine` en ouvre une nouvelle après
/// chaque rafraîchissement du jeton court (EXF-COL-002, EXF-COL-006,
/// décision du 2026-12-11) ; une requête en cours garde la sienne.
///
/// Port ajouté au lot 2b-1 (02 §2) : seules les opérations de lecture du
/// jalon 2 ; les autres opérations y entrent avec
/// leur jalon. **Jalon 5, lot A0 (2026-12-12)** : dossier, envoi en flux,
/// téléchargement par plage, suppression, noyau et exécution de contrôle
/// (signatures ; implémentations aux lots A et B, d'ici là
/// [`GatewayError::NotImplemented`]). Chemins : relatifs à la racine `/`
/// de l'API `contents`, sous `content/collabview/` (07 §3).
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

    /// Crée un dossier (`PUT contents {type: "directory"}`) ; le parent
    /// doit exister (04 §3). Jalon 5.
    async fn make_dir(&self, path: &RemotePath) -> Result<(), GatewayError>;

    /// Envoi **en flux** de `src` vers `path` (`PUT contents`, 04 §3) :
    /// jusqu'à [`crate::gateway::TRANSFER_CHUNK_BYTES`] octets, une seule
    /// requête sans `chunk`, relançable ; au-delà, morceaux de 8 Mio,
    /// `chunk` = 1, 2, … puis −1 (EXF-COL-010), jamais rejoués seuls : un
    /// échec interrompt l'envoi, que l'appelant recommence au morceau 1
    /// avec une source neuve (EXF-COL-014). Progression émise au plus
    /// toutes les 250 ms (EXF-COL-013). Un PUT en une seule requête est
    /// idempotent : c'est le dépôt de `cancel.request` (décision n° 2 du
    /// 2026-12-12, 07 §4.1). Jalon 5.
    async fn upload(
        &self,
        path: &RemotePath,
        src: Box<dyn UploadSource>,
        progress: ProgressSink,
    ) -> Result<(), GatewayError>;

    /// Téléchargement de la plage `[from, from + len)` de `path` (`GET
    /// files` avec `Range`, réponse 206) vers `sink`, au fil de la réponse ;
    /// rend le nombre d'octets écrits (au plus `len`, moins à la fin du
    /// fichier). Le client contrôle la longueur reçue sans dépendre de
    /// `Content-Range` : un corps plus long que la plage est une
    /// [`GatewayError::ContractViolation`] (EXF-COL-011). Le découpage en
    /// plages de 8 Mio, le fichier `.part`, la reprise à l'octet près et la
    /// vérification du SHA-256 relèvent de l'appelant. Jalon 5, lot A :
    /// une coupure au milieu de la réponse est relancée par la passerelle
    /// pour le **reste** de la plage seulement (`Range` qui commence au
    /// premier octet non écrit), jamais en réécrivant un octet déjà remis
    /// à `sink`. La taille du fichier distant n'est pas lue ici (décision
    /// D3 du 2026-12-12) : l'appelant la connaît par `manifest.json`
    /// (`[{path, size, sha256}]`, 07 §3) ou par [`Self::list_dir`].
    async fn download_range(
        &self,
        path: &RemotePath,
        from: u64,
        len: u64,
        sink: &mut (dyn DownloadSink + Send),
    ) -> Result<u64, GatewayError>;

    /// Suppression d'un fichier ou d'un dossier (`DELETE contents`, **À
    /// VÉRIFIER** à travers le proxy, 04 §3). Jamais relancée (une seconde
    /// suppression répondrait 404). Sert au nettoyage d'un projet
    /// `sensitive` (ENF-PRIV-003) ; un échec est un `GuardEvent`
    /// `remote_cleanup_failed`. Jalon 5.
    async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError>;

    /// Crée un noyau (`POST {url}/api/kernels`, noyau par défaut `python3`).
    /// Décision n° 9 du 2026-12-12 : un noyau par runtime, identifiant
    /// gardé en mémoire par l'appelant, recréé seulement sur
    /// [`GatewayError::KernelNotFound`]. Jalon 5.
    async fn create_kernel(&self) -> Result<KernelId, GatewayError>;

    /// Exécution d'un court extrait de contrôle par le noyau `kernel`
    /// (EXF-COL-007, 04 §3.1) : une WebSocket **neuve** par appel, fermée
    /// ensuite ; protocole JSON par défaut ; jeton en en-tête et en
    /// paramètre `colab-runtime-proxy-token` ; `kernel_info_request` /
    /// `kernel_info_reply` avant tout `execute_request`. Une coupure
    /// **avant** l'envoi d'`execute_request` est réessayée (attente
    /// d'ENF-COL-001, nombre borné). Poignée de main refusée par un 404 :
    /// corps HTML (page de Jupyter, noyau inconnu) →
    /// [`GatewayError::KernelNotFound`] ; corps vide →
    /// [`GatewayError::ProxyTokenRejected`] (jeton du proxy refusé, 04 §3),
    /// sans nouvelle tentative : le `RuntimeSupervisor` rafraîchit le jeton
    /// court et rejoue une fois, puis conclut à `KernelNotFound` si le 404
    /// à corps vide revient avec le jeton neuf (décision D1 du 2026-12-12,
    /// 04 §3.1). `KernelNotFound` se relance par un noyau neuf, jamais sur
    /// le même `kernel` (décision D4). Une coupure ou un délai
    /// **après** l'envoi rend [`GatewayError::OutcomeUnknown`], jamais un
    /// renvoi. `timeout` borne l'appel entier. Jalon 5.
    async fn exec_control(
        &self,
        kernel: &KernelId,
        code: &ControlSnippet,
        timeout: Duration,
    ) -> Result<ControlReply, GatewayError>;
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
