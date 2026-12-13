//! Collecte des artefacts d'un run (07 §5 ; jalon 5, lot C) : lecture de
//! `manifest.json`, confinement des chemins, téléchargement vérifié, écriture
//! atomique, marque de provenance.
//!
//! Déroulé de [`collect`] :
//! 0. reprise ([`recover_interrupted`], revue du lot C) : les `.part` de
//!    l'application laissés par une collecte interrompue sont retirés et
//!    les artefacts restés `downloading` passent `failed` ; la collecte est
//!    rejouable (`ArtifactRepo::record_listed` rend les lignes connues, un
//!    artefact déjà `verified` n'est pas retéléchargé) ;
//! 1. le dossier de sortie du projet doit exister (sinon
//!    [`CollectError::OutputDirMissing`], jamais recréé en silence) ; le
//!    dossier du run `<sortie>/<run_id>/` est créé dedans ;
//! 2. `manifest.json` est lu (au plus [`MANIFEST_MAX_BYTES`]) et validé :
//!    tableau d'objets `{path, size, sha256}` (07 §3), aucun champ en plus,
//!    empreinte de 64 caractères hexadécimaux minuscules, chemin unique, au
//!    plus [`MANIFEST_MAX_ENTRIES`] entrées. Un manifeste illisible rend
//!    [`CollectError::ManifestInvalid`] (run `failed`/`artifact_corrupt`) ;
//! 3. chaque entrée est enregistrée `listed` (tout ou rien), puis confinée
//!    (EXF-ART-003) : un chemin refusé passe `failed`, jamais écrit ;
//! 4. `out/` est listé (récursif, profondeur ≤ 16) : un fichier présent mais
//!    absent du manifeste est **signalé** ([`CollectReport::unlisted`],
//!    `WARN`), jamais téléchargé ; une entrée du manifeste absente de `out/`
//!    passe `failed` (EXF-ART-002) ;
//! 5. espace libre (ENF-RES-005, couture [`OutputVolume`]) : avant la
//!    collecte, sur le total à télécharger, puis avant chaque fichier ; il
//!    faut au moins la taille + 10 % ([`space_needed`]). Refus global →
//!    [`CollectError::InsufficientSpace`] ; refus d'un fichier → artefact
//!    `failed` ;
//! 6. chaque artefact est téléchargé par plages de 8 Mio dans un fichier
//!    `.<artifact_id>.part` du même dossier, ouvert par **création
//!    exclusive** (un fichier existant n'est jamais tronqué), empreinte
//!    calculée au fil de l'eau ; taille et SHA-256 comparés au manifeste
//!    (EXF-DAT-004) : écart → `corrupt`, fichier retiré ; concordance →
//!    marque de provenance posée sur le `.part` (EXF-ART-007), puis
//!    **publication** sous le nom final par lien dur (`hard_link`, qui
//!    échoue si le nom existe : un fichier local n'est jamais écrasé, le
//!    nom reçoit un suffixe `(n)`, EXF-ART-004), puis retrait du `.part`.
//!    Le nom final n'existe donc qu'avec un contenu vérifié et marqué
//!    (ENF-RES-005) ; une tâche abandonnée retire son `.part` ([`Drop`]) ;
//! 7. si le dossier de sortie disparaît pendant la collecte, l'erreur locale
//!    est reclassée en [`CollectError::OutputDirMissing`] et la collecte
//!    s'arrête (les artefacts restants passent `failed`).
//!
//! Le verdict du run se lit dans [`CollectReport::failure_reason`] : un
//! artefact `corrupt` → `artifact_corrupt`, sinon un `failed` →
//! `download_error`, sinon aucun. Les octets ne passent jamais par la base
//! (EXF-DAT-022) : seuls chemin, taille et empreintes y sont écrits.
//!
//! Journaux : identifiants du run et de l'artefact, tailles, empreintes
//! tronquées ; jamais un chemin, ni une chaîne lue sur le runtime (nom de
//! fichier, champ ou valeur du manifeste, détail d'une réponse : revue du
//! lot C, ENF-PRIV-005).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use collabview_core::artifact_path::{
    self, ArtifactPath, MAX_DEPTH, PathRefusal, PlannedName, ProvenanceMark, TargetOs,
};
use collabview_core::gateway::{
    DownloadSink, GatewayError, RemoteEntryKind, RemotePath, TRANSFER_CHUNK_BYTES,
};
use collabview_core::ports::RuntimeSession;
use collabview_core::repo::{
    Artifact, ArtifactId, ArtifactRepo, ArtifactState, ArtifactUpdate, FailureReason, NewArtifact,
    RunId, StoreError,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

/// Taille maximale de `manifest.json` : 16 Mio (décision du 2026-12-12,
/// lot C : le manifeste est une donnée non fiable, 09 §2).
pub const MANIFEST_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Nombre maximal d'entrées du manifeste : 10 000 (décision du 2026-12-12,
/// lot C).
pub const MANIFEST_MAX_ENTRIES: usize = 10_000;

/// Nombre maximal d'entrées lues en listant `out/` : au-delà, la liste est
/// marquée tronquée ([`CollectReport::listing_truncated`]).
pub const LISTING_MAX_ENTRIES: usize = 2 * MANIFEST_MAX_ENTRIES;

/// Nombre maximal de suffixes essayés pour un nom local (EXF-ART-004).
pub const SUFFIX_ATTEMPTS: u32 = 10_000;

/// Dossier distant d'un run (07 §3), relatif à la racine de l'API
/// `contents`.
#[must_use]
pub fn remote_run_dir(run: &RunId) -> RemotePath {
    RemotePath(format!("content/collabview/runs/{}", run.as_str()))
}

fn child(dir: &RemotePath, name: &str) -> RemotePath {
    RemotePath(format!("{}/{name}", dir.0))
}

/// Run à collecter.
#[derive(Debug, Clone)]
pub struct CollectTarget {
    /// Run.
    pub run_id: RunId,
    /// Dossier de sortie du projet, choisi par l'utilisateur (EXF-PRJ-003).
    pub output_dir: PathBuf,
}

/// Échec de la collecte entière (un artefact isolé en échec n'en est pas
/// un : il passe `failed` ou `corrupt` dans le rapport).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CollectError {
    /// Dossier de sortie absent, ou disparu pendant la collecte : jamais
    /// recréé (le choix appartient à l'utilisateur, EXF-PRJ-003).
    #[error("dossier de sortie du projet introuvable")]
    OutputDirMissing,
    /// Dossier de sortie inutilisable (pas un dossier, droits, lien).
    #[error("dossier de sortie inutilisable : {0}")]
    OutputDirUnusable(String),
    /// `manifest.json` absent alors que le run est terminé.
    #[error("manifest.json absent du runtime")]
    ManifestMissing,
    /// `manifest.json` illisible ou non conforme.
    #[error("manifest.json invalide : {0}")]
    ManifestInvalid(String),
    /// Artefact inconnu, ou d'un autre run ([`redownload`]).
    #[error("artefact inconnu pour ce run")]
    UnknownArtifact,
    /// `output.log` plus court que la sortie vue ([`download_output_log`]).
    #[error("output.log de {got} octets, {expected} attendus")]
    LogShorter {
        /// Octets attendus (`output_bytes_seen`).
        expected: u64,
        /// Octets reçus.
        got: u64,
    },
    /// Écriture locale impossible hors d'un artefact (ex. `output.log`).
    #[error("écriture locale impossible : {0}")]
    LocalIo(String),
    /// Une autre opération sur les fichiers de ce run (collecte,
    /// « télécharger de nouveau », journal complet, reprise) est en cours
    /// dans l'application : rien n'est touché, à réessayer.
    #[error("une opération sur les fichiers de ce run est déjà en cours")]
    RunBusy,
    /// Espace libre insuffisant (ENF-RES-005) : il faut `needed` octets
    /// (taille + 10 %), `available` sont libres. Rien n'est téléchargé.
    #[error("espace libre insuffisant : {needed} octets nécessaires, {available} libres")]
    InsufficientSpace {
        /// Octets nécessaires ([`space_needed`]).
        needed: u64,
        /// Octets libres sur le volume du dossier de sortie.
        available: u64,
    },
    /// Erreur du runtime pendant la lecture du manifeste ou de `out/`. Le
    /// message ne recopie aucune chaîne distante ([`gateway_label`]).
    #[error("runtime : {}", gateway_label(.0))]
    Gateway(#[from] GatewayError),
    /// Erreur de la base.
    #[error("base : {0}")]
    Store(#[from] StoreError),
}

impl CollectError {
    /// Raison d'échec du run qui en découle (03 §3.3, arc `collecting →
    /// failed`, revue du lot C) : toute erreur donne un verdict, aucun run
    /// ne reste `collecting`. Manifeste invalide → `artifact_corrupt` ;
    /// toute autre erreur, base comprise → `download_error`.
    #[must_use]
    pub fn failure_reason(&self) -> FailureReason {
        match self {
            Self::ManifestInvalid(_) => FailureReason::ArtifactCorrupt,
            Self::OutputDirMissing
            | Self::OutputDirUnusable(_)
            | Self::ManifestMissing
            | Self::UnknownArtifact
            | Self::LogShorter { .. }
            | Self::LocalIo(_)
            | Self::InsufficientSpace { .. }
            | Self::RunBusy
            | Self::Gateway(_)
            | Self::Store(_) => FailureReason::DownloadError,
        }
    }
}

/// Libellé d'une [`GatewayError`] pour les journaux et les motifs : sans
/// chemin distant ni détail de réponse (chaînes lues sur le runtime).
#[must_use]
pub fn gateway_label(e: &GatewayError) -> String {
    match e {
        GatewayError::InvalidPath { rule, .. } => format!("chemin distant invalide : {rule}"),
        GatewayError::ContractViolation { .. } => "réponse du runtime non conforme".to_owned(),
        GatewayError::LocalTransfer { .. } => "transfert : erreur locale".to_owned(),
        GatewayError::FileNotFound
        | GatewayError::ProxyTokenRejected
        | GatewayError::Timeout
        | GatewayError::Unreachable { .. }
        | GatewayError::RangeNotSatisfiable
        | GatewayError::Rejected { .. }
        | GatewayError::OutcomeUnknown
        | GatewayError::KernelNotFound
        | GatewayError::NotImplemented { .. } => e.to_string(),
    }
}

/// Octets libres exigés pour écrire `size` octets (ENF-RES-005) : taille
/// + 10 %, arrondi au-dessus, saturé à `u64::MAX`.
#[must_use]
pub fn space_needed(size: u64) -> u64 {
    size.saturating_add(size.div_ceil(10))
}

/// Volume du dossier de sortie : espace libre et marque de provenance
/// (couture injectable, revue du lot C). [`LocalVolume`] en production ;
/// les tests simulent un disque presque plein ou un volume sans flux de
/// données alternatifs sans toucher au vrai disque.
#[async_trait]
pub trait OutputVolume: Send + Sync {
    /// Octets libres sur le volume qui porte `dir`.
    ///
    /// # Errors
    /// Erreur du système.
    async fn available_bytes(&self, dir: &Path) -> io::Result<u64>;
    /// Pose la marque de provenance (EXF-ART-007) sur `path`.
    ///
    /// # Errors
    /// Marque impossible à poser (ex. FAT, exFAT) : l'artefact passe
    /// `failed`, jamais livré sans marque (décision du 2026-12-12).
    async fn mark_provenance(&self, path: &Path) -> io::Result<()>;
}

/// Volume réel : `fs4::available_space` (hors de l'exécuteur) et marque du
/// système ([`artifact_path::provenance_mark`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalVolume;

#[async_trait]
impl OutputVolume for LocalVolume {
    async fn available_bytes(&self, dir: &Path) -> io::Result<u64> {
        let dir = dir.to_owned();
        tokio::task::spawn_blocking(move || fs4::available_space(&dir))
            .await
            .map_err(|e| io::Error::other(format!("lecture de l'espace libre interrompue : {e}")))?
    }

    async fn mark_provenance(&self, path: &Path) -> io::Result<()> {
        apply_provenance_mark(path).await
    }
}

/// Contrôle l'espace libre du volume de `dir` avant d'écrire `size` octets
/// (ENF-RES-005).
async fn check_space(volume: &dyn OutputVolume, dir: &Path, size: u64) -> Result<(), CollectError> {
    let needed = space_needed(size);
    let available = volume
        .available_bytes(dir)
        .await
        .map_err(|e| CollectError::LocalIo(format!("espace libre illisible : {}", e.kind())))?;
    if available < needed {
        tracing::warn!(
            op = "artifact_collect",
            needed_bytes = needed,
            available_bytes = available,
            "espace libre insuffisant : téléchargement refusé (ENF-RES-005)"
        );
        return Err(CollectError::InsufficientSpace { needed, available });
    }
    Ok(())
}

/// Chemin du manifeste refusé par le confinement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// Artefact (état `failed`).
    pub artifact_id: ArtifactId,
    /// Motif.
    pub reason: PathRefusal,
}

/// Compte rendu d'une collecte.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectReport {
    /// Artefacts du run, état final, par chemin distant.
    pub artifacts: Vec<Artifact>,
    /// Chemins refusés par le confinement (EXF-ART-003).
    pub refused: Vec<Refused>,
    /// Fichiers présents dans `out/` mais absents du manifeste, chemins
    /// relatifs à `out/` : signalés, jamais téléchargés (EXF-ART-002).
    pub unlisted: Vec<String>,
    /// Liste de `out/` tronquée à [`LISTING_MAX_ENTRIES`] entrées.
    pub listing_truncated: bool,
}

impl CollectReport {
    /// Verdict du run : `artifact_corrupt` si un artefact est `corrupt`,
    /// sinon `download_error` si un artefact n'est pas `verified`, sinon
    /// `None` (artefacts vérifiés).
    #[must_use]
    pub fn failure_reason(&self) -> Option<FailureReason> {
        if self
            .artifacts
            .iter()
            .any(|a| a.state == ArtifactState::Corrupt)
        {
            Some(FailureReason::ArtifactCorrupt)
        } else if self
            .artifacts
            .iter()
            .any(|a| a.state != ArtifactState::Verified)
        {
            Some(FailureReason::DownloadError)
        } else {
            None
        }
    }

    /// Vrai si tous les artefacts sont vérifiés (ENF-PRIV-003 : condition
    /// de la suppression de `out/` sur le runtime).
    #[must_use]
    pub fn all_verified(&self) -> bool {
        self.failure_reason().is_none()
    }
}

/// Entrée de `manifest.json` (07 §3).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestEntry {
    path: String,
    size: u64,
    sha256: String,
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Plus grande taille admise : l'entier signé de SQLite (2^63 - 1).
const MANIFEST_MAX_SIZE: u64 = i64::MAX.unsigned_abs();

fn parse_manifest(data: &[u8]) -> Result<Vec<ManifestEntry>, CollectError> {
    // Motif sans chaîne distante (nom de champ, valeur) : catégorie,
    // position et longueur seulement (revue du lot C).
    let entries: Vec<ManifestEntry> = serde_json::from_slice(data).map_err(|e| {
        let category = match e.classify() {
            serde_json::error::Category::Io => "lecture",
            serde_json::error::Category::Syntax => "syntaxe",
            serde_json::error::Category::Data => "données hors format",
            serde_json::error::Category::Eof => "fin prématurée",
        };
        CollectError::ManifestInvalid(format!(
            "JSON ({category}) ligne {} colonne {}, {} octets",
            e.line(),
            e.column(),
            data.len()
        ))
    })?;
    if entries.len() > MANIFEST_MAX_ENTRIES {
        return Err(CollectError::ManifestInvalid(format!(
            "{} entrées, au plus {MANIFEST_MAX_ENTRIES}",
            entries.len()
        )));
    }
    let mut seen = BTreeSet::new();
    for (i, e) in entries.iter().enumerate() {
        if !is_sha256(&e.sha256) {
            return Err(CollectError::ManifestInvalid(format!(
                "entrée {i} : empreinte SHA-256 invalide"
            )));
        }
        if e.path.is_empty() {
            return Err(CollectError::ManifestInvalid(format!(
                "entrée {i} : chemin vide"
            )));
        }
        if e.size > MANIFEST_MAX_SIZE {
            return Err(CollectError::ManifestInvalid(format!(
                "entrée {i} : taille au-delà de {MANIFEST_MAX_SIZE} octets"
            )));
        }
        if !seen.insert(e.path.as_str()) {
            return Err(CollectError::ManifestInvalid(format!(
                "entrée {i} : chemin en double"
            )));
        }
    }
    Ok(entries)
}

async fn read_manifest(
    session: &dyn RuntimeSession,
    run_dir: &RemotePath,
) -> Result<Vec<ManifestEntry>, CollectError> {
    let path = child(run_dir, "manifest.json");
    let mut data: Vec<u8> = Vec::new();
    loop {
        let len = data.len() as u64;
        if len > MANIFEST_MAX_BYTES {
            return Err(CollectError::ManifestInvalid(format!(
                "plus de {MANIFEST_MAX_BYTES} octets"
            )));
        }
        let want = TRANSFER_CHUNK_BYTES.min(MANIFEST_MAX_BYTES + 1 - len);
        match session.read_range(&path, len, want).await {
            Err(GatewayError::FileNotFound) if data.is_empty() => {
                return Err(CollectError::ManifestMissing);
            }
            Err(GatewayError::RangeNotSatisfiable) if !data.is_empty() => break,
            Err(e) => return Err(e.into()),
            Ok(chunk) => {
                let got = chunk.len() as u64;
                if got > want {
                    return Err(GatewayError::ContractViolation {
                        detail: format!("lecture de {got} octets pour {want} demandés"),
                    }
                    .into());
                }
                data.extend_from_slice(&chunk);
                if got < want {
                    break;
                }
            }
        }
    }
    parse_manifest(&data)
}

/// Contenu de `out/` : fichiers (chemin relatif → taille), dossiers trop
/// profonds, troncature.
#[derive(Debug, Default)]
struct Listing {
    files: BTreeMap<String, Option<u64>>,
    too_deep: Vec<String>,
    truncated: bool,
}

async fn list_out(
    session: &dyn RuntimeSession,
    run_dir: &RemotePath,
) -> Result<Listing, CollectError> {
    let out = child(run_dir, "out");
    let prefix = format!("{}/", out.0);
    let mut listing = Listing::default();
    let mut stack: Vec<(RemotePath, usize)> = vec![(out, 1)];
    let mut seen = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        let entries = match session.list_dir(&dir).await {
            Ok(e) => e,
            // `out/` absent : aucun fichier produit.
            Err(GatewayError::FileNotFound) if depth == 1 => return Ok(listing),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            seen += 1;
            if seen > LISTING_MAX_ENTRIES {
                listing.truncated = true;
                return Ok(listing);
            }
            let Some(rel) = entry.path.0.strip_prefix(&prefix) else {
                return Err(GatewayError::ContractViolation {
                    detail: "entrée de dossier hors du dossier listé".to_owned(),
                }
                .into());
            };
            let rel = rel.to_owned();
            match entry.kind {
                RemoteEntryKind::File => {
                    listing.files.insert(rel, entry.size);
                }
                RemoteEntryKind::Directory if depth < MAX_DEPTH => {
                    stack.push((entry.path, depth + 1));
                }
                RemoteEntryKind::Directory => listing.too_deep.push(rel),
            }
        }
    }
    Ok(listing)
}

/// Dossier local du run, sous le dossier de sortie, et racine résolue pour
/// les contrôles de confinement.
#[derive(Debug, Clone)]
struct LocalRun {
    output_dir: PathBuf,
    run_dir: PathBuf,
    resolved_run_dir: PathBuf,
}

/// Le dossier de sortie a-t-il disparu ? Seule une absence avérée compte
/// (`NotFound`) ; toute autre erreur de lecture est rendue telle quelle.
async fn output_dir_state(output_dir: &Path) -> Result<(), CollectError> {
    match tokio::fs::metadata(output_dir).await {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(CollectError::OutputDirUnusable(
            "le chemin n'est pas un dossier".to_owned(),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(CollectError::OutputDirMissing),
        Err(e) => Err(CollectError::OutputDirUnusable(e.kind().to_string())),
    }
}

/// Erreur locale pendant l'écriture d'un artefact : collecte arrêtée si le
/// dossier de sortie a disparu, sinon artefact en échec.
async fn classify_local(local: &LocalRun, e: &io::Error) -> Result<String, CollectError> {
    output_dir_state(&local.output_dir).await?;
    Ok(e.kind().to_string())
}

async fn ensure_real_dir(p: &Path) -> io::Result<()> {
    let m = tokio::fs::symlink_metadata(p).await?;
    if m.file_type().is_symlink() || !m.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "un élément qui n'est pas un dossier occupe ce nom",
        ));
    }
    Ok(())
}

async fn prepare_run_dir(target: &CollectTarget) -> Result<LocalRun, CollectError> {
    output_dir_state(&target.output_dir).await?;
    let run_dir = target.output_dir.join(target.run_id.as_str());
    match tokio::fs::create_dir(&run_dir).await {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            ensure_real_dir(&run_dir)
                .await
                .map_err(|e| CollectError::OutputDirUnusable(e.to_string()))?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(CollectError::OutputDirMissing);
        }
        Err(e) => return Err(CollectError::OutputDirUnusable(e.kind().to_string())),
    }
    let resolved_run_dir = tokio::fs::canonicalize(&run_dir)
        .await
        .map_err(|e| CollectError::OutputDirUnusable(e.kind().to_string()))?;
    Ok(LocalRun {
        output_dir: target.output_dir.clone(),
        run_dir,
        resolved_run_dir,
    })
}

/// Crée les dossiers d'un artefact sous le dossier du run, un composant à
/// la fois (`create_dir`, jamais `create_dir_all` : un dossier de sortie
/// disparu n'est jamais recréé), puis vérifie que le dossier obtenu est
/// bien sous le dossier du run une fois les liens résolus.
async fn ensure_dirs(local: &LocalRun, dirs: &[String]) -> io::Result<PathBuf> {
    let mut p = local.run_dir.clone();
    for d in dirs {
        p.push(d);
        match tokio::fs::create_dir(&p).await {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => ensure_real_dir(&p).await?,
            Err(e) => return Err(e),
        }
    }
    let resolved = tokio::fs::canonicalize(&p).await?;
    if !resolved.starts_with(&local.resolved_run_dir) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "dossier hors du dossier du run",
        ));
    }
    Ok(p)
}

/// Nom du fichier temporaire de l'application pour la clé `key`
/// (identifiant d'artefact, ou du run pour `output.log`). Le confinement
/// refuse ces noms pour un artefact (`PathRefusal::TemporaryName`).
fn part_name(key: &str) -> String {
    format!(".{key}.part")
}

/// Ouvre `.<key>.part` dans `dir` par **création exclusive** (revue du
/// lot C) : un fichier existant (reste d'un essai, fichier d'un tiers)
/// n'est jamais tronqué ni réutilisé → `AlreadyExists`.
///
/// Sous Windows, le fichier est ouvert **sans** `FILE_SHARE_DELETE`
/// (2e revue du lot C) : tant que l'application le tient ouvert (jusqu'à
/// la publication), personne ne peut le supprimer ni le renommer ; la
/// marque `:Zone.Identifier` ne peut donc pas recréer un `.part` vide.
async fn open_part(dir: &Path, key: &str) -> io::Result<PartGuard> {
    let path = dir.join(part_name(key));
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        /// `FILE_SHARE_READ | FILE_SHARE_WRITE`, sans `FILE_SHARE_DELETE`.
        const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        options.share_mode(SHARE_READ_WRITE);
    }
    let file = options.open(&path).await?;
    Ok(PartGuard {
        path,
        file: Some(file),
    })
}

/// `.part` créé par l'application, **tenu ouvert** jusqu'à la publication :
/// fermé puis retiré quand la garde est lâchée, y compris quand la tâche de
/// collecte est abandonnée en plein transfert (ENF-RES-005). Un seul
/// `unlink`, synchrone car `Drop` ne peut pas attendre ; un échec est
/// journalisé (`WARN`), jamais avalé, et le fichier sera retiré par
/// [`recover_interrupted`].
struct PartGuard {
    path: PathBuf,
    file: Option<tokio::fs::File>,
}

impl PartGuard {
    /// Ferme le fichier en attendant la fin de toute écriture en vol
    /// (`tokio::fs::File` écrit en tâche de fond : lâché sans attendre, la
    /// poignée resterait ouverte et, sans `FILE_SHARE_DELETE`, le retrait
    /// échouerait). Le retrait suit au `Drop`.
    async fn close(&mut self) {
        if let Some(file) = self.file.take() {
            drop(file.into_std().await);
        }
    }

    /// Fichier ouvert (présent tant que la garde vit).
    fn file(&mut self) -> io::Result<&mut tokio::fs::File> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("fichier temporaire déjà fermé"))
    }
}

impl Drop for PartGuard {
    fn drop(&mut self) {
        // Fermé d'abord : sans `FILE_SHARE_DELETE`, notre propre poignée
        // empêcherait le retrait.
        drop(self.file.take());
        if let Err(e) = std::fs::remove_file(&self.path)
            && e.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(
                op = "artifact_collect",
                error = %e.kind(),
                "fichier temporaire d'artefact non retiré (repris au prochain démarrage)"
            );
        }
    }
}

#[derive(Debug)]
enum ReserveError {
    Io(io::Error),
    Name(PathRefusal),
    Exhausted,
}

/// Dossier de l'artefact (créé sous le dossier du run) et `.part` ouvert.
async fn open_artifact_part(
    local: &LocalRun,
    planned: &PlannedName,
    key: &str,
) -> io::Result<(PathBuf, PartGuard)> {
    let dir = ensure_dirs(local, planned_dirs(planned)).await?;
    let guard = open_part(&dir, key).await?;
    Ok((dir, guard))
}

/// Dossiers d'un nom planifié (tous les composants sauf le dernier).
fn planned_dirs(planned: &PlannedName) -> &[String] {
    let comps = planned.path.components();
    comps.get(..comps.len().saturating_sub(1)).unwrap_or(&[])
}

/// Le fichier local `path` existe-t-il avec exactement `size` octets et
/// l'empreinte `sha256` ? `Ok(false)` s'il est absent ou différent.
async fn local_copy_matches(path: &Path, size: u64, sha256: &str) -> io::Result<bool> {
    use tokio::io::AsyncReadExt as _;
    let mut file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let meta = file.metadata().await?;
    if !meta.is_file() || meta.len() != size {
        return Ok(false);
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    Ok(hex(&hasher.finalize()) == sha256)
}

/// Copie locale d'un artefact `verified` intacte (présence, taille,
/// SHA-256 enregistrés) ? Une erreur de lecture compte comme « non
/// intacte » (l'artefact est retéléchargé), journalisée en `WARN`.
async fn verified_copy_intact(row: &Artifact) -> bool {
    let (Some(path), Some(sha)) = (row.local_path.as_deref(), row.sha256.as_deref()) else {
        return false;
    };
    match local_copy_matches(Path::new(path), row.size_bytes, sha).await {
        Ok(intact) => intact,
        Err(e) => {
            tracing::warn!(
                op = "artifact_collect",
                artifact_id = row.id.as_str(),
                error = %e.kind(),
                "copie locale d'un artefact vérifié illisible : retéléchargée"
            );
            false
        }
    }
}

/// Runs dont une opération sur les fichiers locaux est en cours dans ce
/// processus (collecte, « télécharger de nouveau », journal complet,
/// reprise ; 2e revue du lot C) : deux opérations sur le même run se
/// marcheraient dessus (`.part` retiré, ligne passée `failed`).
static BUSY_RUNS: std::sync::LazyLock<std::sync::Mutex<BTreeSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(BTreeSet::new()));

/// Verrou d'un run, rendu quand il est lâché (abandon compris).
struct RunLock {
    run: String,
}

impl RunLock {
    /// Prend le verrou du run, sans attendre : déjà pris →
    /// [`CollectError::RunBusy`].
    fn acquire(run: &RunId) -> Result<Self, CollectError> {
        let mut busy = BUSY_RUNS
            .lock()
            .map_err(|_| CollectError::LocalIo("verrou des runs empoisonné".to_owned()))?;
        if !busy.insert(run.as_str().to_owned()) {
            tracing::warn!(
                op = "artifact_collect",
                run_id = run.as_str(),
                "opération refusée : une autre opération sur les fichiers du run est en cours"
            );
            return Err(CollectError::RunBusy);
        }
        Ok(Self {
            run: run.as_str().to_owned(),
        })
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        match BUSY_RUNS.lock() {
            Ok(mut busy) => {
                busy.remove(&self.run);
            }
            Err(poisoned) => {
                tracing::error!(op = "artifact_collect", run_id = %self.run, "verrou des runs empoisonné : run libéré quand même");
                poisoned.into_inner().remove(&self.run);
            }
        }
    }
}

/// Publie le `.part` vérifié sous le premier nom libre (`planned`, puis
/// suffixes ` (n)`) par lien dur : `hard_link` échoue si le nom existe, un
/// fichier local n'est donc jamais écrasé (EXF-ART-004), et le nom final
/// n'apparaît qu'avec le contenu complet (ENF-RES-005). Le flux de
/// provenance appartient au fichier, il suit le lien.
async fn publish(dir: &Path, planned: &PlannedName, part: &Path) -> Result<PathBuf, ReserveError> {
    let mut n = planned.suffix;
    let end = planned.suffix.saturating_add(SUFFIX_ATTEMPTS);
    loop {
        if n >= end {
            return Err(ReserveError::Exhausted);
        }
        let candidate = planned.path.with_suffix(n).map_err(ReserveError::Name)?;
        let name = candidate
            .components()
            .last()
            .ok_or(ReserveError::Name(PathRefusal::Empty))?;
        let path = dir.join(name);
        match tokio::fs::hard_link(part, &path).await {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(ReserveError::Io(e)),
        }
    }
}

/// Fichier `.part` qui calcule l'empreinte au fil de l'écriture.
struct HashingSink<'a> {
    file: &'a mut tokio::fs::File,
    hasher: Sha256,
    written: u64,
    io_error: Option<io::Error>,
}

#[async_trait]
impl DownloadSink for HashingSink<'_> {
    async fn write(&mut self, data: &[u8]) -> Result<(), GatewayError> {
        self.hasher.update(data);
        self.written += data.len() as u64;
        if let Err(e) = self.file.write_all(data).await {
            let detail = e.kind().to_string();
            self.io_error = Some(e);
            return Err(GatewayError::LocalTransfer { detail });
        }
        Ok(())
    }
}

/// Lit `size` octets de `path` par plages, puis sonde un octet de plus :
/// `true` si le fichier distant fait exactement `size` octets.
async fn fetch(
    session: &dyn RuntimeSession,
    path: &RemotePath,
    size: u64,
    sink: &mut HashingSink<'_>,
) -> Result<bool, GatewayError> {
    let mut offset = 0u64;
    while offset < size {
        let len = (size - offset).min(TRANSFER_CHUNK_BYTES);
        let n = session.download_range(path, offset, len, sink).await?;
        if n > len {
            return Err(GatewayError::ContractViolation {
                detail: format!("plage de {n} octets pour {len} demandés"),
            });
        }
        if n == 0 {
            return Ok(false);
        }
        offset += n;
    }
    match session.download_range(path, size, 1, sink).await {
        Ok(0) | Err(GatewayError::RangeNotSatisfiable) => Ok(true),
        Ok(_) => Ok(false),
        Err(e) => Err(e),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn target_os() -> TargetOs {
    if cfg!(windows) {
        TargetOs::Windows
    } else if cfg!(target_os = "macos") {
        TargetOs::MacOs
    } else {
        TargetOs::Other
    }
}

/// Pose la marque de provenance (EXF-ART-007) sur `path`. Windows : flux
/// `Zone.Identifier` (`ZoneId=3`) ; Linux : rien (09 §3) ; macOS : erreur
/// explicite (reporté, 07 §5).
async fn apply_provenance_mark(path: &Path) -> io::Result<()> {
    match artifact_path::provenance_mark(target_os()) {
        None => Ok(()),
        Some(ProvenanceMark::AlternateStream { stream, content }) => {
            let mut s = path.as_os_str().to_owned();
            s.push(":");
            s.push(stream);
            tokio::fs::write(PathBuf::from(s), content).await
        }
        Some(ProvenanceMark::ExtendedAttribute { name }) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("attribut {name} non posé : macOS reporté (07 §5)"),
        )),
    }
}

/// Issue du téléchargement d'un artefact.
enum Outcome {
    Verified { local_path: String, sha256: String },
    Corrupt { sha256: String },
    Failed { cause: String },
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// Télécharge un artefact et met sa ligne à jour. `Err` seulement si la
/// collecte entière doit s'arrêter (dossier de sortie disparu, base).
async fn download_one(
    session: &dyn RuntimeSession,
    repo: &dyn ArtifactRepo,
    volume: &dyn OutputVolume,
    local: &LocalRun,
    run_dir: &RemotePath,
    row: &Artifact,
    planned: &PlannedName,
) -> Result<Artifact, CollectError> {
    let id = &row.id;
    let expected = row.remote_sha256.clone().unwrap_or_default();
    repo.update(
        id,
        ArtifactUpdate {
            state: ArtifactState::Downloading,
            local_path: None,
            sha256: None,
        },
    )
    .await?;
    let outcome = transfer(&Job {
        session,
        volume,
        local,
        run_dir,
        row,
        planned,
        expected: &expected,
    })
    .await?;
    let update = match &outcome {
        Outcome::Verified { local_path, sha256 } => {
            tracing::info!(
                op = "artifact_collect",
                run_id = row.run_id.as_str(),
                artifact_id = id.as_str(),
                size_bytes = row.size_bytes,
                sha256 = short(sha256),
                "artefact vérifié"
            );
            ArtifactUpdate {
                state: ArtifactState::Verified,
                local_path: Some(local_path.clone()),
                sha256: Some(sha256.clone()),
            }
        }
        Outcome::Corrupt { sha256 } => {
            tracing::error!(
                op = "artifact_collect",
                run_id = row.run_id.as_str(),
                artifact_id = id.as_str(),
                size_bytes = row.size_bytes,
                expected = short(&expected),
                actual = short(sha256),
                "artefact corrompu : empreinte ou taille différente du manifeste (EXF-DAT-004)"
            );
            ArtifactUpdate {
                state: ArtifactState::Corrupt,
                local_path: None,
                sha256: Some(sha256.clone()),
            }
        }
        Outcome::Failed { cause } => {
            tracing::warn!(
                op = "artifact_collect",
                run_id = row.run_id.as_str(),
                artifact_id = id.as_str(),
                cause = %cause,
                "artefact non téléchargé"
            );
            ArtifactUpdate {
                state: ArtifactState::Failed,
                local_path: None,
                sha256: None,
            }
        }
    };
    Ok(repo.update(id, update).await?)
}

/// Téléchargement d'un artefact : session, volume, dossiers, ligne, nom
/// planifié, empreinte attendue.
struct Job<'a> {
    session: &'a dyn RuntimeSession,
    volume: &'a dyn OutputVolume,
    local: &'a LocalRun,
    run_dir: &'a RemotePath,
    row: &'a Artifact,
    planned: &'a PlannedName,
    expected: &'a str,
}

/// Espace libre, `.part` exclusif, transfert, contrôle, marque,
/// publication, puis fermeture et retrait du `.part` (fermeture attendue :
/// une écriture encore en vol garderait la poignée), puis contrôle de la
/// taille du fichier publié. Sur toute issue autre que `Verified`, le
/// `.part` est retiré et aucun nom final n'a été créé.
async fn transfer(job: &Job<'_>) -> Result<Outcome, CollectError> {
    let (local, row) = (job.local, job.row);
    match check_space(job.volume, &local.run_dir, row.size_bytes).await {
        Ok(()) => {}
        Err(CollectError::InsufficientSpace { needed, available }) => {
            return Ok(Outcome::Failed {
                cause: format!(
                    "espace libre insuffisant (ENF-RES-005) : {needed} octets nécessaires, {available} libres"
                ),
            });
        }
        Err(CollectError::LocalIo(cause)) => return Ok(Outcome::Failed { cause }),
        Err(e) => return Err(e),
    }
    let (dir, mut guard) = match open_artifact_part(local, job.planned, row.id.as_str()).await {
        Ok(v) => v,
        Err(e) => {
            return Ok(Outcome::Failed {
                cause: format!("fichier temporaire : {}", classify_local(local, &e).await?),
            });
        }
    };
    let out = transfer_held(job, &dir, &mut guard).await;
    guard.close().await;
    drop(guard);
    let (local_path, sha256) = match out? {
        Outcome::Verified { local_path, sha256 } => (local_path, sha256),
        other => return Ok(other),
    };
    // Contrôle du fichier publié (2e revue du lot C) : sa taille doit être
    // celle vérifiée ; sinon le lien vient d'être créé par nous, il est
    // retiré et l'artefact échoue.
    match tokio::fs::metadata(&local_path).await {
        Ok(m) if m.len() == row.size_bytes => Ok(Outcome::Verified { local_path, sha256 }),
        other => {
            let cause = match other {
                Ok(m) => format!(
                    "fichier publié de {} octets, {} attendus",
                    m.len(),
                    row.size_bytes
                ),
                Err(e) => format!("fichier publié illisible : {}", e.kind()),
            };
            if let Err(e) = tokio::fs::remove_file(&local_path).await
                && e.kind() != io::ErrorKind::NotFound
            {
                tracing::error!(op = "artifact_collect", artifact_id = row.id.as_str(), error = %e.kind(), "fichier publié incohérent non retiré");
            }
            Ok(Outcome::Failed { cause })
        }
    }
}

/// Transfert dans le `.part` tenu ouvert par `guard`, contrôle, marque,
/// publication par lien dur (le `.part` encore ouvert).
async fn transfer_held(
    job: &Job<'_>,
    dir: &Path,
    guard: &mut PartGuard,
) -> Result<Outcome, CollectError> {
    let (local, row, planned, expected) = (job.local, job.row, job.planned, job.expected);
    let volume = job.volume;
    let run_dir = job.run_dir;
    let part_path = guard.path.clone();
    let file = match guard.file() {
        Ok(f) => f,
        Err(e) => {
            return Ok(Outcome::Failed {
                cause: format!("fichier temporaire : {}", e.kind()),
            });
        }
    };
    let mut sink = HashingSink {
        file,
        hasher: Sha256::new(),
        written: 0,
        io_error: None,
    };
    let remote = child(&child(run_dir, "out"), &row.remote_path);
    let fetched = fetch(job.session, &remote, job.row.size_bytes, &mut sink).await;
    let flushed = match &fetched {
        Ok(_) => match sink.file.flush().await {
            Ok(()) => sink.file.sync_all().await,
            Err(e) => Err(e),
        },
        Err(_) => Ok(()),
    };
    // Le `.part` reste ouvert (garde) jusqu'à la publication.
    let HashingSink {
        hasher, io_error, ..
    } = sink;
    let exact = match fetched {
        Ok(exact) => exact,
        Err(GatewayError::LocalTransfer { .. }) => {
            let e = io_error.unwrap_or_else(|| io::Error::other("écriture locale"));
            return Ok(Outcome::Failed {
                cause: format!("écriture locale : {}", classify_local(local, &e).await?),
            });
        }
        Err(e) => {
            return Ok(Outcome::Failed {
                cause: format!("runtime : {}", gateway_label(&e)),
            });
        }
    };
    if let Err(e) = flushed {
        return Ok(Outcome::Failed {
            cause: format!("écriture locale : {}", classify_local(local, &e).await?),
        });
    }
    let sha256 = hex(&hasher.finalize());
    if !exact || sha256 != expected {
        return Ok(Outcome::Corrupt { sha256 });
    }
    if let Err(e) = volume.mark_provenance(&part_path).await {
        return Ok(Outcome::Failed {
            cause: format!(
                "marque de provenance (EXF-ART-007) : {}",
                classify_local(local, &e).await?
            ),
        });
    }
    if dir.to_str().is_none() {
        return Ok(Outcome::Failed {
            cause: "chemin local non Unicode".to_owned(),
        });
    }
    let final_path = match publish(dir, planned, &part_path).await {
        Ok(p) => p,
        Err(ReserveError::Io(e)) => {
            return Ok(Outcome::Failed {
                cause: format!("publication : {}", classify_local(local, &e).await?),
            });
        }
        Err(ReserveError::Name(r)) => {
            return Ok(Outcome::Failed {
                cause: format!("nom local : {r}"),
            });
        }
        Err(ReserveError::Exhausted) => {
            return Ok(Outcome::Failed {
                cause: format!("aucun nom libre après {SUFFIX_ATTEMPTS} suffixes"),
            });
        }
    };
    let local_path = match final_path.into_os_string().into_string() {
        Ok(s) => s,
        Err(_) => {
            return Ok(Outcome::Failed {
                cause: "chemin local non Unicode".to_owned(),
            });
        }
    };
    Ok(Outcome::Verified { local_path, sha256 })
}

/// Collecte arrêtée : les artefacts encore `listed` ou `downloading` du
/// run passent `failed` (aucun ne reste « en cours »). L'erreur d'arrêt
/// reste l'erreur rendue ; un échec de la base ici est journalisé en
/// `ERROR`, artefact par artefact.
async fn fail_unfinished(repo: &dyn ArtifactRepo, run: &RunId) {
    let rows = match repo.list_by_run(run).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!(op = "artifact_collect", run_id = run.as_str(), error = %e, "artefacts en cours non relus après l'arrêt de la collecte");
            return;
        }
    };
    for row in rows
        .iter()
        .filter(|a| matches!(a.state, ArtifactState::Listed | ArtifactState::Downloading))
    {
        let failed = ArtifactUpdate {
            state: ArtifactState::Failed,
            local_path: None,
            sha256: None,
        };
        if let Err(e) = repo.update(&row.id, failed).await {
            tracing::error!(op = "artifact_collect", run_id = run.as_str(), artifact_id = row.id.as_str(), error = %e, "artefact laissé en cours après l'arrêt de la collecte");
        }
    }
}

/// Bilan de [`recover_interrupted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Recovery {
    /// Artefacts restés `downloading`, passés `failed`.
    pub failed_artifacts: usize,
    /// Artefacts restés `downloading` dont la copie publiée (nom final,
    /// taille et SHA-256 du manifeste) a été adoptée : `verified`.
    pub adopted_artifacts: usize,
    /// Fichiers `.part` de l'application retirés.
    pub removed_parts: usize,
}

/// Retire, sous `run_dir` (profondeur ≤ [`MAX_DEPTH`], liens jamais
/// suivis ni retirés), les fichiers dont le nom figure dans `names`.
async fn remove_app_parts(run_dir: &Path, names: &BTreeSet<String>) -> Result<usize, CollectError> {
    let io_err = |e: io::Error| CollectError::LocalIo(format!("reprise : {}", e.kind()));
    let mut removed = 0usize;
    let mut stack = vec![(run_dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let mut entries = match tokio::fs::read_dir(&dir).await {
            Ok(e) => e,
            // Dossier du run (ou de sortie) absent : rien à reprendre.
            Err(e) if e.kind() == io::ErrorKind::NotFound && depth == 0 => return Ok(0),
            Err(e) => return Err(io_err(e)),
        };
        while let Some(entry) = entries.next_entry().await.map_err(io_err)? {
            let kind = entry.file_type().await.map_err(io_err)?;
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
                continue;
            }
            let ours = kind.is_file()
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| names.contains(n));
            if !ours {
                continue;
            }
            match tokio::fs::remove_file(entry.path()).await {
                Ok(()) => removed += 1,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_err(e)),
            }
        }
    }
    Ok(removed)
}

/// Copie publiée d'un artefact `downloading` après un arrêt brutal entre
/// le lien dur et la mise à jour en base : premier nom (`planned`, puis
/// suffixes) qui existe avec la taille et le SHA-256 du manifeste, et
/// qu'aucun autre artefact du run n'occupe. Les noms sont essayés dans
/// l'ordre de [`publish`] jusqu'au premier nom libre.
async fn published_copy(
    local_run_dir: &Path,
    row: &Artifact,
    taken: &BTreeSet<String>,
) -> io::Result<Option<PathBuf>> {
    let Some(expected) = row.remote_sha256.as_deref() else {
        return Ok(None);
    };
    let Ok(path) = artifact_path::confine(&row.remote_path) else {
        return Ok(None);
    };
    let planned = PlannedName { path, suffix: 0 };
    let mut dir = local_run_dir.to_path_buf();
    for d in planned_dirs(&planned) {
        dir.push(d);
    }
    for n in 0..SUFFIX_ATTEMPTS {
        let Ok(candidate) = planned.path.with_suffix(n) else {
            return Ok(None);
        };
        let Some(name) = candidate.components().last() else {
            return Ok(None);
        };
        let path = dir.join(name);
        match tokio::fs::symlink_metadata(&path).await {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(m) if !m.is_file() => continue,
            Ok(_) => {}
        }
        let key = path.to_string_lossy().to_lowercase();
        if taken.contains(&key) {
            continue;
        }
        if local_copy_matches(&path, row.size_bytes, expected).await? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Reprise d'une collecte interrompue (application arrêtée, tâche
/// abandonnée ; revues du lot C, ENF-RES-005) : retire les fichiers
/// temporaires de l'application sous `<sortie>/<run_id>/` (seulement
/// `.<artifact_id>.part` des artefacts du run et `.<run_id>.part` du
/// journal : le confinement refuse ces noms pour un artefact, aucun
/// fichier de l'utilisateur ne les porte). Puis, pour chaque artefact resté
/// `downloading` : une copie déjà publiée sous son nom final (taille et
/// SHA-256 du manifeste, arrêt entre le lien dur et la base) est
/// **adoptée** (marque reposée, `verified`) ; sinon l'artefact passe
/// `failed` et tout fichier au nom final reste intact (fichier de
/// l'utilisateur possible). Appelée au démarrage de l'application pour
/// chaque run `collecting`, et au début de chaque [`collect`]. Prend le
/// verrou du run.
///
/// # Errors
/// [`CollectError::RunBusy`] (une opération du run est en cours) ;
/// [`CollectError::LocalIo`] (lecture ou retrait impossible) ; base.
pub async fn recover_interrupted(
    repo: &dyn ArtifactRepo,
    volume: &dyn OutputVolume,
    target: &CollectTarget,
) -> Result<Recovery, CollectError> {
    let _lock = RunLock::acquire(&target.run_id)?;
    recover_locked(repo, volume, target).await
}

async fn recover_locked(
    repo: &dyn ArtifactRepo,
    volume: &dyn OutputVolume,
    target: &CollectTarget,
) -> Result<Recovery, CollectError> {
    let run = &target.run_id;
    let rows = repo.list_by_run(run).await?;
    let mut names: BTreeSet<String> = rows.iter().map(|a| part_name(a.id.as_str())).collect();
    names.insert(part_name(run.as_str()));
    let local_run_dir = target.output_dir.join(run.as_str());
    let removed_parts = remove_app_parts(&local_run_dir, &names).await?;
    let mut taken: BTreeSet<String> = rows
        .iter()
        .filter(|a| a.state == ArtifactState::Verified)
        .filter_map(|a| a.local_path.as_deref().map(str::to_lowercase))
        .collect();
    let mut recovery = Recovery {
        removed_parts,
        ..Recovery::default()
    };
    for row in rows
        .iter()
        .filter(|a| a.state == ArtifactState::Downloading)
    {
        let found = published_copy(&local_run_dir, row, &taken)
            .await
            .map_err(|e| CollectError::LocalIo(format!("reprise : {}", e.kind())))?;
        let adopted = match found {
            Some(path) => match (volume.mark_provenance(&path).await, path.to_str()) {
                (Ok(()), Some(p)) => Some(p.to_owned()),
                (Err(e), _) => {
                    tracing::warn!(op = "artifact_recover", artifact_id = row.id.as_str(), error = %e.kind(), "copie publiée non adoptée : marque impossible à poser");
                    None
                }
                (Ok(()), None) => None,
            },
            None => None,
        };
        let update = match adopted {
            Some(local_path) => {
                taken.insert(local_path.to_lowercase());
                recovery.adopted_artifacts += 1;
                ArtifactUpdate {
                    state: ArtifactState::Verified,
                    local_path: Some(local_path),
                    sha256: row.remote_sha256.clone(),
                }
            }
            None => {
                recovery.failed_artifacts += 1;
                ArtifactUpdate {
                    state: ArtifactState::Failed,
                    local_path: None,
                    sha256: None,
                }
            }
        };
        repo.update(&row.id, update).await?;
    }
    if recovery != Recovery::default() {
        tracing::info!(
            op = "artifact_recover",
            run_id = run.as_str(),
            removed_parts = recovery.removed_parts,
            adopted_artifacts = recovery.adopted_artifacts,
            failed_artifacts = recovery.failed_artifacts,
            "collecte interrompue reprise"
        );
    }
    Ok(recovery)
}

/// Collecte les artefacts d'un run terminé (voir le module). Prend le
/// verrou du run : une autre opération en cours sur ce run →
/// [`CollectError::RunBusy`], rien n'est touché.
///
/// # Errors
/// [`CollectError`] : opération du run déjà en cours, dossier de sortie
/// absent ou disparu, manifeste absent ou invalide, espace libre
/// insuffisant, runtime en erreur pendant la lecture du manifeste ou de
/// `out/`, base. Hors `RunBusy`, les artefacts restés `listed` ou
/// `downloading` passent alors `failed`. La raison d'échec du run se lit
/// dans [`CollectError::failure_reason`].
pub async fn collect(
    session: &dyn RuntimeSession,
    repo: &dyn ArtifactRepo,
    volume: &dyn OutputVolume,
    target: &CollectTarget,
) -> Result<CollectReport, CollectError> {
    let _lock = RunLock::acquire(&target.run_id)?;
    let done = collect_inner(session, repo, volume, target).await;
    if done.is_err() {
        fail_unfinished(repo, &target.run_id).await;
    }
    done
}

async fn collect_inner(
    session: &dyn RuntimeSession,
    repo: &dyn ArtifactRepo,
    volume: &dyn OutputVolume,
    target: &CollectTarget,
) -> Result<CollectReport, CollectError> {
    let run = &target.run_id;
    recover_locked(repo, volume, target).await?;
    let local = prepare_run_dir(target).await?;
    let run_dir = remote_run_dir(run);
    let manifest = read_manifest(session, &run_dir).await?;
    let rows = repo
        .record_listed(
            run,
            manifest
                .iter()
                .map(|e| NewArtifact {
                    remote_path: e.path.clone(),
                    size_bytes: e.size,
                    remote_sha256: Some(e.sha256.clone()),
                })
                .collect(),
        )
        .await?;
    let listing = list_out(session, &run_dir).await?;
    let listed: BTreeSet<&str> = manifest.iter().map(|e| e.path.as_str()).collect();
    let mut unlisted: Vec<String> = listing
        .files
        .keys()
        .filter(|p| !listed.contains(p.as_str()))
        .cloned()
        .collect();
    unlisted.extend(listing.too_deep.iter().cloned());
    if !unlisted.is_empty() {
        tracing::warn!(
            op = "artifact_collect",
            run_id = run.as_str(),
            count = unlisted.len(),
            "fichiers de out/ absents du manifeste : signalés, non téléchargés (EXF-ART-002)"
        );
    }
    let failed = ArtifactUpdate {
        state: ArtifactState::Failed,
        local_path: None,
        sha256: None,
    };
    let mut refused = Vec::new();
    let mut accepted: Vec<(&Artifact, ArtifactPath)> = Vec::new();
    for row in &rows {
        match artifact_path::confine(&row.remote_path) {
            Ok(p) => accepted.push((row, p)),
            Err(reason) => {
                tracing::warn!(
                    op = "artifact_collect",
                    run_id = run.as_str(),
                    artifact_id = row.id.as_str(),
                    reason = %reason,
                    "chemin d'artefact refusé (EXF-ART-003)"
                );
                repo.update(&row.id, failed.clone()).await?;
                refused.push(Refused {
                    artifact_id: row.id.clone(),
                    reason,
                });
            }
        }
    }
    let paths: Vec<ArtifactPath> = accepted.iter().map(|(_, p)| p.clone()).collect();
    let plan = artifact_path::plan_local_names(&paths);
    let mut to_download: Vec<(&Artifact, PlannedName)> = Vec::new();
    for ((row, _), planned) in accepted.iter().zip(plan) {
        // Collecte rejouée (2e revue du lot C) : un artefact `verified`
        // n'est pas retéléchargé si sa copie locale est intacte (présence,
        // taille, SHA-256) ; sinon il l'est (et repasse `failed` si cela
        // échoue) : `all_verified` n'est jamais vrai sur une copie absente
        // ou modifiée.
        if row.state == ArtifactState::Verified && verified_copy_intact(row).await {
            continue;
        }
        let absent = !listing.truncated && !listing.files.contains_key(&row.remote_path);
        match planned {
            Ok(planned) if !absent => to_download.push((row, planned)),
            other => {
                let cause = match other {
                    Err(r) => r.to_string(),
                    Ok(_) => "absent de out/ (EXF-ART-002)".to_owned(),
                };
                tracing::warn!(
                    op = "artifact_collect",
                    run_id = run.as_str(),
                    artifact_id = row.id.as_str(),
                    cause = %cause,
                    "artefact du manifeste non téléchargé"
                );
                repo.update(&row.id, failed.clone()).await?;
            }
        }
    }
    if !to_download.is_empty() {
        let total = to_download
            .iter()
            .fold(0u64, |acc, (row, _)| acc.saturating_add(row.size_bytes));
        check_space(volume, &local.run_dir, total).await?;
    }
    for (row, planned) in &to_download {
        download_one(session, repo, volume, &local, &run_dir, row, planned).await?;
    }
    let report = CollectReport {
        artifacts: repo.list_by_run(run).await?,
        refused,
        unlisted,
        listing_truncated: listing.truncated,
    };
    tracing::info!(
        op = "artifact_collect",
        run_id = run.as_str(),
        artifacts = report.artifacts.len(),
        refused = report.refused.len(),
        unlisted = report.unlisted.len(),
        failure_reason = report
            .failure_reason()
            .map_or("none", FailureReason::as_str),
        "collecte terminée"
    );
    Ok(report)
}

/// « Télécharger de nouveau » un artefact (EXF-ART-005) : nouveau
/// téléchargement vérifié, sous un nom libre (le fichier local existant
/// n'est jamais écrasé, EXF-ART-004).
///
/// # Errors
/// [`CollectError::UnknownArtifact`] (artefact d'un autre run), chemin
/// refusé ([`CollectError::ManifestInvalid`]), dossier de sortie absent,
/// base.
pub async fn redownload(
    session: &dyn RuntimeSession,
    repo: &dyn ArtifactRepo,
    volume: &dyn OutputVolume,
    target: &CollectTarget,
    artifact: &ArtifactId,
) -> Result<Artifact, CollectError> {
    let row = repo.get(artifact).await?;
    if row.run_id != target.run_id {
        return Err(CollectError::UnknownArtifact);
    }
    let _lock = RunLock::acquire(&target.run_id)?;
    let path = artifact_path::confine(&row.remote_path)
        .map_err(|r| CollectError::ManifestInvalid(format!("chemin refusé : {r}")))?;
    let local = prepare_run_dir(target).await?;
    let planned = PlannedName { path, suffix: 0 };
    let done = download_one(
        session,
        repo,
        volume,
        &local,
        &remote_run_dir(&target.run_id),
        &row,
        &planned,
    )
    .await;
    if done.is_err() {
        fail_unfinished(repo, &target.run_id).await;
    }
    done
}

/// Télécharge `output.log` complet (EXF-ART-006) : exactement
/// `bytes_seen` octets (`run.output_bytes_seen`), dans `<sortie>/<run_id>/`
/// sous un nom libre (`output.log`, `output (1).log`…), marque de
/// provenance posée. Espace libre contrôlé avant (ENF-RES-005) ; `.part`
/// exclusif `.<run_id>.part`, publié par lien dur comme un artefact. Rend
/// le chemin écrit.
///
/// # Errors
/// [`CollectError::LogShorter`] si le journal distant est plus court ;
/// [`CollectError::InsufficientSpace`] ; plage plus longue que demandée →
/// `Gateway(ContractViolation)` ; dossier de sortie absent ; runtime ;
/// écriture locale.
pub async fn download_output_log(
    session: &dyn RuntimeSession,
    volume: &dyn OutputVolume,
    target: &CollectTarget,
    bytes_seen: u64,
) -> Result<PathBuf, CollectError> {
    let _lock = RunLock::acquire(&target.run_id)?;
    let local = prepare_run_dir(target).await?;
    let path = artifact_path::confine("output.log")
        .map_err(|r| CollectError::LocalIo(format!("nom du journal : {r}")))?;
    check_space(volume, &local.run_dir, bytes_seen).await?;
    // L'identifiant du run nomme le `.part` (un seul journal par run).
    let mut guard = match open_part(&local.run_dir, target.run_id.as_str()).await {
        Ok(g) => g,
        Err(e) => return Err(CollectError::LocalIo(classify_local(&local, &e).await?)),
    };
    let part_path = guard.path.clone();
    let file = guard
        .file()
        .map_err(|e| CollectError::LocalIo(e.kind().to_string()))?;
    let mut sink = HashingSink {
        file,
        hasher: Sha256::new(),
        written: 0,
        io_error: None,
    };
    let remote = child(&remote_run_dir(&target.run_id), "output.log");
    let mut offset = 0u64;
    let fetched: Result<(), CollectError> = async {
        while offset < bytes_seen {
            let len = (bytes_seen - offset).min(TRANSFER_CHUNK_BYTES);
            let n = session
                .download_range(&remote, offset, len, &mut sink)
                .await?;
            if n > len {
                return Err(GatewayError::ContractViolation {
                    detail: format!("plage de {n} octets pour {len} demandés"),
                }
                .into());
            }
            if n == 0 {
                break;
            }
            offset += n;
        }
        sink.file
            .flush()
            .await
            .map_err(|e| CollectError::LocalIo(e.kind().to_string()))?;
        sink.file
            .sync_all()
            .await
            .map_err(|e| CollectError::LocalIo(e.kind().to_string()))
    }
    .await;
    drop(sink);
    // Le `.part` reste ouvert jusqu'à la publication, puis est fermé
    // (écritures en vol attendues) et retiré.
    let published: Result<PathBuf, CollectError> = async {
        if let Err(e) = fetched {
            output_dir_state(&local.output_dir).await?;
            return Err(e);
        }
        if offset != bytes_seen {
            return Err(CollectError::LogShorter {
                expected: bytes_seen,
                got: offset,
            });
        }
        if let Err(e) = volume.mark_provenance(&part_path).await {
            return Err(CollectError::LocalIo(classify_local(&local, &e).await?));
        }
        let planned = PlannedName { path, suffix: 0 };
        match publish(&local.run_dir, &planned, &part_path).await {
            Ok(p) => Ok(p),
            Err(ReserveError::Io(e)) => {
                Err(CollectError::LocalIo(classify_local(&local, &e).await?))
            }
            Err(ReserveError::Name(r)) => Err(CollectError::LocalIo(r.to_string())),
            Err(ReserveError::Exhausted) => {
                Err(CollectError::LocalIo("aucun nom libre".to_owned()))
            }
        }
    }
    .await;
    guard.close().await;
    drop(guard);
    let final_path = published?;
    match tokio::fs::metadata(&final_path).await {
        Ok(m) if m.len() == bytes_seen => {}
        other => {
            if let Err(e) = tokio::fs::remove_file(&final_path).await
                && e.kind() != io::ErrorKind::NotFound
            {
                tracing::error!(op = "output_log_download", run_id = target.run_id.as_str(), error = %e.kind(), "journal publié incohérent non retiré");
            }
            return Err(CollectError::LocalIo(match other {
                Ok(m) => format!(
                    "journal publié de {} octets, {bytes_seen} attendus",
                    m.len()
                ),
                Err(e) => format!("journal publié illisible : {}", e.kind()),
            }));
        }
    }
    tracing::info!(
        op = "output_log_download",
        run_id = target.run_id.as_str(),
        size_bytes = bytes_seen,
        "journal complet téléchargé (EXF-ART-006)"
    );
    Ok(final_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exf_art_001_manifest_is_strictly_validated() {
        let sha = "a".repeat(64);
        let ok = format!(r#"[{{"path":"a.stl","size":3,"sha256":"{sha}"}}]"#);
        assert_eq!(parse_manifest(ok.as_bytes()).unwrap().len(), 1);
        for bad in [
            "pas du json".to_owned(),
            "{}".to_owned(),
            format!(r#"[{{"path":"a","size":3,"sha256":"{sha}","x":1}}]"#),
            format!(r#"[{{"path":"a","size":-1,"sha256":"{sha}"}}]"#),
            r#"[{"path":"a","size":3,"sha256":"ABC"}]"#.to_owned(),
            format!(r#"[{{"path":"a","size":3,"sha256":"{}"}}]"#, "A".repeat(64)),
            format!(r#"[{{"path":"","size":3,"sha256":"{sha}"}}]"#),
            format!(
                r#"[{{"path":"a","size":3,"sha256":"{sha}"}},{{"path":"a","size":3,"sha256":"{sha}"}}]"#
            ),
        ] {
            assert!(
                matches!(
                    parse_manifest(bad.as_bytes()),
                    Err(CollectError::ManifestInvalid(_))
                ),
                "{bad}"
            );
        }
        let many: Vec<String> = (0..=MANIFEST_MAX_ENTRIES)
            .map(|i| format!(r#"{{"path":"f{i}","size":0,"sha256":"{sha}"}}"#))
            .collect();
        let many = format!("[{}]", many.join(","));
        assert!(matches!(
            parse_manifest(many.as_bytes()),
            Err(CollectError::ManifestInvalid(_))
        ));
    }

    /// Revue du lot C : une taille au-delà de l'entier SQLite (2^63 - 1)
    /// rend le manifeste invalide (`artifact_corrupt`), jamais une erreur de
    /// base ; la borne elle-même est admise.
    #[test]
    fn partial_art_001_manifest_size_beyond_i64_is_refused() {
        let sha = "a".repeat(64);
        let entry = |size: u64| format!(r#"[{{"path":"a","size":{size},"sha256":"{sha}"}}]"#);
        let max = i64::MAX.unsigned_abs();
        assert_eq!(parse_manifest(entry(max).as_bytes()).unwrap()[0].size, max);
        for size in [max + 1, u64::MAX] {
            assert!(
                matches!(
                    parse_manifest(entry(size).as_bytes()),
                    Err(CollectError::ManifestInvalid(_))
                ),
                "{size}"
            );
        }
    }

    /// Revue du lot C : le motif d'un manifeste refusé ne recopie jamais une
    /// chaîne distante (nom de champ, valeur) : position, type d'erreur et
    /// longueur seulement, car il part dans les journaux `ERROR`.
    #[test]
    fn partial_art_001_manifest_error_never_copies_remote_strings() {
        let sha = "a".repeat(64);
        for bad in [
            format!(r#"[{{"path":"a","size":3,"sha256":"{sha}","SECRETFIELD":1}}]"#),
            r#"[{"path":"a","size":"SECRETVALUE","sha256":"x"}]"#.to_owned(),
            r#"[{"path":"a","size":3,"sha256":SECRETTOKEN}]"#.to_owned(),
            r#"{"SECRETKEY":1}"#.to_owned(),
        ] {
            let Err(CollectError::ManifestInvalid(why)) = parse_manifest(bad.as_bytes()) else {
                panic!("manifeste accepté : {bad}");
            };
            assert!(!why.contains("SECRET"), "{why}");
            assert!(why.contains(&bad.len().to_string()), "{why}");
        }
    }

    /// M3 de la revue du lot C : un `.part` existant (reste d'un essai, ou
    /// fichier d'un tiers) est refusé, jamais tronqué ni réutilisé.
    #[tokio::test]
    async fn partial_art_004_existing_part_is_refused_never_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join(".k.part");
        tokio::fs::write(&existing, b"verifie").await.unwrap();
        let Err(err) = open_part(dir.path(), "k").await else {
            panic!("un .part existant a été ouvert");
        };
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(tokio::fs::read(&existing).await.unwrap(), b"verifie");
        let guard = open_part(dir.path(), "j").await.unwrap();
        assert_eq!(guard.path, dir.path().join(".j.part"));
        drop(guard);
        assert!(!dir.path().join(".j.part").exists(), "retiré par la garde");
    }

    /// 2e revue du lot C : sous Windows, le `.part` ouvert ne peut être ni
    /// supprimé ni renommé par un tiers (pas de `FILE_SHARE_DELETE`) ; la
    /// garde le ferme puis le retire.
    #[cfg(windows)]
    #[tokio::test]
    async fn partial_res_005_open_part_cannot_be_deleted_by_others() {
        let dir = tempfile::tempdir().unwrap();
        let guard = open_part(dir.path(), "k").await.unwrap();
        let path = guard.path.clone();
        assert!(
            std::fs::remove_file(&path).is_err(),
            "supprimé pendant l'écriture"
        );
        assert!(std::fs::rename(&path, dir.path().join("autre")).is_err());
        drop(guard);
        assert!(!path.exists());
    }

    #[test]
    fn collect_error_maps_to_the_collecting_arc_reasons() {
        use collabview_core::state::RunState;
        // Revue du lot C : toute erreur donne un verdict admis sur l'arc
        // `collecting → failed` ; aucun run ne reste `collecting`.
        for e in [
            CollectError::OutputDirMissing,
            CollectError::OutputDirUnusable(String::new()),
            CollectError::ManifestMissing,
            CollectError::UnknownArtifact,
            CollectError::LogShorter {
                expected: 2,
                got: 1,
            },
            CollectError::LocalIo(String::new()),
            CollectError::InsufficientSpace {
                needed: 2,
                available: 1,
            },
            CollectError::RunBusy,
            CollectError::Gateway(GatewayError::Timeout),
            CollectError::Store(StoreError::Busy),
        ] {
            assert_eq!(e.failure_reason(), FailureReason::DownloadError, "{e:?}");
        }
        let corrupt = CollectError::ManifestInvalid(String::new()).failure_reason();
        assert_eq!(corrupt, FailureReason::ArtifactCorrupt);
        for r in [FailureReason::DownloadError, FailureReason::ArtifactCorrupt] {
            assert!(r.admitted_from(RunState::Collecting), "{r:?}");
        }
    }
}
