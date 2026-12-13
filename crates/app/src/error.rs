//! `AppError`, erreur rendue par toute commande IPC (02 §4), et registre
//! des codes stables (ENF-ERR-002).
//!
//! Chaque code a une clé de traduction `error.<CODE>` dans
//! `ui/src/i18n/fr.json` et `ui/src/i18n/en.json` (test `enf_err_002_*`).
//! Le registre reprend les codes déjà rendus par les crates du jalon 1
//! (test de complétude `enf_err_002_*` qui lit leurs sources) et ceux de
//! l'application.
//!
//! Codes de l'application : `INVALID_INPUT` vient de la spécification
//! (EXF-IPC-001). Codes propres à l'application, inscrits au registre de
//! 02 §4 (2026-12-11) : `LOGIN_NOT_STARTED`, `OPEN_EXTERNAL_FAILED`,
//! `DIALOG_FAILED`, `IPC_REJECTED` (rejet d'un appel par Tauri lui-même,
//! construit par l'interface), `TEST_BUILD` (bandeau de l'artefact
//! instrumenté, ENF-TST-010), `APP_STATE_POISONED` ; lot 2b-2a :
//! `TEST_BUILD_NO_SERVICES`, `NOT_CONNECTED`, `REAUTH_REQUIRED`,
//! `COLAB_SETUP`, `LOCAL_OFFSET_UNKNOWN`, `UNREGISTERED_ERROR`.

use std::collections::BTreeMap;

use collabview_core::ErrorKind;
use serde::Serialize;

macro_rules! error_codes {
    ($( $(#[doc = $doc:expr])* $variant:ident = $code:literal, )*) => {
        /// Code stable d'`AppError` (02 §4).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[cfg_attr(test, derive(ts_rs::TS))]
        pub enum ErrorCode {
            $( $(#[doc = $doc])* #[serde(rename = $code)] $variant, )*
        }

        impl ErrorCode {
            /// Tous les codes, dans l'ordre de déclaration.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// Valeur sérialisée (ex. `INVALID_INPUT`).
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $code,)* }
            }

            /// Code du registre, ou `None` s'il n'y figure pas.
            #[must_use]
            pub fn from_code(code: &str) -> Option<Self> {
                match code { $($code => Some(Self::$variant),)* _ => None }
            }
        }
    };
}

error_codes! {
    /// Entrée IPC refusée : type, borne ou identifiant (EXF-IPC-001).
    InvalidInput = "INVALID_INPUT",
    /// Appel rejeté par Tauri avant la commande (permission, commande
    /// inconnue) ; construit par l'interface, jamais par Rust (02 §4).
    IpcRejected = "IPC_REJECTED",
    /// `open_external(google_authorize)` sans connexion en cours (02 §4).
    LoginNotStarted = "LOGIN_NOT_STARTED",
    /// Le système n'a pas pu ouvrir l'URL ou le dossier (02 §4).
    OpenExternalFailed = "OPEN_EXTERNAL_FAILED",
    /// Le sélecteur natif n'a pas pu s'ouvrir ou répondre (02 §4).
    DialogFailed = "DIALOG_FAILED",
    /// Artefact « release instrumenté » (ENF-TST-010, 02 §4).
    TestBuild = "TEST_BUILD",
    /// État partagé de l'application inutilisable (verrou empoisonné par
    /// une panique) : aucune reprise silencieuse (02 §4).
    AppStatePoisoned = "APP_STATE_POISONED",
    /// Artefact instrumenté lancé sans `--test-*` : aucun service réseau
    /// ni coffre (ENF-TST-010, 02 §4).
    TestBuildNoServices = "TEST_BUILD_NO_SERVICES",
    /// Appel à Colab sans connexion (`AuthError::NotConnected`, 02 §4).
    NotConnected = "NOT_CONNECTED",
    /// Reconnexion nécessaire (`AuthError::ReauthRequired`, EXF-AUTH-011,
    /// 02 §4).
    ReauthRequired = "REAUTH_REQUIRED",
    /// Client Colab impossible à construire (TLS, garde réseau ; 02 §4).
    ColabSetup = "COLAB_SETUP",
    /// Décalage horaire local illisible : « jour local » incalculable
    /// (02 §4).
    LocalOffsetUnknown = "LOCAL_OFFSET_UNKNOWN",
    /// Code rendu par une crate mais absent du registre : défaut du
    /// programme, jamais remplacé par un code voisin (02 §4).
    UnregisteredError = "UNREGISTERED_ERROR",
    /// Configuration invalide (EXF-CFG-001).
    ConfigInvalid = "CONFIG_INVALID",
    /// Fichier de configuration inaccessible (`collabview-engine`).
    ConfigIo = "CONFIG_IO",
    /// Une autre instance tient le verrou (ENF-CNC-006).
    AppRunning = "APP_RUNNING",
    /// Verrou d'instance inaccessible (`collabview-engine`).
    InstanceLockIo = "INSTANCE_LOCK_IO",
    /// Client OAuth non configuré (`collabview-auth`).
    NotConfigured = "NOT_CONFIGURED",
    /// Coffre du système absent (ENF-AUTH-002).
    VaultUnavailable = "VAULT_UNAVAILABLE",
    /// Coffre verrouillé (ENF-AUTH-006).
    VaultLocked = "VAULT_LOCKED",
    /// Erreur du coffre (`collabview-auth`).
    VaultError = "VAULT_ERROR",
    /// Écoute de bouclage impossible (`collabview-auth`).
    LoginListener = "LOGIN_LISTENER",
    /// Aucune réponse de Google en 5 min (EXF-AUTH-003).
    LoginTimeout = "LOGIN_TIMEOUT",
    /// Google a refusé la connexion (`collabview-auth`).
    LoginDenied = "LOGIN_DENIED",
    /// `state` différent (EXF-AUTH-006).
    StateMismatch = "STATE_MISMATCH",
    /// Texte collé illisible (`collabview-auth`).
    PasteInvalid = "PASTE_INVALID",
    /// Scope Colab non accordé (EXF-AUTH-007).
    ScopeDenied = "SCOPE_DENIED",
    /// Refus du serveur OAuth (`collabview-auth`).
    OauthRejected = "OAUTH_REJECTED",
    /// Serveur OAuth indisponible (`collabview-auth`).
    OauthUnavailable = "OAUTH_UNAVAILABLE",
    /// Réponse OAuth non conforme (`collabview-auth`).
    OauthContractViolation = "OAUTH_CONTRACT_VIOLATION",
    /// Fichier du client OAuth invalide (`collabview-auth`).
    ClientFileInvalid = "CLIENT_FILE_INVALID",
    /// Préparation de la connexion impossible (`collabview-auth`).
    AuthSetup = "AUTH_SETUP",
    /// Connexion déjà terminée (`collabview-auth`).
    LoginFinished = "LOGIN_FINISHED",
    /// Transition d'état absente de la spécification (EXF-DAT-005).
    IllegalTransition = "ILLEGAL_TRANSITION",
    /// Code collé seul : `state` non vérifié (EXF-AUTH-006).
    StateNotVerified = "STATE_NOT_VERIFIED",
    /// Révocation en échec (EXF-AUTH-013, 014).
    RevokeFailed = "REVOKE_FAILED",
    /// Délai dépassé (`collabview-colab`, ENF-COL-004).
    Timeout = "TIMEOUT",
    /// Quota de requêtes dépassé (ENF-RES-011).
    ColabRateLimited = "COLAB_RATE_LIMITED",
    /// Jeton OAuth refusé par Colab (04 §4).
    ColabUnauthorized = "COLAB_UNAUTHORIZED",
    /// Accès refusé par Colab (04 §4).
    ColabPermissionDenied = "COLAB_PERMISSION_DENIED",
    /// Ressource Colab absente (04 §4).
    ColabNotFound = "COLAB_NOT_FOUND",
    /// Création refusée par Colab (ENF-COL-006).
    ColabFailedPrecondition = "COLAB_FAILED_PRECONDITION",
    /// Colab indisponible (04 §4).
    ColabUnavailable = "COLAB_UNAVAILABLE",
    /// Réponse non conforme au contrat épinglé (ENF-RES-010).
    ColabContractViolation = "COLAB_CONTRACT_VIOLATION",
    /// Refus non classé (04 §4).
    ColabRejected = "COLAB_REJECTED",
    /// Runtime injoignable (EXF-COL-006).
    RuntimeUnreachable = "RUNTIME_UNREACHABLE",
    /// Réponse du runtime non conforme (`collabview-colab`).
    RuntimeContractViolation = "RUNTIME_CONTRACT_VIOLATION",
    /// Plage de lecture refusée (`collabview-colab`).
    RuntimeRangeNotSatisfiable = "RUNTIME_RANGE_NOT_SATISFIABLE",
    /// Jeton du proxy refusé (EXF-COL-006).
    RuntimeProxyTokenRejected = "RUNTIME_PROXY_TOKEN_REJECTED",
    /// Fichier absent du runtime (EXF-COL-006).
    RuntimeFileNotFound = "RUNTIME_FILE_NOT_FOUND",
    /// Refus du runtime (`collabview-colab`).
    RuntimeRejected = "RUNTIME_REJECTED",
    // --- Jalon 5, lot A0 : passerelle d'exécution (02 §4, 04 §3.1,
    // décisions du 2026-12-12) ---
    /// Issue inconnue d'une exécution de contrôle : coupure ou délai
    /// **après** l'envoi d'`execute_request` (EXF-COL-007,
    /// `GatewayError::OutcomeUnknown`).
    RuntimeExecOutcomeUnknown = "RUNTIME_EXEC_OUTCOME_UNKNOWN",
    /// Noyau inconnu du runtime (404 de la poignée de main) : recréé par
    /// l'appelant, rien n'a été envoyé (`GatewayError::KernelNotFound`).
    RuntimeKernelNotFound = "RUNTIME_KERNEL_NOT_FOUND",
    /// Côté local d'un transfert en échec : source illisible, taille
    /// différente de l'annonce, écriture locale impossible
    /// (`GatewayError::LocalTransfer`).
    TransferLocalIo = "TRANSFER_LOCAL_IO",
    /// Opération de la passerelle pas encore livrée (lot A0 : envoi en
    /// flux, lecture par plage, noyau, exécution de contrôle ;
    /// `GatewayError::NotImplemented`, paramètre `operation`).
    RuntimeOpNotImplemented = "RUNTIME_OP_NOT_IMPLEMENTED",
    // --- Jalon 3 : pilotage (06), codes fixés par la spécification ---
    /// Nombre maximal de runtimes simultanés atteint (EXF-RTM-007).
    MaxRuntimes = "MAX_RUNTIMES",
    /// Base plus récente que l'application (EXF-DAT-012).
    DbTooNew = "DB_TOO_NEW",
    /// Nom de projet déjà utilisé (EXF-PRJ-001).
    ProjectNameTaken = "PROJECT_NAME_TAKEN",
    // --- Jalon 3 : codes de l'application (02 §4, ajout du 2026-12-12) ---
    /// Création refusée : connexion avec le scope « full » requise.
    FullScopeRequired = "FULL_SCOPE_REQUIRED",
    /// Type non éligible pour ce compte (EXF-RTM-001).
    NotEligible = "NOT_ELIGIBLE",
    /// Plafond journalier atteint : création refusée (EXF-CST-013).
    DailyCapReached = "DAILY_CAP_REACHED",
    /// Type de runtime absent de `runtimespecs`.
    UnknownSpec = "UNKNOWN_SPEC",
    /// Confirmation native refusée par l'utilisateur (ENF-SEC-008).
    NotConfirmed = "NOT_CONFIRMED",
    /// Boîte de confirmation native indisponible (ENF-SEC-008).
    ConfirmUnavailable = "CONFIRM_UNAVAILABLE",
    /// Runtime inconnu du pilotage.
    RuntimeUnknown = "RUNTIME_UNKNOWN",
    /// Runtime déjà terminé.
    RuntimeNotActive = "RUNTIME_NOT_ACTIVE",
    /// Aucun compte à rebours annulable (06 §4).
    NoCountdown = "NO_COUNTDOWN",
    /// Compte à rebours du plafond de session : annulable seulement en
    /// relevant le plafond (06 §4).
    CountdownNeedsCapRaise = "COUNTDOWN_NEEDS_CAP_RAISE",
    /// Demande de création expirée (place réservée perdue).
    CreateRequestExpired = "CREATE_REQUEST_EXPIRED",
    /// File du pilotage pleine (ENF-CNC-004).
    PilotBusy = "PILOT_BUSY",
    /// Pilotage arrêté.
    PilotStopped = "PILOT_STOPPED",
    /// Pilotage indisponible (base illisible, identifiant d'installation,
    /// connexion jamais ouverte) : cause en paramètre.
    PilotUnavailable = "PILOT_UNAVAILABLE",
    /// Demande annulée par l'arrêt d'urgence ou de fermeture (06 §2).
    CancelledByEmergency = "CANCELLED_BY_EMERGENCY",
    /// Suppression d'un runtime en échec (EXF-CST-016).
    StopFailed = "STOP_FAILED",
    /// Écriture du pilotage en base en échec : aucune action distante
    /// lancée (bandeau rouge, 06 §2).
    StoreWriteFailed = "STORE_WRITE_FAILED",
    /// Garde-fous aveugles (EXF-CST-016).
    GuardsBlind = "GUARDS_BLIND",
    /// Runtime non créé par l'application trouvé (06 §5).
    RuntimeDiscovered = "RUNTIME_DISCOVERED",
    /// Runtime actif au coût inconnu (EXF-CST-002).
    UnknownRateActive = "UNKNOWN_RATE_ACTIVE",
    /// Run inconnu en cours sur un runtime reclassé : arrêt à l'inactivité
    /// suspendu (EXF-RTM-010).
    UnknownRunActive = "UNKNOWN_RUN_ACTIVE",
    /// Lecture des runs d'un runtime reclassé impossible : arrêt à
    /// l'inactivité suspendu (EXF-RTM-010, 06 §5).
    UnknownRunScanFailed = "UNKNOWN_RUN_SCAN_FAILED",
    /// Runtimes restés actifs pendant la fermeture (EXF-RTM-031).
    ClosureCost = "CLOSURE_COST",
    /// Ligne absente de la base.
    NotFound = "NOT_FOUND",
    /// Base corrompue (ENF-RES-006).
    DbCorrupt = "DB_CORRUPT",
    /// Base verrouillée par un autre processus (03 §4).
    DbLocked = "DB_LOCKED",
    /// Base en lecture seule (ENF-RES-005).
    DbReadOnly = "DB_READ_ONLY",
    /// Disque plein (ENF-RES-005).
    DbDiskFull = "DB_DISK_FULL",
    /// File de commandes de la base pleine (ENF-CNC-004).
    DbBusy = "DB_BUSY",
    /// Service de base arrêté.
    DbClosed = "DB_CLOSED",
    /// Erreur d'entrée-sortie de la base.
    DbIo = "DB_IO",
    /// Valeur lue en base hors du domaine.
    DbInvalidValue = "DB_INVALID_VALUE",
    /// Refus d'une contrainte de la base.
    DbConstraint = "DB_CONSTRAINT",
    /// Autre erreur SQLite.
    DbError = "DB_ERROR",
    /// Identifiant d'installation absent alors que des données existent :
    /// nouvel identifiant (EXF-DAT-008).
    InstallationIdReset = "INSTALLATION_ID_RESET",
    /// Fichier `installation-id` illisible ou inscriptible (EXF-DAT-008).
    InstallationIdIo = "INSTALLATION_ID_IO",
    /// Fichier `installation-id` non conforme (EXF-DAT-008).
    InstallationIdInvalid = "INSTALLATION_ID_INVALID",
    // --- Jalon 4 : projets et prompts (07, codes ajoutés le 2026-12-12) ---
    /// Prompt `text` sans exécuteur désigné dans son projet (EXF-PRM-004,
    /// code fixé par la spécification).
    NoExecutor = "NO_EXECUTOR",
    /// Fichier d'entrée modifié ou absent depuis son ajout (EXF-PRJ-005,
    /// code fixé par la spécification ; paramètre `reason`).
    InputChanged = "INPUT_CHANGED",
    /// Fichier d'entrée au-delà de `runs.max_input_file_gib` : refusé
    /// avant tout envoi (EXF-COL-012, code fixé par la spécification ;
    /// paramètres `project_file_id`, `size_bytes`, `max_bytes`).
    InputTooLarge = "INPUT_TOO_LARGE",
    /// Projet sans dossier de sortie : aucun run lançable (EXF-PRJ-003).
    OutputDirMissing = "OUTPUT_DIR_MISSING",
    /// Prompt ou projet archivé : non lançable.
    ItemArchived = "ITEM_ARCHIVED",
    /// Runs non livrés au jalon 4 (jalon 5) : « Lancer » reste désactivé.
    RunsNotAvailable = "RUNS_NOT_AVAILABLE",
    /// Comparaison de versions au-delà de la borne de lignes modifiées
    /// (EXF-PRM-001).
    DiffTooLarge = "DIFF_TOO_LARGE",
    /// Titre de prompt déjà utilisé dans le projet (création, duplication).
    PromptTitleTaken = "PROMPT_TITLE_TAKEN",
    // --- Jalon 4, lot B : données locales (codes ajoutés le 2026-12-12) ---
    /// Jeton court déjà expiré à sa réception, encore après une seule
    /// nouvelle tentative : horloge locale décalée (ENF-RES-013).
    ClockSkewTooLarge = "CLOCK_SKEW_TOO_LARGE",
    /// Sorties des runs perdues : `outputs.sqlite3` absent ou recréé après
    /// corruption (EXF-DAT-026, EXF-DAT-027 ; paramètres `cause`, `runs`).
    OutputLost = "OUTPUT_LOST",
    /// Tâche de maintenance en échec (sauvegarde, purge, rétention,
    /// plafond, contrôle ; paramètres `task`, `error_code`).
    MaintenanceFailed = "MAINTENANCE_FAILED",
    /// Récupération demandée alors que la base n'est pas corrompue
    /// (ENF-RES-006).
    RecoveryNotNeeded = "RECOVERY_NOT_NEEDED",
    /// Restauration demandée sans aucune sauvegarde (ENF-RES-006).
    NoBackup = "NO_BACKUP",
    /// Suppression des données refusée : runtime `app` actif (EXF-DAT-024,
    /// paramètre `count`).
    RuntimesActive = "RUNTIMES_ACTIVE",
    /// Suppression des données impossible à préparer (EXF-DAT-024).
    DataDeleteFailed = "DATA_DELETE_FAILED",
    /// Création refusée : suppression des données engagée ou faite
    /// (décision A du 2026-12-12, EXF-DAT-024).
    DataDeleteInProgress = "DATA_DELETE_IN_PROGRESS",
    // --- Jalon 5, lot C : confidentialité (code ajouté le 2026-12-12) ---
    /// Suppression de `in/` ou `out/` d'un run d'un projet `sensitive` en
    /// échec sur le runtime (ENF-PRIV-003, `GuardEvent`
    /// `remote_cleanup_failed` ; paramètre `run_id`).
    RemoteCleanupFailed = "REMOTE_CLEANUP_FAILED",
    // --- Jalon 5, lot C : revue (code ajouté le 2026-12-13) ---
    /// Espace libre du dossier de sortie insuffisant pour collecter les
    /// artefacts d'un run : il faut la taille + 10 % (ENF-RES-005) ; rien
    /// n'est téléchargé, run `failed`/`download_error` (paramètres
    /// `needed_bytes`, `available_bytes`).
    OutputDiskFull = "OUTPUT_DISK_FULL",
    /// Une autre opération sur les fichiers d'un run (collecte, reprise,
    /// « télécharger de nouveau », journal complet) est en cours : rien
    /// n'est touché, à réessayer (2e revue du lot C ; paramètre `run_id`).
    CollectionInProgress = "COLLECTION_IN_PROGRESS",
    // --- Jalon 5, lot D : lancement (décision n° 6 du 2026-12-12) ---
    /// Exécuteur d'un prompt `text` avec un paramètre requis sans valeur
    /// par défaut : lancement bloqué (paramètre `param`).
    ExecutorParamMissing = "EXECUTOR_PARAM_MISSING",
}

/// Champ `kind` d'`AppError` (02 §4), miroir sérialisable d'[`ErrorKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum AppErrorKind {
    /// Peut réussir si l'on réessaie.
    Retryable,
    /// L'utilisateur doit agir.
    UserAction,
    /// Erreur non récupérable.
    Fatal,
}

impl From<ErrorKind> for AppErrorKind {
    fn from(k: ErrorKind) -> Self {
        match k {
            ErrorKind::Retryable => Self::Retryable,
            ErrorKind::UserAction => Self::UserAction,
            ErrorKind::Fatal => Self::Fatal,
        }
    }
}

/// Erreur à la frontière IPC (02 §4). Aucun secret : `params` ne reçoit que
/// des valeurs déjà sûres (EXF-IPC-002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AppError {
    /// Code stable.
    pub code: ErrorCode,
    /// Clé i18n du message générique : `error.<CODE>`.
    pub message_key: String,
    /// Paramètres du message (détail repliable).
    pub params: BTreeMap<String, String>,
    /// Classement.
    pub kind: AppErrorKind,
    /// `request_id` de l'appel (ou `run_id`), visible et copiable.
    pub correlation_id: String,
}

/// Longueur maximale d'un paramètre d'`AppError` (texte non fiable tronqué).
pub const PARAM_MAX_CHARS: usize = 200;

impl AppError {
    /// Erreur sans paramètre.
    #[must_use]
    pub fn new(code: ErrorCode, kind: ErrorKind, correlation_id: &str) -> Self {
        Self {
            code,
            message_key: message_key(code),
            params: BTreeMap::new(),
            kind: kind.into(),
            correlation_id: correlation_id.to_owned(),
        }
    }

    /// Ajoute un paramètre ; la valeur est réduite aux caractères
    /// imprimables et tronquée à [`PARAM_MAX_CHARS`].
    #[must_use]
    pub fn with_param(mut self, name: &str, value: &str) -> Self {
        self.params.insert(name.to_owned(), sanitize(value));
        self
    }

    /// `INVALID_INPUT` (EXF-IPC-001) : l'utilisateur, ou une webview
    /// compromise, a envoyé une entrée refusée.
    #[must_use]
    pub fn invalid_input(correlation_id: &str, detail: &str) -> Self {
        Self::new(
            ErrorCode::InvalidInput,
            ErrorKind::UserAction,
            correlation_id,
        )
        .with_param("detail", detail)
    }
}

/// Clé i18n du message générique d'un code.
#[must_use]
pub fn message_key(code: ErrorCode) -> String {
    format!("error.{}", code.as_str())
}

fn sanitize(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(PARAM_MAX_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enf_err_002_codes_are_unique_and_upper_snake_case() {
        let mut seen = std::collections::BTreeSet::new();
        for code in ErrorCode::ALL {
            let s = code.as_str();
            assert!(seen.insert(s), "code en double : {s}");
            assert!(
                s.chars()
                    .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()),
                "{s}"
            );
            assert_eq!(serde_json::to_value(code).unwrap(), s);
        }
    }

    #[test]
    fn exf_ipc_002_app_error_serializes_only_the_contract_fields() {
        let e = AppError::invalid_input("req-1", "ligne\u{7}\nsuivante");
        let v = serde_json::to_value(&e).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            ["code", "correlationId", "kind", "messageKey", "params"]
        );
        assert_eq!(v["code"], "INVALID_INPUT");
        assert_eq!(v["messageKey"], "error.INVALID_INPUT");
        assert_eq!(v["kind"], "user_action");
        // Caractères de contrôle retirés (pas d'injection de lignes).
        assert_eq!(v["params"]["detail"], "lignesuivante");
        let long = "x".repeat(PARAM_MAX_CHARS + 50);
        let e = AppError::invalid_input("r", &long);
        assert_eq!(e.params["detail"].chars().count(), PARAM_MAX_CHARS);
    }
}
