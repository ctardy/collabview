//! Types du port `RuntimeGateway` (serveur Jupyter d'un runtime, 04 §3).
//!
//! **Types minimaux créés au lot 1a** pour compiler le port ; leur contenu
//! sera précisé avec le client Jupyter (lot 1b) et l'exécution (jalon 5).

use std::path::PathBuf;
use std::sync::Arc;

use crate::error::ErrorKind;

/// Chemin sur le runtime, relatif à la racine de l'API `contents` (qui est
/// `/`, CONNAISSANCES). La normalisation (EXF-ART-003) arrive au jalon 5.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemotePath(pub String);

/// Fichier local à envoyer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFile(pub PathBuf);

/// Chemin local de destination d'un téléchargement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPath(pub PathBuf);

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

/// Taille et SHA-256 calculés localement (EXF-DAT-004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDigest {
    /// Taille en octets.
    pub size: u64,
    /// Empreinte SHA-256.
    pub sha256: [u8; 32],
}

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

/// Réponse d'un extrait de contrôle (contenu précisé au jalon 5, ADR-008).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlReply {
    /// Sortie texte de l'extrait.
    pub output: String,
}

/// Erreur du port `RuntimeGateway` (02 §4 ; 404 à deux causes, 04 §4).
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
}

impl GatewayError {
    /// Classement (04 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::FileNotFound => ErrorKind::UserAction,
            Self::ProxyTokenRejected | Self::Timeout | Self::Unreachable { .. } => {
                ErrorKind::Retryable
            }
            Self::InvalidPath { .. }
            | Self::RangeNotSatisfiable
            | Self::Rejected { .. }
            | Self::ContractViolation { .. } => ErrorKind::Fatal,
        }
    }
}
