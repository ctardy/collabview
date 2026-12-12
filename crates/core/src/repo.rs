//! Dépôts (ports de stockage) et entités persistées (03 §1 et §4, jalon 4).
//!
//! 02 §2 ne donne que les noms des dépôts (`ProjectRepo`, `PromptRepo`,
//! `RunRepo`, `RuntimeRepo`, `UsageRepo`, `GuardEventRepo`, « voir 03 ») et
//! 03 ne donne que le schéma : les signatures ci-dessous sont **ajoutées au
//! jalon 4** (zone d'ombre signalée), au plus près du schéma 03 §4 et des
//! critères d'acceptation du jalon 4. `RuntimeRepo` (cycle complet),
//! `GuardEventRepo` et `AppStateRepo` sont ajoutés au branchement du
//! pilotage (jalons 3 et 4). L'erreur commune est [`StoreError`] (02 §4 :
//! un type d'erreur par crate, défini ici parce que les ports la portent).

use async_trait::async_trait;

use crate::clock::UtcDateTime;
use crate::error::ErrorKind;
use crate::guard::GuardEvent;
use crate::ids::RuntimeId;
use crate::state::RunState;

/// Ligne `runtime_session` (03 §4) : l'entité du domaine elle-même, un
/// seul type pour le pilotage et le dépôt (décision du jalon 4).
pub use crate::runtime::RuntimeRecord;

/// Erreurs des dépôts et de la base (02 §4 : `StoreError`).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StoreError {
    /// Entrée refusée avant la base (`INVALID_INPUT`, EXF-PRJ-001, EXF-IPC-004).
    #[error("entrée invalide ({field}) : {reason}")]
    InvalidInput {
        /// Champ refusé.
        field: &'static str,
        /// Règle enfreinte.
        reason: String,
    },
    /// Nom de projet déjà utilisé (`PROJECT_NAME_TAKEN`, EXF-PRJ-001).
    #[error("nom de projet déjà utilisé : {name:?}")]
    ProjectNameTaken {
        /// Nom refusé.
        name: String,
    },
    /// Titre de prompt déjà utilisé dans le projet (`PROMPT_TITLE_TAKEN`,
    /// décision du 2026-12-12).
    #[error("titre de prompt déjà utilisé dans le projet : {title:?}")]
    PromptTitleTaken {
        /// Titre refusé.
        title: String,
    },
    /// Ligne absente.
    #[error("{entity} introuvable : {id}")]
    NotFound {
        /// Entité (`project`, `prompt`, `run`…).
        entity: &'static str,
        /// Identifiant demandé.
        id: String,
    },
    /// Refus d'une contrainte de la base (clé étrangère, unicité hors nom de
    /// projet, version de prompt figée : EXF-DAT-002, EXF-DAT-003).
    #[error("refusé par une contrainte de la base : {detail}")]
    Constraint {
        /// Message de SQLite.
        detail: String,
    },
    /// Base plus récente que l'application (`DB_TOO_NEW`, EXF-DAT-012,
    /// EXF-DAT-027) ; aucune écriture n'a été faite.
    #[error(
        "base {file} en version {found}, plus récente que la version connue {supported} : \
         installez une version plus récente de l'application"
    )]
    TooNew {
        /// Nom du fichier (`collabview.sqlite3`, `outputs.sqlite3`).
        file: &'static str,
        /// `user_version` lue.
        found: i64,
        /// Dernière version connue de l'application.
        supported: i64,
    },
    /// Base corrompue (`SQLITE_CORRUPT`, `SQLITE_NOTADB` ou `quick_check`
    /// en échec, ENF-RES-006). Jamais de recréation silencieuse.
    #[error("base {file} corrompue : {detail}")]
    Corrupt {
        /// Nom du fichier.
        file: &'static str,
        /// Détail de SQLite.
        detail: String,
    },
    /// Base verrouillée par un autre processus au-delà de `busy_timeout`
    /// (5 s, 03 §4).
    #[error("base verrouillée par un autre processus (attente de 5 s dépassée)")]
    Locked,
    /// Base en lecture seule (ENF-RES-005) : ouverte en mode lecture seule
    /// explicite (`OpenReport` le signale côté `collabview-store`), ou
    /// `SQLITE_READONLY` à l'écriture. Aucune écriture n'a été faite.
    #[error("base {file} en lecture seule : écriture refusée")]
    ReadOnly {
        /// Nom du fichier.
        file: &'static str,
    },
    /// Disque plein (`SQLITE_FULL`, ENF-RES-005).
    #[error("disque plein : écriture de la base impossible")]
    DiskFull,
    /// File de commandes du thread SQLite pleine (ENF-CNC-004).
    #[error("file de commandes de la base pleine")]
    Busy,
    /// Thread SQLite arrêté (fermeture ou panique).
    #[error("service de base arrêté")]
    Closed,
    /// Erreur d'entrée-sortie hors SQLite (dossier, sauvegarde, renommage).
    #[error("erreur d'entrée-sortie ({context}) : {detail}")]
    Io {
        /// Opération en cours.
        context: &'static str,
        /// Message du système.
        detail: String,
    },
    /// Valeur lue en base hors du domaine (invariant cassé).
    #[error("valeur invalide en base ({field}) : {value:?}")]
    InvalidStoredValue {
        /// Colonne.
        field: &'static str,
        /// Valeur lue.
        value: String,
    },
    /// Autre erreur SQLite.
    #[error("erreur SQLite ({code}) : {detail}")]
    Sqlite {
        /// Code étendu de SQLite.
        code: i32,
        /// Message.
        detail: String,
    },
}

impl StoreError {
    /// Classement (02 §4).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Locked | Self::Busy => ErrorKind::Retryable,
            Self::InvalidInput { .. }
            | Self::ProjectNameTaken { .. }
            | Self::PromptTitleTaken { .. }
            | Self::NotFound { .. }
            | Self::Constraint { .. }
            | Self::TooNew { .. }
            | Self::Corrupt { .. }
            | Self::ReadOnly { .. }
            | Self::DiskFull => ErrorKind::UserAction,
            Self::Closed
            | Self::Io { .. }
            | Self::InvalidStoredValue { .. }
            | Self::Sqlite { .. } => ErrorKind::Fatal,
        }
    }
}

// Pas de méthode `code()` ici : la conversion en code `AppError` se fait à
// la frontière IPC (`collabview-app`, 02 §4), avec le registre `ErrorCode`
// et ses traductions (ENF-ERR-002). Codes fixés par la spécification :
// `InvalidInput` → `INVALID_INPUT`, `ProjectNameTaken` →
// `PROJECT_NAME_TAKEN`, `PromptTitleTaken` → `PROMPT_TITLE_TAKEN`
// (2026-12-12), `TooNew` → `DB_TOO_NEW` ; les autres variantes
// n'ont pas encore de code (à décider avec l'IPC du jalon 4).

/// Identifiant ULID d'une ligne (26 caractères Crockford base32 en
/// minuscules, 03 §4 : `id TEXT PRIMARY KEY -- ULID`).
macro_rules! ulid_id {
    ($(#[$doc:meta])* $name:ident, $entity:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// Valide un identifiant reçu (IPC, base).
            ///
            /// # Errors
            /// [`StoreError::InvalidInput`] si ce n'est pas un ULID en minuscules.
            pub fn parse(value: &str) -> Result<Self, StoreError> {
                if is_lower_ulid(value) {
                    Ok(Self(value.to_owned()))
                } else {
                    Err(StoreError::InvalidInput {
                        field: $entity,
                        reason: format!("identifiant ULID attendu, reçu {value:?}"),
                    })
                }
            }

            /// Valeur textuelle.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

/// `true` si `value` est un ULID de 26 caractères Crockford minuscules.
fn is_lower_ulid(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|b| b"0123456789abcdefghjkmnpqrstvwxyz".contains(&b))
        && value.as_bytes().first().is_some_and(|&b| b <= b'7')
}

ulid_id!(
    /// Identifiant d'un projet.
    ProjectId,
    "project_id"
);
ulid_id!(
    /// Identifiant d'un prompt.
    PromptId,
    "prompt_id"
);
ulid_id!(
    /// Identifiant d'une référence de fichier d'entrée.
    ProjectFileId,
    "project_file_id"
);
ulid_id!(
    /// Identifiant d'un run.
    RunId,
    "run_id"
);
ulid_id!(
    /// Identifiant d'un relevé de solde.
    UsageSampleId,
    "usage_sample_id"
);

/// Limite maximale d'une page (EXF-IPC-004).
pub const PAGE_LIMIT_MAX: u32 = 100;

/// Demande de page par curseur (EXF-IPC-004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest {
    limit: u32,
    after: Option<String>,
}

impl PageRequest {
    /// Page de `limit` éléments (1 à 100) après le curseur opaque `after`.
    ///
    /// # Errors
    /// [`StoreError::InvalidInput`] si `limit` est hors de 1..=100.
    pub fn new(limit: u32, after: Option<String>) -> Result<Self, StoreError> {
        if (1..=PAGE_LIMIT_MAX).contains(&limit) {
            Ok(Self { limit, after })
        } else {
            Err(StoreError::InvalidInput {
                field: "limit",
                reason: format!("entre 1 et {PAGE_LIMIT_MAX}, reçu {limit}"),
            })
        }
    }

    /// Nombre maximal d'éléments.
    #[must_use]
    pub fn limit(&self) -> u32 {
        self.limit
    }

    /// Curseur opaque rendu par la page précédente.
    #[must_use]
    pub fn after(&self) -> Option<&str> {
        self.after.as_deref()
    }
}

/// Page de résultats ; `next` est le curseur de la page suivante, absent
/// sur la dernière.
#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    /// Éléments, dans l'ordre de la liste.
    pub items: Vec<T>,
    /// Curseur opaque de la page suivante.
    pub next: Option<String>,
}

/// Projet (03 §4, table `project`).
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    /// Identifiant.
    pub id: ProjectId,
    /// Nom unique, 1 à 120 caractères (EXF-PRJ-001).
    pub name: String,
    /// Description.
    pub description: String,
    /// Données personnelles (EXF-PRJ-004, 09 §5).
    pub sensitive: bool,
    /// Prompt `code` exécuteur des prompts `text` (07 §2).
    pub executor_prompt_id: Option<PromptId>,
    /// Dossier local des artefacts (EXF-PRJ-003).
    pub output_dir: Option<String>,
    /// Durée maximale d'un run, en minutes.
    pub max_run_minutes: u32,
    /// Valeurs des paramètres du prompt `setup` (JSON, EXF-RUN-002).
    pub setup_params_json: String,
    /// Création (UTC).
    pub created_at: UtcDateTime,
    /// Dernière modification (UTC).
    pub updated_at: UtcDateTime,
    /// Archivage (UTC), absent si actif.
    pub archived_at: Option<UtcDateTime>,
}

/// Création d'un projet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProject {
    /// Nom unique, 1 à 120 caractères.
    pub name: String,
    /// Description.
    pub description: String,
    /// Données personnelles.
    pub sensitive: bool,
    /// Dossier local des artefacts.
    pub output_dir: Option<String>,
}

/// Modification d'un projet : seuls les champs `Some` changent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectPatch {
    /// Renommer.
    pub name: Option<String>,
    /// Décrire.
    pub description: Option<String>,
    /// Marquer ou démarquer `sensitive`.
    pub sensitive: Option<bool>,
    /// Choisir (`Some(Some(_))`) ou retirer (`Some(None)`) le dossier de sortie.
    pub output_dir: Option<Option<String>>,
    /// Désigner ou retirer l'exécuteur.
    pub executor_prompt_id: Option<Option<PromptId>>,
    /// Durée maximale d'un run, en minutes (au moins 1).
    pub max_run_minutes: Option<u32>,
    /// Valeurs des paramètres du prompt `setup` (JSON).
    pub setup_params_json: Option<String>,
}

/// Volumes supprimés avec un projet, affichés par la confirmation
/// (EXF-PRJ-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProjectVolumes {
    /// Prompts.
    pub prompts: u64,
    /// Versions de prompts.
    pub prompt_versions: u64,
    /// Références de fichiers d'entrée.
    pub files: u64,
    /// Runs (leurs sorties sont mises en file de purge, EXF-DAT-028).
    pub runs: u64,
    /// Références d'artefacts (les fichiers ne sont pas supprimés).
    pub artifacts: u64,
}

/// Référence à un fichier local d'entrée (EXF-PRJ-005) : jamais copié.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFile {
    /// Identifiant.
    pub id: ProjectFileId,
    /// Projet.
    pub project_id: ProjectId,
    /// Chemin local (donnée sensible en journal, ENF-PRIV-005).
    pub local_path: String,
    /// Taille en octets.
    pub size_bytes: u64,
    /// SHA-256 en hexadécimal minuscule.
    pub sha256: String,
    /// Ajout (UTC).
    pub added_at: UtcDateTime,
}

/// Ajout d'une référence de fichier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProjectFile {
    /// Chemin local.
    pub local_path: String,
    /// Taille en octets.
    pub size_bytes: u64,
    /// SHA-256 en hexadécimal minuscule (64 caractères).
    pub sha256: String,
}

/// Type d'un prompt (07 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PromptKind {
    /// Programme Python.
    Code,
    /// Texte libre exécuté par l'exécuteur du projet.
    Text,
    /// Préparation du runtime.
    Setup,
}

impl PromptKind {
    /// Valeur stockée (`code`, `text`, `setup`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Text => "text",
            Self::Setup => "setup",
        }
    }
}

/// Prompt (03 §4, table `prompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// Identifiant.
    pub id: PromptId,
    /// Projet.
    pub project_id: ProjectId,
    /// Titre, unique dans le projet.
    pub title: String,
    /// Type.
    pub kind: PromptKind,
    /// Dernière version (≥ 1).
    pub current_version: u32,
    /// Création (UTC).
    pub created_at: UtcDateTime,
    /// Archivage (UTC).
    pub archived_at: Option<UtcDateTime>,
}

/// Version immuable d'un prompt (EXF-DAT-003).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptVersion {
    /// Prompt.
    pub prompt_id: PromptId,
    /// Numéro (≥ 1).
    pub version: u32,
    /// Corps (au plus 1 048 576 caractères, 03 §4).
    pub body: String,
    /// Schéma des paramètres (JSON, 07 §2).
    pub params_schema: String,
    /// Création (UTC).
    pub created_at: UtcDateTime,
}

/// Création d'un prompt (version 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPrompt {
    /// Projet.
    pub project_id: ProjectId,
    /// Titre.
    pub title: String,
    /// Type.
    pub kind: PromptKind,
    /// Corps de la version 1.
    pub body: String,
    /// Schéma des paramètres de la version 1 (JSON).
    pub params_schema: String,
}

/// Run (03 §4, table `run`).
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// Identifiant.
    pub id: RunId,
    /// Projet.
    pub project_id: ProjectId,
    /// Prompt.
    pub prompt_id: PromptId,
    /// Version figée (EXF-DAT-002).
    pub prompt_version: u32,
    /// Runtime.
    pub runtime_id: RuntimeId,
    /// Paramètres (JSON).
    pub params_json: String,
    /// État (03 §3.3).
    pub state: RunState,
    /// Raison d'échec.
    pub failure_reason: Option<String>,
    /// Code de sortie.
    pub exit_code: Option<i64>,
    /// Création (UTC).
    pub created_at: UtcDateTime,
    /// Début.
    pub started_at: Option<UtcDateTime>,
    /// Fin.
    pub ended_at: Option<UtcDateTime>,
    /// Octets de sortie vus.
    pub output_bytes_seen: u64,
    /// Sortie tronquée (EXF-DAT-020).
    pub output_truncated: bool,
    /// Sortie purgée (EXF-DAT-021, EXF-DAT-025).
    pub output_purged: bool,
    /// Sortie perdue avec `outputs.sqlite3` (EXF-DAT-026).
    pub output_lost: bool,
    /// CU estimés.
    pub estimated_cu: Option<f64>,
}

/// Création d'un run (état `pending`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRun {
    /// Projet.
    pub project_id: ProjectId,
    /// Prompt.
    pub prompt_id: PromptId,
    /// Version utilisée, figée.
    pub prompt_version: u32,
    /// Runtime.
    pub runtime_id: RuntimeId,
    /// Paramètres (JSON).
    pub params_json: String,
}

/// Source d'un relevé de solde (03 §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsageSource {
    /// Saisie manuelle (EXF-CST-005).
    Manual,
    /// Source officielle (question ouverte Q2).
    Api,
}

/// Relevé de solde de CU (03 §4, table `usage_sample`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSample {
    /// Identifiant.
    pub id: UsageSampleId,
    /// Date du relevé (UTC).
    pub taken_at: UtcDateTime,
    /// Solde en CU.
    pub balance_cu: Option<f64>,
    /// Source.
    pub source: UsageSource,
}

/// Projets et références de fichiers (EXF-PRJ-001, 002, 004, 005).
#[async_trait]
pub trait ProjectRepo: Send + Sync {
    /// Crée un projet.
    ///
    /// # Errors
    /// `InvalidInput` (nom hors 1..=120 caractères), `ProjectNameTaken`.
    async fn create(&self, new: NewProject) -> Result<Project, StoreError>;
    /// Lit un projet.
    ///
    /// # Errors
    /// `NotFound`.
    async fn get(&self, id: &ProjectId) -> Result<Project, StoreError>;
    /// Liste paginée par ordre de création (EXF-IPC-004).
    ///
    /// # Errors
    /// `InvalidInput` (curseur illisible).
    async fn list(
        &self,
        page: PageRequest,
        include_archived: bool,
    ) -> Result<Page<Project>, StoreError>;
    /// Renomme, décrit, marque `sensitive`, choisit le dossier…
    ///
    /// # Errors
    /// `InvalidInput`, `ProjectNameTaken`, `NotFound`, `Constraint`.
    async fn update(&self, id: &ProjectId, patch: ProjectPatch) -> Result<Project, StoreError>;
    /// Archive un projet.
    ///
    /// # Errors
    /// `NotFound`.
    async fn archive(&self, id: &ProjectId) -> Result<Project, StoreError>;
    /// Volumes qu'une suppression enlèverait (dialogue de EXF-PRJ-002).
    ///
    /// # Errors
    /// `NotFound`.
    async fn deletion_volumes(&self, id: &ProjectId) -> Result<ProjectVolumes, StoreError>;
    /// Supprime le projet, ses prompts, fichiers, runs et artefacts en base,
    /// et met les sorties des runs en file de purge dans la même transaction
    /// (EXF-PRJ-002, EXF-DAT-028). Ne touche aucun fichier local.
    ///
    /// # Errors
    /// `NotFound`.
    async fn delete(&self, id: &ProjectId) -> Result<ProjectVolumes, StoreError>;
    /// Ajoute une référence de fichier d'entrée (EXF-PRJ-005).
    ///
    /// # Errors
    /// `InvalidInput` (empreinte), `NotFound`, `Constraint` (chemin déjà référencé).
    async fn add_file(
        &self,
        project: &ProjectId,
        file: NewProjectFile,
    ) -> Result<ProjectFile, StoreError>;
    /// Références de fichiers d'un projet.
    ///
    /// # Errors
    /// Erreur de base.
    async fn list_files(&self, project: &ProjectId) -> Result<Vec<ProjectFile>, StoreError>;
    /// Retire une référence de `project` (le fichier local n'est jamais
    /// touché).
    ///
    /// # Errors
    /// `NotFound` ; `InvalidInput` si la référence appartient à un autre
    /// projet.
    async fn remove_file(&self, project: &ProjectId, id: &ProjectFileId) -> Result<(), StoreError>;
}

/// Prompts versionnés (EXF-PRM-001, EXF-DAT-003).
#[async_trait]
pub trait PromptRepo: Send + Sync {
    /// Crée un prompt et sa version 1.
    ///
    /// # Errors
    /// `InvalidInput` (corps trop long, titre vide), `NotFound` (projet),
    /// `Constraint` (titre déjà pris dans le projet).
    async fn create(&self, new: NewPrompt) -> Result<(Prompt, PromptVersion), StoreError>;
    /// Modification : crée la version `n+1`, l'ancienne reste inchangée.
    ///
    /// # Errors
    /// `InvalidInput`, `NotFound`.
    async fn update(
        &self,
        id: &PromptId,
        body: String,
        params_schema: String,
    ) -> Result<PromptVersion, StoreError>;
    /// Duplique la dernière version dans un nouveau prompt (version 1).
    ///
    /// # Errors
    /// `NotFound`, `Constraint` (titre déjà pris).
    async fn duplicate(
        &self,
        id: &PromptId,
        new_title: String,
    ) -> Result<(Prompt, PromptVersion), StoreError>;
    /// Archive un prompt.
    ///
    /// # Errors
    /// `NotFound`.
    async fn archive(&self, id: &PromptId) -> Result<Prompt, StoreError>;
    /// Lit un prompt.
    ///
    /// # Errors
    /// `NotFound`.
    async fn get(&self, id: &PromptId) -> Result<Prompt, StoreError>;
    /// Lit une version.
    ///
    /// # Errors
    /// `NotFound`.
    async fn version(&self, id: &PromptId, version: u32) -> Result<PromptVersion, StoreError>;
    /// Toutes les versions, de la plus ancienne à la plus récente.
    ///
    /// # Errors
    /// Erreur de base.
    async fn versions(&self, id: &PromptId) -> Result<Vec<PromptVersion>, StoreError>;
    /// Prompts d'un projet, paginés (EXF-IPC-004).
    ///
    /// # Errors
    /// `InvalidInput` (curseur).
    async fn list(
        &self,
        project: &ProjectId,
        page: PageRequest,
    ) -> Result<Page<Prompt>, StoreError>;
}

/// Runtimes connus (lignes `runtime_session`), écrits par le pilotage
/// avant toute action distante qui en dépend (06 §2, EXF-RTM-002).
#[async_trait]
pub trait RuntimeRepo: Send + Sync {
    /// Enregistre un runtime nouveau.
    ///
    /// # Errors
    /// `Constraint` (identifiant déjà connu, `requested_at` absent pour
    /// `app`, valeur hors d'une liste fermée).
    async fn insert(&self, record: RuntimeRecord) -> Result<(), StoreError>;
    /// Écrit la ligne entière (insertion ou remplacement), validée en base
    /// au retour.
    ///
    /// # Errors
    /// `Constraint` (valeur hors d'une liste fermée, `requested_at` absent
    /// pour `app`), erreurs de la base.
    async fn save(&self, record: RuntimeRecord) -> Result<(), StoreError>;
    /// Lit un runtime.
    ///
    /// # Errors
    /// `NotFound`.
    async fn get(&self, id: &RuntimeId) -> Result<RuntimeRecord, StoreError>;
    /// Runtimes rechargés par le pilotage au démarrage : tous ceux qui ne
    /// sont ni `stopped`, ni `lost`, ni `failed`, plus ceux-là s'ils ont
    /// été demandés ou arrêtés depuis `since` (somme du jour, EXF-CST-013 ;
    /// créations rapprochées, EXF-RTM-011). Le rechargement reste borné
    /// (décision du 2026-12-12, 03 §4).
    ///
    /// # Errors
    /// `InvalidStoredValue` (ligne illisible), erreurs de la base.
    async fn list_for_pilot(&self, since: UtcDateTime) -> Result<Vec<RuntimeRecord>, StoreError>;
}

/// Écritures d'un message du pilotage (décision du 2026-12-12, 03 §3.2) :
/// les lignes `runtime_session` modifiées et les `GuardEvent` du message,
/// validés ensemble ou pas du tout.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PilotWrite {
    /// Lignes entières à écrire (insertion ou mise à jour).
    pub runtimes: Vec<RuntimeRecord>,
    /// Événements, dans l'ordre où ils sont survenus.
    pub events: Vec<GuardEvent>,
}

impl PilotWrite {
    /// Vrai s'il n'y a rien à écrire.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runtimes.is_empty() && self.events.is_empty()
    }
}

/// Écriture groupée du pilotage : une transaction par message, tout ou
/// rien (un arrêt n'est jamais écrit sans son `GuardEvent`).
#[async_trait]
pub trait PilotWriteRepo: Send + Sync {
    /// Écrit `batch` dans une seule transaction, validée au retour ; en cas
    /// d'erreur, rien n'est écrit.
    ///
    /// # Errors
    /// `Constraint`, `InvalidInput` (clé de détail hors liste), erreurs de
    /// la base.
    async fn commit_batch(&self, batch: PilotWrite) -> Result<(), StoreError>;
}

/// Journal des `GuardEvent` (table `guard_event`, 03 §4 ; EXF-CST-017,
/// ENF-CNC-003).
#[async_trait]
pub trait GuardEventRepo: Send + Sync {
    /// Enregistre un événement, validé en base au retour.
    ///
    /// # Errors
    /// `Constraint` (nature ou clé de détail hors de la liste fermée),
    /// erreurs de la base.
    async fn record(&self, event: GuardEvent) -> Result<(), StoreError>;
    /// Les `limit` derniers événements, du plus ancien au plus récent.
    ///
    /// # Errors
    /// `InvalidStoredValue` (ligne illisible), erreurs de la base.
    async fn recent(&self, limit: u32) -> Result<Vec<GuardEvent>, StoreError>;
}

/// État de l'application (table `app_state`, une seule ligne, 03 §4).
#[async_trait]
pub trait AppStateRepo: Send + Sync {
    /// Enregistre l'heure de fermeture de l'application (EXF-RTM-031).
    ///
    /// # Errors
    /// Erreurs de la base.
    async fn set_closed_at(&self, at: UtcDateTime) -> Result<(), StoreError>;
    /// Lit l'heure de la fermeture précédente et l'efface, dans une même
    /// transaction : une fermeture n'est comptée qu'une fois, et un arrêt
    /// brutal suivant ne réutilise pas une heure périmée.
    ///
    /// # Errors
    /// `InvalidStoredValue`, erreurs de la base.
    async fn take_closed_at(&self) -> Result<Option<UtcDateTime>, StoreError>;
    /// Lit l'heure de la fermeture précédente **sans l'effacer** : base en
    /// lecture seule (ENF-RES-005, 03 §4, décision du 2026-12-12), où
    /// l'effacement est impossible.
    ///
    /// # Errors
    /// `InvalidStoredValue`, erreurs de la base.
    async fn read_closed_at(&self) -> Result<Option<UtcDateTime>, StoreError>;
}

/// Runs (EXF-DAT-002) ; les transitions d'état arrivent au jalon 5.
#[async_trait]
pub trait RunRepo: Send + Sync {
    /// Crée un run `pending` sur une version figée.
    ///
    /// # Errors
    /// `Constraint` (runtime ou version de prompt inexistants, EXF-DAT-002).
    async fn create(&self, new: NewRun) -> Result<Run, StoreError>;
    /// Lit un run.
    ///
    /// # Errors
    /// `NotFound`.
    async fn get(&self, id: &RunId) -> Result<Run, StoreError>;
    /// Runs d'un projet, du plus récent au plus ancien, paginés (EXF-IPC-004).
    ///
    /// # Errors
    /// `InvalidInput` (curseur).
    async fn list_by_project(
        &self,
        project: &ProjectId,
        page: PageRequest,
    ) -> Result<Page<Run>, StoreError>;
}

/// Relevés de solde de CU (EXF-CST-005).
#[async_trait]
pub trait UsageRepo: Send + Sync {
    /// Enregistre une saisie manuelle du solde, horodatée maintenant.
    ///
    /// # Errors
    /// `InvalidInput` (valeur non finie ou négative).
    async fn add_manual(&self, balance_cu: f64) -> Result<UsageSample, StoreError>;
    /// Relevés, du plus récent au plus ancien, paginés.
    ///
    /// # Errors
    /// `InvalidInput` (curseur).
    async fn list(&self, page: PageRequest) -> Result<Page<UsageSample>, StoreError>;
}
