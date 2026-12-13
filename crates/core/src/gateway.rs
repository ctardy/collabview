//! Types du port `RuntimeSession` (serveur Jupyter d'un runtime, 04 §3).
//!
//! **Types minimaux créés au lot 1a** pour compiler le port ; leur contenu
//! sera précisé avec le client Jupyter (lot 1b) et l'exécution (jalon 5).
//!
//! Jalon 5, lot A0 (2026-12-12) : contrat des transferts en flux
//! ([`UploadSource`], [`DownloadSink`], EXF-COL-010, EXF-COL-011,
//! EXF-COL-014), du noyau ([`KernelId`], décision n° 9 du 2026-12-12, 04
//! §3.1) et des erreurs `OutcomeUnknown` (02 §4, EXF-COL-007),
//! `KernelNotFound`, `LocalTransfer` et `NotImplemented`. Les
//! implémentations réelles arrivent aux lots A et B.

use std::sync::Arc;

use async_trait::async_trait;

use crate::error::ErrorKind;

/// Chemin sur le runtime, relatif à la racine de l'API `contents` (qui est
/// `/`, CONNAISSANCES). La normalisation (EXF-ART-003) arrive au jalon 5.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemotePath(pub String);

/// Octets lus sur le runtime. Alias de `Vec<u8>` : la crate `bytes` n'est pas
/// admise dans `collabview-core` (02 §2).
pub type Bytes = Vec<u8>;

/// Progression d'un transfert : octets transférés, total, débit (EXF-COL-013).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransferProgress {
    /// Octets transférés.
    pub transferred: u64,
    /// Taille totale.
    pub total: u64,
    /// Débit en octets par seconde.
    pub bytes_per_second: f64,
}

/// Destinataire des événements de progression.
pub type ProgressSink = Arc<dyn Fn(TransferProgress) + Send + Sync>;

/// Nature d'une entrée de dossier Jupyter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteEntryKind {
    /// Fichier.
    File,
    /// Dossier.
    Directory,
}

/// Entrée de `GET {url}/api/contents/{dossier}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    /// Chemin de l'entrée.
    pub path: RemotePath,
    /// Fichier ou dossier.
    pub kind: RemoteEntryKind,
    /// Taille, si Jupyter la donne.
    pub size: Option<u64>,
}

/// Court extrait de contrôle exécuté par le noyau (lancer, annuler, 04 §3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlSnippet(pub String);

/// Réponse d'un extrait de contrôle (contenu précisé au jalon 5, lot A :
/// `execute_reply` du protocole de messages Jupyter, ADR-008).
///
/// N'est **jamais** la vérité sur un lancement ni sur une annulation : elle
/// se lit dans les fichiers du run (`launch.lock`, `status.json`) par
/// l'API `contents` (07 §4.1, EXF-RUN-015).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlReply {
    /// Sortie texte de l'extrait (messages `stream` de `stdout` et
    /// `stderr`, dans l'ordre de réception).
    pub output: String,
    /// Statut de `execute_reply` : une exception Python de l'extrait n'est
    /// pas une erreur de la passerelle (le code a tourné), mais l'appelant
    /// doit la lire (jamais tenue pour un succès).
    pub status: ControlStatus,
}

/// Statut d'un `execute_reply` (protocole de messages Jupyter :
/// `ok`, `error`, `aborted`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlStatus {
    /// L'extrait s'est terminé sans exception.
    Ok,
    /// L'extrait a levé une exception (`ename`, `evalue` du message).
    Error {
        /// Nom de l'exception (ex. `FileExistsError`).
        ename: String,
        /// Message de l'exception.
        evalue: String,
    },
    /// Le noyau n'a pas exécuté l'extrait (requête précédente en erreur).
    Aborted,
}

/// Identifiant d'un noyau Jupyter (`POST {url}/api/kernels`, champ `id`).
///
/// Décision n° 9 du 2026-12-12 (04 §3.1) : **un** noyau créé par runtime,
/// son identifiant gardé **en mémoire** par l'appelant (jamais en base),
/// recréé quand la poignée de main de la WebSocket répond 404
/// ([`GatewayError::KernelNotFound`]). La santé du noyau ne se juge jamais
/// par `GET /api/kernels/{id}` (500 juste après une fermeture, constaté le
/// 2026-12-11).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KernelId(pub String);

/// Taille d'un morceau de transfert : 8 Mio de données brutes (EXF-COL-010,
/// EXF-COL-011).
pub const TRANSFER_CHUNK_BYTES: u64 = 8 * 1024 * 1024;

/// Source d'un envoi **en flux** (EXF-COL-010) : le contenu n'est jamais
/// chargé en entier en mémoire. Implémentée hors de `collabview-core` (un
/// fichier local lu par `collabview-engine`, ENF-CNC-005) ; une source en
/// mémoire, [`BytesSource`], sert aux petits fichiers de contrôle
/// (`cancel.request`, `in.manifest.json`, `main.py`).
///
/// Une source sert **un** envoi : un envoi interrompu recommence au
/// morceau 1 avec une source neuve (EXF-COL-014), jamais en rembobinant
/// celle-ci.
#[async_trait]
pub trait UploadSource: Send {
    /// Taille totale annoncée, en octets, connue avant le premier morceau
    /// (choix de la requête unique ou des morceaux, EXF-COL-010).
    fn size(&self) -> u64;

    /// Morceau suivant, d'au plus `max` octets ; vide à la fin. La somme
    /// des morceaux doit valoir [`UploadSource::size`] : un écart est une
    /// [`GatewayError::LocalTransfer`] (fichier modifié pendant l'envoi).
    ///
    /// # Errors
    /// [`GatewayError::LocalTransfer`] : lecture locale impossible.
    async fn next_chunk(&mut self, max: u64) -> Result<Bytes, GatewayError>;
}

/// Source en mémoire pour les petits fichiers écrits par l'application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BytesSource {
    data: Bytes,
    pos: usize,
}

impl BytesSource {
    /// Source qui rend `data`.
    #[must_use]
    pub fn new(data: Bytes) -> Self {
        Self { data, pos: 0 }
    }
}

#[async_trait]
impl UploadSource for BytesSource {
    fn size(&self) -> u64 {
        u64::try_from(self.data.len()).unwrap_or(u64::MAX)
    }

    async fn next_chunk(&mut self, max: u64) -> Result<Bytes, GatewayError> {
        let rest = self.data.get(self.pos..).unwrap_or_default();
        let take = usize::try_from(max).unwrap_or(usize::MAX).min(rest.len());
        let chunk = rest.get(..take).unwrap_or_default().to_vec();
        self.pos += take;
        Ok(chunk)
    }
}

/// Destination d'un téléchargement par plage (EXF-COL-011) : reçoit les
/// octets dans l'ordre, au fil de la réponse. Implémentée hors de
/// `collabview-core` (fichier `.part` local, `collabview-engine`).
#[async_trait]
pub trait DownloadSink: Send {
    /// Ajoute `data` à la suite des octets déjà reçus.
    ///
    /// # Errors
    /// [`GatewayError::LocalTransfer`] : écriture locale impossible.
    async fn write(&mut self, data: &[u8]) -> Result<(), GatewayError>;
}

/// Erreur du port `RuntimeSession` (02 §4 ; 404 à deux causes, 04 §4).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GatewayError {
    /// Fichier absent (404 de Jupyter).
    #[error("fichier absent sur le runtime")]
    FileNotFound,
    /// Jeton du proxy absent ou expiré (404 du proxy, corps vide).
    #[error("jeton du proxy refusé")]
    ProxyTokenRejected,
    /// Délai dépassé (ENF-COL-004).
    #[error("délai dépassé")]
    Timeout,
    /// Runtime injoignable.
    #[error("runtime injoignable (statut HTTP : {http_status:?})")]
    Unreachable {
        /// Statut HTTP, absent pour une erreur réseau.
        http_status: Option<u16>,
    },
    /// Chemin distant refusé avant tout appel (segment vide, `.` ou `..`).
    #[error("chemin distant invalide {path:?} : {rule}")]
    InvalidPath {
        /// Chemin refusé.
        path: String,
        /// Règle enfreinte.
        rule: &'static str,
    },
    /// Plage demandée hors du fichier (HTTP 416) : jamais convertie en
    /// contenu vide (comportement non observé à travers le proxy).
    #[error("plage demandée hors du fichier (HTTP 416)")]
    RangeNotSatisfiable,
    /// Refus non classé (ex. 400, 403, 409, 405) : jamais relancé.
    #[error("requête refusée par le runtime (statut HTTP : {http_status})")]
    Rejected {
        /// Statut HTTP.
        http_status: u16,
    },
    /// Réponse non conforme au contrat Jupyter observé (ENF-COL-012).
    #[error("réponse du runtime non conforme : {detail}")]
    ContractViolation {
        /// Règle en défaut.
        detail: String,
    },
    /// Issue **inconnue** d'une exécution de contrôle (02 §4, EXF-COL-007) :
    /// connexion coupée, ou délai expiré, **après** l'envoi
    /// d'`execute_request`. Code `RUNTIME_EXEC_OUTCOME_UNKNOWN`. Jamais
    /// rejouée par la passerelle ni par la couche de relance ; l'appelant
    /// vérifie par les fichiers et ne renvoie qu'une commande idempotente
    /// par construction (EXF-RUN-015).
    #[error("issue inconnue de l'exécution de contrôle (coupure après l'envoi)")]
    OutcomeUnknown,
    /// Poignée de main de la WebSocket du noyau refusée par un 404
    /// (décision n° 9 du 2026-12-12) : l'appelant crée un nouveau noyau
    /// puis renvoie la commande, ce qui est sûr car rien n'a été envoyé.
    /// Code `RUNTIME_KERNEL_NOT_FOUND`.
    ///
    /// Rendue par la passerelle pour un 404 **à corps HTML** (page de
    /// Jupyter : noyau inconnu) ; un 404 **à corps vide** y est
    /// [`Self::ProxyTokenRejected`], que le superviseur transforme en
    /// `KernelNotFound` s'il revient avec un jeton neuf (décision D1 du
    /// 2026-12-12, 04 §3.1).
    ///
    /// **Règle de relance (décision D4 du 2026-12-12)** : classée
    /// `retryable`, mais la relance passe **toujours** par la recréation du
    /// noyau (`create_kernel`) puis le renvoi de la commande sur le noyau
    /// neuf ; jamais par un nouvel `exec_control` sur le même
    /// [`KernelId`]. Ni la passerelle ni le superviseur ne la relancent
    /// d'eux-mêmes.
    #[error("noyau introuvable (poignée de main refusée par un 404)")]
    KernelNotFound,
    /// Lecture ou écriture **locale** impossible pendant un transfert
    /// (source plus courte ou plus longue que sa taille annoncée, fichier
    /// illisible, disque plein). Code `TRANSFER_LOCAL_IO`.
    #[error("transfert : erreur locale ({detail})")]
    LocalTransfer {
        /// Cause, sans chemin local (ENF-PRIV-005).
        detail: String,
    },
    /// Opération du port pas encore livrée par cet adaptateur (jalon 5,
    /// lot A0 : signatures seules ; implémentations aux lots A et B).
    /// Code `RUNTIME_OP_NOT_IMPLEMENTED`. Jamais une valeur feinte.
    #[error("opération {operation} non implémentée au lot A0 du jalon 5")]
    NotImplemented {
        /// Opération du port.
        operation: &'static str,
    },
}

impl GatewayError {
    /// Classement (04 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::FileNotFound => ErrorKind::UserAction,
            Self::ProxyTokenRejected
            | Self::Timeout
            | Self::Unreachable { .. }
            | Self::KernelNotFound => ErrorKind::Retryable,
            Self::LocalTransfer { .. } => ErrorKind::UserAction,
            // `OutcomeUnknown` : jamais relancée (02 §4).
            Self::InvalidPath { .. }
            | Self::RangeNotSatisfiable
            | Self::Rejected { .. }
            | Self::ContractViolation { .. }
            | Self::OutcomeUnknown
            | Self::NotImplemented { .. } => ErrorKind::Fatal,
        }
    }
}
