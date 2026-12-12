//! Collecte des artefacts d'un run (07 §5 ; jalon 5, lot C) : lecture de
//! `manifest.json`, confinement des chemins, téléchargement vérifié, écriture
//! atomique, marque de provenance.
//!
//! Déroulé de [`collect`] :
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
//! 5. chaque artefact est téléchargé par plages de 8 Mio dans un fichier
//!    `.<artifact_id>.part` du même dossier, empreinte calculée au fil de
//!    l'eau ; taille et SHA-256 comparés au manifeste (EXF-DAT-004) : écart →
//!    `corrupt`, fichier retiré ; concordance → marque de provenance posée
//!    sur le `.part` (EXF-ART-007), puis renommage vers le nom final
//!    **réservé** auparavant par création exclusive : un fichier local
//!    existant n'est jamais écrasé, le nom reçoit un suffixe `(n)`
//!    (EXF-ART-004) ;
//! 6. si le dossier de sortie disparaît pendant la collecte, l'erreur locale
//!    est reclassée en [`CollectError::OutputDirMissing`] et la collecte
//!    s'arrête (les artefacts restants gardent leur état).
//!
//! Le verdict du run se lit dans [`CollectReport::failure_reason`] : un
//! artefact `corrupt` → `artifact_corrupt`, sinon un `failed` →
//! `download_error`, sinon aucun. Les octets ne passent jamais par la base
//! (EXF-DAT-022) : seuls chemin, taille et empreintes y sont écrits.
//!
//! Journaux : identifiants du run et de l'artefact, tailles, empreintes
//! tronquées ; chemins distants et locaux en `DEBUG` seulement (noms de
//! fichiers de l'utilisateur, ENF-PRIV-005).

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
    /// Erreur du runtime pendant la lecture du manifeste ou de `out/`.
    #[error("runtime : {0}")]
    Gateway(#[from] GatewayError),
    /// Erreur de la base.
    #[error("base : {0}")]
    Store(#[from] StoreError),
}

impl CollectError {
    /// Raison d'échec du run qui en découle (03 §3.3, arc `collecting →
    /// failed`) ; `None` pour une erreur de la base, que l'appelant traite
    /// (le run reste `collecting`, rien n'est supposé).
    #[must_use]
    pub fn failure_reason(&self) -> Option<FailureReason> {
        match self {
            Self::ManifestInvalid(_) => Some(FailureReason::ArtifactCorrupt),
            Self::OutputDirMissing
            | Self::OutputDirUnusable(_)
            | Self::ManifestMissing
            | Self::UnknownArtifact
            | Self::LogShorter { .. }
            | Self::LocalIo(_)
            | Self::Gateway(_) => Some(FailureReason::DownloadError),
            Self::Store(_) => None,
        }
    }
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

fn parse_manifest(data: &[u8]) -> Result<Vec<ManifestEntry>, CollectError> {
    let entries: Vec<ManifestEntry> = serde_json::from_slice(data)
        .map_err(|e| CollectError::ManifestInvalid(format!("JSON : {e}")))?;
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

/// Nom final réservé (fichier vide créé de façon exclusive) et fichier
/// `.part` ouvert à côté.
struct Reserved {
    final_path: PathBuf,
    part_path: PathBuf,
    part: tokio::fs::File,
}

#[derive(Debug)]
enum ReserveError {
    Io(io::Error),
    Name(PathRefusal),
    Exhausted,
}

async fn reserve(
    local: &LocalRun,
    planned: &PlannedName,
    part_key: &str,
) -> Result<Reserved, ReserveError> {
    let comps = planned.path.components();
    let dirs = comps.get(..comps.len().saturating_sub(1)).unwrap_or(&[]);
    let dir = ensure_dirs(local, dirs).await.map_err(ReserveError::Io)?;
    let mut n = planned.suffix;
    let end = planned.suffix.saturating_add(SUFFIX_ATTEMPTS);
    let final_path = loop {
        if n >= end {
            return Err(ReserveError::Exhausted);
        }
        let candidate = planned.path.with_suffix(n).map_err(ReserveError::Name)?;
        let name = candidate
            .components()
            .last()
            .ok_or(ReserveError::Name(PathRefusal::Empty))?;
        let path = dir.join(name);
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(f) => {
                drop(f);
                break path;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(ReserveError::Io(e)),
        }
    };
    // `.part` propre à l'artefact : nom court (pas de dépassement des 255
    // unités), que seule l'application crée ; un reste d'un essai
    // précédent du même artefact est réécrit.
    let part_path = dir.join(format!(".{part_key}.part"));
    match tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&part_path)
        .await
    {
        Ok(part) => Ok(Reserved {
            final_path,
            part_path,
            part,
        }),
        Err(e) => {
            release(&final_path).await;
            Err(ReserveError::Io(e))
        }
    }
}

/// Retire un fichier de l'application (réservation vide, `.part`) ; un
/// échec est journalisé (`WARN`), jamais avalé en silence.
async fn release(path: &Path) {
    if let Err(e) = tokio::fs::remove_file(path).await
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(
            op = "artifact_collect",
            error = %e.kind(),
            "fichier temporaire d'artefact non retiré"
        );
        tracing::debug!(op = "artifact_collect", path = %path.display(), "fichier temporaire non retiré");
    }
}

/// Fichier `.part` qui calcule l'empreinte au fil de l'écriture.
struct HashingSink {
    file: tokio::fs::File,
    hasher: Sha256,
    written: u64,
    io_error: Option<io::Error>,
}

#[async_trait]
impl DownloadSink for HashingSink {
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
    sink: &mut HashingSink,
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
    let outcome = match reserve(local, planned, id.as_str()).await {
        Err(ReserveError::Io(e)) => Outcome::Failed {
            cause: format!(
                "réservation du nom local : {}",
                classify_local(local, &e).await?
            ),
        },
        Err(ReserveError::Name(r)) => Outcome::Failed {
            cause: format!("nom local : {r}"),
        },
        Err(ReserveError::Exhausted) => Outcome::Failed {
            cause: format!("aucun nom libre après {SUFFIX_ATTEMPTS} suffixes"),
        },
        Ok(r) => transfer(session, local, run_dir, row, r, &expected).await?,
    };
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

/// Transfert vers le `.part`, contrôle, marque, renommage. Sur toute issue
/// autre que `Verified`, le `.part` et la réservation sont retirés.
async fn transfer(
    session: &dyn RuntimeSession,
    local: &LocalRun,
    run_dir: &RemotePath,
    row: &Artifact,
    r: Reserved,
    expected: &str,
) -> Result<Outcome, CollectError> {
    let final_path = r.final_path.clone();
    let part_path = r.part_path.clone();
    let out = transfer_inner(session, local, run_dir, row, r, expected).await;
    if !matches!(out, Ok(Outcome::Verified { .. })) {
        release(&part_path).await;
        release(&final_path).await;
    }
    out
}

async fn transfer_inner(
    session: &dyn RuntimeSession,
    local: &LocalRun,
    run_dir: &RemotePath,
    row: &Artifact,
    r: Reserved,
    expected: &str,
) -> Result<Outcome, CollectError> {
    let Reserved {
        final_path,
        part_path,
        part,
    } = r;
    let mut sink = HashingSink {
        file: part,
        hasher: Sha256::new(),
        written: 0,
        io_error: None,
    };
    let remote = child(&child(run_dir, "out"), &row.remote_path);
    let fetched = fetch(session, &remote, row.size_bytes, &mut sink).await;
    let flushed = match &fetched {
        Ok(_) => match sink.file.flush().await {
            Ok(()) => sink.file.sync_all().await,
            Err(e) => Err(e),
        },
        Err(_) => Ok(()),
    };
    let HashingSink {
        file,
        hasher,
        io_error,
        ..
    } = sink;
    drop(file);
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
                cause: format!("runtime : {e}"),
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
    if let Err(e) = apply_provenance_mark(&part_path).await {
        return Ok(Outcome::Failed {
            cause: format!(
                "marque de provenance (EXF-ART-007) : {}",
                classify_local(local, &e).await?
            ),
        });
    }
    let Some(local_path) = final_path.to_str().map(str::to_owned) else {
        return Ok(Outcome::Failed {
            cause: "chemin local non Unicode".to_owned(),
        });
    };
    // Remplace la réservation vide (propre à l'application) par le fichier
    // vérifié ; le flux de provenance suit le fichier.
    if let Err(e) = tokio::fs::rename(&part_path, &final_path).await {
        return Ok(Outcome::Failed {
            cause: format!("renommage : {}", classify_local(local, &e).await?),
        });
    }
    tracing::debug!(op = "artifact_collect", artifact_id = row.id.as_str(), path = %local_path, "artefact écrit");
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

/// Collecte les artefacts d'un run terminé (voir le module).
///
/// # Errors
/// [`CollectError`] : dossier de sortie absent ou disparu, manifeste
/// absent ou invalide, runtime en erreur pendant la lecture du manifeste
/// ou de `out/`, base. La raison d'échec du run se lit dans
/// [`CollectError::failure_reason`].
pub async fn collect(
    session: &dyn RuntimeSession,
    repo: &dyn ArtifactRepo,
    target: &CollectTarget,
) -> Result<CollectReport, CollectError> {
    let run = &target.run_id;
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
                repo.update(
                    &row.id,
                    ArtifactUpdate {
                        state: ArtifactState::Failed,
                        local_path: None,
                        sha256: None,
                    },
                )
                .await?;
                refused.push(Refused {
                    artifact_id: row.id.clone(),
                    reason,
                });
            }
        }
    }
    let paths: Vec<ArtifactPath> = accepted.iter().map(|(_, p)| p.clone()).collect();
    let plan = artifact_path::plan_local_names(&paths);
    for ((row, _), planned) in accepted.iter().zip(plan) {
        let absent = !listing.truncated && !listing.files.contains_key(&row.remote_path);
        match planned {
            Ok(planned) if !absent => {
                if let Err(abort) =
                    download_one(session, repo, &local, &run_dir, row, &planned).await
                {
                    fail_unfinished(repo, run).await;
                    return Err(abort);
                }
            }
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
                repo.update(
                    &row.id,
                    ArtifactUpdate {
                        state: ArtifactState::Failed,
                        local_path: None,
                        sha256: None,
                    },
                )
                .await?;
            }
        }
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
    target: &CollectTarget,
    artifact: &ArtifactId,
) -> Result<Artifact, CollectError> {
    let row = repo.get(artifact).await?;
    if row.run_id != target.run_id {
        return Err(CollectError::UnknownArtifact);
    }
    let path = artifact_path::confine(&row.remote_path)
        .map_err(|r| CollectError::ManifestInvalid(format!("chemin refusé : {r}")))?;
    let local = prepare_run_dir(target).await?;
    let planned = PlannedName { path, suffix: 0 };
    let done = download_one(
        session,
        repo,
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
/// provenance posée. Rend le chemin écrit.
///
/// # Errors
/// [`CollectError::LogShorter`] si le journal distant est plus court ;
/// dossier de sortie absent ; runtime ; écriture locale.
pub async fn download_output_log(
    session: &dyn RuntimeSession,
    target: &CollectTarget,
    bytes_seen: u64,
) -> Result<PathBuf, CollectError> {
    let local = prepare_run_dir(target).await?;
    let path = artifact_path::confine("output.log")
        .map_err(|r| CollectError::LocalIo(format!("nom du journal : {r}")))?;
    // L'identifiant du run nomme le `.part` (un seul journal par run).
    let r = match reserve(
        &local,
        &PlannedName { path, suffix: 0 },
        target.run_id.as_str(),
    )
    .await
    {
        Ok(r) => r,
        Err(ReserveError::Io(e)) => {
            return Err(CollectError::LocalIo(classify_local(&local, &e).await?));
        }
        Err(ReserveError::Name(r)) => return Err(CollectError::LocalIo(r.to_string())),
        Err(ReserveError::Exhausted) => {
            return Err(CollectError::LocalIo("aucun nom libre".to_owned()));
        }
    };
    let mut sink = HashingSink {
        file: r.part,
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
            if n == 0 || n > len {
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
    let cleanup = || async {
        release(&r.part_path).await;
        release(&r.final_path).await;
    };
    if let Err(e) = fetched {
        cleanup().await;
        output_dir_state(&local.output_dir).await?;
        return Err(e);
    }
    if offset != bytes_seen {
        cleanup().await;
        return Err(CollectError::LogShorter {
            expected: bytes_seen,
            got: offset,
        });
    }
    if let Err(e) = apply_provenance_mark(&r.part_path).await {
        cleanup().await;
        return Err(CollectError::LocalIo(classify_local(&local, &e).await?));
    }
    if let Err(e) = tokio::fs::rename(&r.part_path, &r.final_path).await {
        cleanup().await;
        return Err(CollectError::LocalIo(classify_local(&local, &e).await?));
    }
    tracing::info!(
        op = "output_log_download",
        run_id = target.run_id.as_str(),
        size_bytes = bytes_seen,
        "journal complet téléchargé (EXF-ART-006)"
    );
    Ok(r.final_path)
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

    #[test]
    fn collect_error_maps_to_the_collecting_arc_reasons() {
        use collabview_core::state::RunState;
        for e in [
            CollectError::OutputDirMissing,
            CollectError::ManifestMissing,
            CollectError::ManifestInvalid(String::new()),
            CollectError::Gateway(GatewayError::Timeout),
        ] {
            let r = e.failure_reason().unwrap();
            assert!(r.admitted_from(RunState::Collecting), "{e:?}");
        }
        assert_eq!(CollectError::Store(StoreError::Busy).failure_reason(), None);
    }
}
