# 02 — Architecture

Décisions de base : [ADR-001](adr/ADR-001-rust.md) à [ADR-007](adr/ADR-007-keyring.md). Ce document précise le découpage et les règles. Tout ce qui n'est pas dans le cahier des charges est marqué **choix de conception**.

## 1. Vue en couches (hexagonale)

```mermaid
flowchart TB
  subgraph UI["ui/ (TypeScript + Vite, webview)"]
    V[Écrans] --> S[Store client]
  end
  subgraph APP["collabview-app (Tauri) — racine de composition"]
    CMD[Commandes IPC] --> ENG
    EVT[Émetteur d'événements]
  end
  subgraph ENG_["collabview-engine — services d'application (async)"]
    ENG[AuthService · CatalogService · RuntimeManager · CostGuard · Reconciler · RunExecutor · ProjectService · Diagnostics]
  end
  subgraph CORE["collabview-core — domaine (sans I/O)"]
    DOM[Entités · machines à états · règles de coût · rendu de modèles]
    PORTS[[Ports : traits]]
  end
  subgraph ADP["Adaptateurs"]
    COL[collabview-colab : REST + Jupyter]
    AUT[collabview-auth : OAuth + coffre]
    STO[collabview-store : SQLite]
  end
  UPD[collabview-updater]
  CLI[collabview-cli — 2e racine de composition]
  S <-- invoke / events --> CMD
  ENG --> PORTS
  COL -. implémente .-> PORTS
  AUT -. implémente .-> PORTS
  STO -. implémente .-> PORTS
  APP --> COL & AUT & STO & UPD
  CLI --> ENG & COL & AUT & STO
```

## 2. Crates

Le préfixe `collabview-` vient du nom de l'application, décidé le 2026-12-11 (Q4). Il évite le nom `core`, qui masquerait la crate standard `core` de Rust. Les dossiers restent ceux du cahier (`crates/core`, …).

| Crate (dossier) | Rôle | Dépendances internes autorisées |
|---|---|---|
| `collabview-core` (`crates/core`) | Entités, invariants, machines à états, calcul de coût, rendu des modèles de prompts, **définition des ports** (traits). Synchrone sauf les signatures `async fn` des ports. | aucune |
| `collabview-engine` (`crates/engine`) — **choix de conception** | Services d'application : orchestration asynchrone, tâches de fond, garde-fous. Ne connaît que les ports. | `collabview-core` |
| `collabview-colab` (`crates/colab-api`) | Client typé de l'API REST Colab et du serveur Jupyter du runtime. | `collabview-core` |
| `collabview-auth` (`crates/auth`) | OAuth PKCE, rafraîchissement, révocation, coffre du système. | `collabview-core` |
| `collabview-store` (`crates/store`) | SQLite, migrations, dépôts (repositories). | `collabview-core` |
| `collabview-updater` (`crates/updater`) | Vérification et application des mises à jour. | aucune |
| `collabview-app` (`crates/app`, `src-tauri`) | Tauri : commandes IPC, événements, fenêtre, câblage. | toutes |
| `collabview-cli` (`crates/cli`, binaire `collabview-cli`) | `doctor`, `login`, `logout`, `export`, `stop-all`, `delete-all` (verrou d'instance, ENF-CNC-006). | `collabview-core`, `collabview-engine`, adaptateurs, `collabview-updater` |
| `collabview-testkit` (`crates/testkit`) — **choix de conception** | Faux Colab (REST + Jupyter), horloge simulée, fabriques de données. Dépendance de test uniquement. | `collabview-core` |

`collabview-engine` est ajouté au découpage du cahier (§4.2) pour garder `collabview-core` pur et déterministe : les minuteries, l'annulation et `tokio` vivent dans `engine`, pas dans `core`.

### Ports (définis dans `collabview-core`)

**Mécanisme (choix de conception, objection A-16)** : les ports asynchrones utilisent la macro `async-trait` (futurs `Send` garantis) et sont stockés en `Arc<dyn Port>`. Les racines de composition (`collabview-app`, `collabview-cli`, tests) peuvent ainsi échanger le vrai adaptateur et le faux sans paramètre générique. Le coût d'une allocation par appel est négligeable devant un appel réseau. `async-trait` est donc la seule dépendance non standard admise dans `collabview-core`, avec `serde`, `thiserror`, `time`, `uuid` et `zeroize`. `zeroize` est ajouté par décision du 2026-12-11 : il efface `SecretString` à la libération (ENF-AUTH-003). Pas de `tracing` dans `collabview-core` (même décision) : le domaine renvoie ses erreurs, par exemple `DomainError::IllegalTransition`, et `collabview-engine` les journalise (EXF-DAT-005).

```rust
#[async_trait]
pub trait ColabControl: Send + Sync {            // API REST officielle
    async fn get_subscription(&self) -> Result<Subscription, ColabError>;
    async fn list_runtime_specs(&self) -> Result<Vec<RuntimeSpec>, ColabError>;
    async fn create_runtime(&self, req: CreateRuntime) -> Result<OperationRef, ColabError>;
    async fn wait_operation(&self, op: &OperationRef, max: Duration) -> Result<OperationStatus, ColabError>;
    async fn get_runtime(&self, name: &RuntimeName) -> Result<RemoteRuntime, ColabError>;
    async fn list_runtimes(&self) -> Result<Vec<RemoteRuntime>, ColabError>;
    async fn delete_runtime(&self, name: &RuntimeName) -> Result<(), ColabError>; // allowMissing=true
}
// Serveur Jupyter d'un runtime (04 §3). Ajouté au lot 2b-1 (décision du 2026-12-11, EXF-COL-006) :
// une session liée à UNE connectionInfo (URL et jeton court), jamais modifiée. Le RuntimeSupervisor en
// ouvre une neuve après chaque rafraîchissement du jeton court ; une requête en cours garde la sienne.
// Décision du 2026-12-12 (jalon 5, lot A0) : RuntimeSession est le SEUL port du serveur Jupyter ;
// l'ancien RuntimeGateway (clé RuntimeName, sans implémentation) est retiré du code et de la spec.
// Contrat d'EXF-COL-007 (v0.6 ; WebSocket du noyau non fiable, constaté le 2026-12-11 (CONNAISSANCES),
// 04 §3.1) : une connexion neuve par appel d'exec_control, kernel_info avant execute_request ; réessai
// borné seulement AVANT l'envoi d'execute_request. Après l'envoi, coupure ou délai dépassé →
// Err(GatewayError::OutcomeUnknown), jamais de renvoi par la passerelle ; l'appelant vérifie par
// fichiers (EXF-RUN-015).
#[async_trait]
pub trait RuntimeSession: Send + Sync {
    async fn list_dir(&self, path: &RemotePath) -> Result<Vec<RemoteEntry>, GatewayError>;
    async fn read_range(&self, path: &RemotePath, from: u64, max: u64) -> Result<Bytes, GatewayError>;
    // Ajouté au jalon 3 (décision du 2026-12-11) : sonde de démarrage `GET /api/status` (06 §2,
    // EXF-RTM-004, ENF-RES-012). Ok(()) sur un 200 ; tout autre statut est une GatewayError.
    async fn status(&self) -> Result<(), GatewayError>;
    // Ajoutés au jalon 5, lot A0 (décisions du 2026-12-12) : signatures figées ; toutes livrées dans
    // collabview-colab au lot A (2026-12-12). ControlReply { output, status: ControlStatus } :
    // Ok, Error { ename, evalue } (exception Python de l'extrait, exécuté) ou Aborted (04 §3.1).
    async fn make_dir(&self, path: &RemotePath) -> Result<(), GatewayError>;
    // Envoi en flux (EXF-COL-010) : morceaux de TRANSFER_CHUNK_BYTES (8 Mio) lus à la demande dans la
    // source, jamais le fichier entier en mémoire ; taille lue ≠ size() annoncée → LocalTransfer.
    // Interrompu → recommencé au morceau 1 par l'appelant (EXF-COL-014). Petits fichiers de contrôle
    // (cancel.request, in.manifest.json) : BytesSource.
    async fn upload(&self, path: &RemotePath, src: Box<dyn UploadSource>, progress: ProgressSink) -> Result<(), GatewayError>;
    // Lecture de la plage [from, from + len) vers le puits, par requêtes Range de 8 Mio au plus
    // (EXF-COL-011) ; rend le nombre d'octets écrits ; longueur du corps contrôlée sans Content-Range.
    async fn download_range(&self, path: &RemotePath, from: u64, len: u64, sink: &mut (dyn DownloadSink + Send)) -> Result<u64, GatewayError>;
    async fn delete(&self, path: &RemotePath) -> Result<(), GatewayError>; // ENF-PRIV-003
    // Noyau (décision n° 9) : un noyau par runtime, identifiant gardé en mémoire par l'appelant ;
    // recréé si la poignée de main rend 404 (KernelNotFound) ; santé jamais jugée par GET /api/kernels/{id}.
    async fn create_kernel(&self) -> Result<KernelId, GatewayError>;
    // Contrat d'EXF-COL-007 ci-dessus, sur un noyau donné.
    async fn exec_control(&self, kernel: &KernelId, code: &ControlSnippet, timeout: Duration) -> Result<ControlReply, GatewayError>;
}
// collabview_core::gateway, jalon 5 lot A0 : UploadSource { fn size(&self) -> u64; async fn next_chunk(&mut self, max: u64)
// -> Result<Bytes, GatewayError> } ; DownloadSink { async fn write(&mut self, data: &[u8]) -> Result<(), GatewayError> } ;
// BytesSource::new(Bytes) ; KernelId(String) ; TRANSFER_CHUNK_BYTES = 8 Mio.
pub trait RuntimeSessionFactory: Send + Sync {
    // URL refusée par la garde réseau (ENF-COL-011) ou illisible : GatewayError::ContractViolation.
    fn open(&self, conn: &ConnectionInfo) -> Result<Arc<dyn RuntimeSession>, GatewayError>;
}
#[async_trait]
pub trait TokenProvider: Send + Sync {
    async fn access_token(&self) -> Result<AccessToken, AuthError>;
    // Après un HTTP 401 (04 §4) : force un nouveau jeton ; le jeton refusé n'est plus rendu.
    async fn refresh_after_rejection(&self, rejected: &AccessToken) -> Result<AccessToken, AuthError>;
}
// Synchrone car le coffre du système l'est ; n'est JAMAIS appelé depuis l'exécuteur tokio :
// collabview-auth l'enveloppe dans spawn_blocking avec un délai (ENF-AUTH-006).
pub trait SecretVault: Send + Sync {
    fn put(&self, k: &VaultKey, v: &SecretString) -> Result<(), VaultError>;
    fn get(&self, k: &VaultKey) -> Result<Option<SecretString>, VaultError>;
    fn delete_if_equals(&self, k: &VaultKey, expected: &SecretString) -> Result<bool, VaultError>; // A-04
    fn delete(&self, k: &VaultKey) -> Result<(), VaultError>;
}
pub trait Clock: Send + Sync {
    fn now(&self) -> UtcDateTime;       // heure murale : persistance, « jour local »
    fn monotonic(&self) -> MonoInstant; // durées en cours (EXF-DAT-007)
}
#[async_trait]
pub trait UserConfirm: Send + Sync {   // boîte de dialogue native ouverte par Rust (ENF-SEC-008)
    async fn confirm(&self, req: ConfirmRequest) -> Result<bool, ConfirmError>;
}
// Dépôts (collabview_core::repo, ajoutés le 2026-12-11 au jalon 4) : implémentés par collabview-store,
// erreur StoreError, pages par curseur (PageRequest : limite 1 à 100, EXF-IPC-004). RuntimeRepo (cycle complet),
// GuardEventRepo, PilotWriteRepo et AppStateRepo ajoutés le 2026-12-12 au branchement du pilotage (03 §4).
#[async_trait]
pub trait ProjectRepo: Send + Sync {
    async fn create(&self, new: NewProject) -> Result<Project, StoreError>;
    async fn get(&self, id: &ProjectId) -> Result<Project, StoreError>;
    async fn list(&self, page: PageRequest, include_archived: bool) -> Result<Page<Project>, StoreError>;
    async fn update(&self, id: &ProjectId, patch: ProjectPatch) -> Result<Project, StoreError>;
    async fn archive(&self, id: &ProjectId) -> Result<Project, StoreError>;
    async fn deletion_volumes(&self, id: &ProjectId) -> Result<ProjectVolumes, StoreError>; // EXF-PRJ-002
    async fn delete(&self, id: &ProjectId) -> Result<ProjectVolumes, StoreError>;           // EXF-DAT-028
    async fn record_upload_consent(&self, id: &ProjectId) -> Result<Project, StoreError>; // ENF-PRIV-004, jalon 5 (garde le 1er accord)
    async fn add_file(&self, project: &ProjectId, file: NewProjectFile) -> Result<ProjectFile, StoreError>;
    async fn list_files(&self, project: &ProjectId) -> Result<Vec<ProjectFile>, StoreError>;
    async fn remove_file(&self, id: &ProjectFileId) -> Result<(), StoreError>;
}
#[async_trait]
pub trait PromptRepo: Send + Sync {
    async fn create(&self, new: NewPrompt) -> Result<(Prompt, PromptVersion), StoreError>;      // version 1
    async fn update(&self, id: &PromptId, body: String, params_schema: String) -> Result<PromptVersion, StoreError>; // n+1
    async fn duplicate(&self, id: &PromptId, new_title: String) -> Result<(Prompt, PromptVersion), StoreError>;
    async fn archive(&self, id: &PromptId) -> Result<Prompt, StoreError>;
    async fn get(&self, id: &PromptId) -> Result<Prompt, StoreError>;
    async fn version(&self, id: &PromptId, version: u32) -> Result<PromptVersion, StoreError>;
    async fn versions(&self, id: &PromptId) -> Result<Vec<PromptVersion>, StoreError>;
    async fn list(&self, project: &ProjectId, page: PageRequest) -> Result<Page<Prompt>, StoreError>;
}
#[async_trait]
pub trait RuntimeRepo: Send + Sync {     // RuntimeRecord = entité du domaine = ligne runtime_session (03 §1, §4)
    async fn insert(&self, record: RuntimeRecord) -> Result<(), StoreError>;  // requested, avant le POST (EXF-RTM-002)
    async fn save(&self, record: RuntimeRecord) -> Result<(), StoreError>;    // ligne entière, validée au retour
    async fn get(&self, id: &RuntimeId) -> Result<RuntimeRecord, StoreError>;
    async fn list_for_pilot(&self, since: UtcDateTime) -> Result<Vec<RuntimeRecord>, StoreError>; // hors stopped, + stopped depuis since
}
#[async_trait]
pub trait PilotWriteRepo: Send + Sync {  // une transaction par message du pilotage, tout ou rien (03 §3.2)
    async fn commit_batch(&self, batch: PilotWrite) -> Result<(), StoreError>; // PilotWrite { runtimes, events }
}
#[async_trait]
pub trait GuardEventRepo: Send + Sync {  // table guard_event, liste fermée de 06 §4
    async fn record(&self, event: GuardEvent) -> Result<(), StoreError>;
    async fn recent(&self, limit: u32) -> Result<Vec<GuardEvent>, StoreError>; // ordre d'écriture (ENF-CNC-003)
}
#[async_trait]
pub trait AppStateRepo: Send + Sync {    // table app_state (EXF-RTM-031)
    async fn set_closed_at(&self, at: UtcDateTime) -> Result<(), StoreError>;
    async fn take_closed_at(&self) -> Result<Option<UtcDateTime>, StoreError>; // lue puis effacée
}
#[async_trait]
pub trait RunRepo: Send + Sync {
    async fn create(&self, new: NewRun) -> Result<Run, StoreError>; // état pending, version figée (EXF-DAT-002)
    async fn get(&self, id: &RunId) -> Result<Run, StoreError>;
    async fn list_by_project(&self, project: &ProjectId, page: PageRequest) -> Result<Page<Run>, StoreError>;
    // Ajoutés au jalon 5, lot A0 (décisions du 2026-12-12, 03 §3.3 et §4.1, 07 §4.2) :
    async fn list_by_prompt_version(&self, prompt: &PromptId, version: u32, page: PageRequest) -> Result<Page<Run>, StoreError>; // EXF-PRM-005
    async fn list_unfinished(&self) -> Result<Vec<Run>, StoreError>;          // reprise (EXF-RUN-008), places (n° 8)
    async fn transition(&self, id: &RunId, change: RunTransition) -> Result<Run, StoreError>; // arc vérifié + comparaison sur `from`
    async fn record_output_progress(&self, id: &RunId, bytes_seen: u64, truncated: bool) -> Result<Run, StoreError>; // jamais de recul
    async fn inputs(&self, id: &RunId) -> Result<Vec<RunInput>, StoreError>; // table run_input, par rang d'envoi
}
#[async_trait]
pub trait ArtifactRepo: Send + Sync {    // table artifact ; jalon 5, lot A0
    async fn record_listed(&self, run: &RunId, items: Vec<NewArtifact>) -> Result<Vec<Artifact>, StoreError>; // tout ou rien
    async fn update(&self, id: &ArtifactId, update: ArtifactUpdate) -> Result<Artifact, StoreError>; // verified/corrupt exigent sha256
    async fn get(&self, id: &ArtifactId) -> Result<Artifact, StoreError>;
    async fn list_by_run(&self, run: &RunId) -> Result<Vec<Artifact>, StoreError>;
}
#[async_trait]
pub trait UsageRepo: Send + Sync {
    async fn add_manual(&self, balance_cu: f64) -> Result<UsageSample, StoreError>; // EXF-CST-005
    async fn list(&self, page: PageRequest) -> Result<Page<UsageSample>, StoreError>;
}
```

### Exigences

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-ARC-001 | DOIT | Les dépendances entre crates respectent le tableau §2. | [ci] Un test `cargo metadata` en CI échoue si une arête non autorisée apparaît. | 1 |
| ENF-ARC-002 | DOIT | `collabview-core` ne dépend d'aucune crate d'I/O (`tokio`, `reqwest`, `rusqlite`, `keyring`, `tauri`). | [ci] Même test : liste noire de dépendances pour `collabview-core`. | 1 |
| ENF-ARC-003 | DOIT | `collabview-engine` n'utilise les adaptateurs qu'à travers les ports. | [ci] Même test : `collabview-engine` ne dépend pas de `collabview-colab`, `collabview-auth`, `collabview-store`. | 1 |
| ENF-ARC-004 | DOIT | Chaque dépendance externe a ses fonctionnalités par défaut désactivées sauf justification, et la raison de sa présence est commentée dans `Cargo.toml` (pratique LockNote). | [revue] Revue + script CI qui vérifie la présence d'un commentaire au-dessus de chaque dépendance. | 1 |
| ENF-ARC-005 | DOIT | Un seul client HTTP (`reqwest`, rustls, vérification par le magasin de certificats du système) pour Colab, OAuth et mise à jour. | [ci] `cargo tree` ne contient ni `ureq` ni `native-tls`/OpenSSL. | 1 |

## 3. Concurrence

**Choix de conception** : runtime `tokio` multi-thread fourni par Tauri ; la CLI crée le sien.

- **Superviseur** : `collabview-engine` démarre ses tâches de fond dans un `JoinSet` racine, avec un `CancellationToken` (`tokio-util`) racine. Chaque tâche reçoit un jeton enfant.
- **Un acteur par runtime** (`RuntimeSupervisor`) : il possède la `connectionInfo` du runtime, rafraîchit son jeton court, suit l'inactivité. Il reçoit ses ordres par un canal `mpsc` **borné** (capacité 32) et publie son état par un `watch`. **Au jalon 2** (lecture seule, décision du 2026-12-11), le `RuntimeSupervisor` est une structure dont l'état (session et jeton court) est protégé par un mutex tokio, tenu seulement pendant un rafraîchissement, jamais pendant une requête au runtime. Il devient un acteur avec ce canal `mpsc` borné et ce `watch` au **jalon 3**, avec les premiers ordres (création, arrêt).
- **Un acteur par exécution** (`RunWorker`) : envoi des entrées, lancement, suivi de la sortie, collecte des artefacts.
- **Tâches périodiques** : `Reconciler` (runtimes réels vs base), `CostGuard` (plafonds, inactivité), rafraîchissement OAuth anticipé.
- **SQLite** : une connexion d'écriture sur un thread dédié (file de commandes **bornée à 256**, file pleine → `StoreError::Busy`, décidé le 2026-12-11), des connexions de lecture en pool ; aucune requête SQLite sur un thread `tokio` (pas de blocage de l'exécuteur).
- **Interdits** : `std::thread::sleep` et I/O bloquante dans du code `async` ; verrou (`Mutex`) tenu à travers un `.await`.

### Arrêt propre

```mermaid
sequenceDiagram
  participant U as Utilisateur
  participant A as collabview-app
  participant E as collabview-engine
  U->>A: Fermer la fenêtre
  A->>E: runtimes actifs ?
  alt au moins un runtime créé par l'app est actif
    A->>U: Dialogue : Arrêter les runtimes / Les laisser tourner / Annuler
  end
  A->>E: shutdown(choix)
  E->>E: annule le jeton racine ; les RunWorker persistent leur état
  E->>E: si « arrêter » : delete des runtimes (délai 20 s)
  E-->>A: rapport d'arrêt (ce qui a été fait, ce qui a échoué)
  A->>A: flush des journaux, fermeture SQLite
```

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-CNC-001 | DOIT | Toute tâche de fond est annulable par le jeton racine et se termine en moins de 5 s après annulation, hors appels de suppression de runtime. | [test] Test : annulation du jeton, toutes les tâches du `JoinSet` terminées en < 5 s (horloge réelle, faux Colab). | 1 |
| ENF-CNC-002 | DOIT | À la fermeture, si un runtime d'origine `app` est actif, l'utilisateur choisit explicitement entre arrêter et laisser tourner. | [test] Test e2e : fermeture avec runtime actif → dialogue affiché ; aucun choix par défaut silencieux. | 3 |
| ENF-CNC-003 | DOIT | L'arrêt propre borne la suppression des runtimes à 20 s puis rapporte chaque échec (journal `ERROR` + entrée `GuardEvent`). | [test] Test : faux Colab qui ne répond pas → arrêt en ≤ 22 s, `GuardEvent` `stop_failed` présent au redémarrage suivant. | 3 |
| ENF-CNC-004 | DOIT | Les canaux entre acteurs sont bornés ; un canal plein produit une erreur explicite, jamais une perte silencieuse. | [test] Test : remplissage du canal → erreur `Busy` remontée à l'appelant. | 1 |
| ENF-CNC-005 | DOIT | Aucun appel SQLite, coffre, ni I/O fichier bloquante n'est fait sur un thread de l'exécuteur `tokio`. | [ci] Lint `clippy` (`disallowed_methods` sur les API bloquantes connues) ; test : faux coffre qui bloque 60 s → la latence IPC p95 reste dans ENF-PERF-004 ; test de charge pendant une écriture massive. **Mise en œuvre (2026-12-12)** : `disallowed_methods` dans `crates/app/clippy.toml` et `crates/cli/clippy.toml` (racines de composition : API `std::fs`, `Path::exists`/`metadata`/…, `std::thread::sleep`, `rusqlite::Connection::open`, et les fonctions bloquantes de `collabview-engine` et `collabview-store`) ; chaque usage légitime est regroupé dans un module `blocking` appelé par `spawn_blocking`, ou porte un `#[expect]` motivé (démarrage avant l'exécuteur). Les bibliothèques (`engine`, `store`, `auth`) gardent leurs fonctions bloquantes documentées « bloquant » et ne sont pas lintées. Test de charge : lectures de la base et réactivité de l'exécuteur mesurées pendant l'écriture de 100 Mio de sortie (`collabview-store`, `outputs.sqlite3` sur son fil d'écriture dédié). | 4 |
| ENF-CNC-006 | DOIT | **Instance unique** (objections A-04 et B-17) : un verrou de fichier exclusif dans le dossier de données (`instance.lock`, verrou de l'OS, libéré à la mort du processus) est pris par l'application et par toute commande de la CLI qui écrit (`login`, `logout`, `stop-all`, `export`, `delete-all`). Une seconde instance de l'application met la première au premier plan, puis se termine. Une commande CLI qui écrit, lancée pendant que l'application tourne, refuse de s'exécuter avec le message `APP_RUNNING` et le code de sortie 3. Deux exceptions : `doctor` (lecture seule, sans tâche de fond) et **`stop-all`**. Cette dernière est la voie d'arrêt d'urgence quand l'application est figée mais vivante (passe 2, R-6) : `delete` avec `allowMissing` est idempotent, et la commande n'écrit que l'état local des runtimes concernés, par des transactions SQLite courtes (mode WAL, `busy_timeout`). | [test] Test à deux processus : (a) deux lancements → un seul processus actif ; (b) `collabview-cli login` pendant que l'application tourne → code 3, coffre inchangé ; (c) `doctor` pendant que l'application tourne → code 0 ou 1 ; (d) application figée (processus suspendu) et `collabview-cli stop-all` → tous les runtimes `app` supprimés, états `stopped`, `GuardEvent` `emergency` ; à la reprise, l'application les voit `stopped` sans erreur. | 1 |

## 4. Gestion d'erreurs

**Principe** : fail-fast. Une erreur est soit traitée (relance bornée, documentée), soit remontée jusqu'à l'utilisateur. Jamais avalée.

- Un type d'erreur par crate (`thiserror`) : `ColabError`, `GatewayError`, `AuthError`, `VaultError`, `StoreError`, `UpdateError`, `DomainError`.
- Classement commun porté par chaque erreur : `kind` ∈ {`retryable`, `user_action`, `fatal`}.
- **Issue inconnue d'une exécution de contrôle** (ajout v0.6, suite au constat du 2026-12-11 (CONNAISSANCES) : coupures intermittentes de la WebSocket du noyau après `execute_request`, 04 §3.1 ; **choix de conception**) : variante `GatewayError::OutcomeUnknown`, code `AppError` `RUNTIME_EXEC_OUTCOME_UNKNOWN`. Elle est rendue par `exec_control` quand la connexion est coupée, ou que le délai expire, **après** l'envoi d'`execute_request` : la passerelle ne sait pas si le code a tourné (EXF-COL-007). Elle est distincte d'un échec (`Unreachable`, `Timeout`), qui ne vaut qu'**avant** l'envoi. Classement `fatal` : la couche de relance (ENF-COL-002) ne la rejoue jamais ; seul l'appelant décide d'un renvoi, après vérification par fichiers et pour une commande idempotente par construction (EXF-RUN-015). En pratique, le `RunWorker` la traite lui-même ; l'utilisateur ne voit que son issue (`launch_error` si la borne est épuisée).
- À la frontière IPC, conversion en `AppError` :

```ts
type AppError = {
  code: string;          // stable, ex. "COLAB_QUOTA_EXHAUSTED", "VAULT_UNAVAILABLE"
  messageKey: string;    // clé i18n
  params: Record<string, string>;
  kind: "retryable" | "user_action" | "fatal";
  correlationId: string; // request_id ou run_id, visible et copiable dans l'UI
};
```

- **Registre des codes** : l'énuméré `ErrorCode` de `collabview-app` (`crates/app/src/error.rs`) contient tous les codes rendus par les crates livrées (vérifié par test, ENF-ERR-002) ; les types TypeScript en sont générés (EXF-IPC-003). Codes propres à l'application (ajout du 2026-12-11, lot 2a) :
  - `LOGIN_NOT_STARTED` (`user_action`) : `open_external(google_authorize)` sans connexion en cours ;
  - `OPEN_EXTERNAL_FAILED` (`retryable`) : le système n'a pas pu ouvrir l'URL ou le dossier ;
  - `DIALOG_FAILED` : le sélecteur natif n'a pas pu s'ouvrir, ou a rendu un chemin non Unicode (jamais altéré) ;
  - `IPC_REJECTED` (`fatal`) : appel rejeté par Tauri avant la commande (permission, commande inconnue) ; construit par l'interface quand le rejet n'est pas un `AppError`, jamais remplacé par une valeur par défaut ;
  - `TEST_BUILD` : mode permanent de l'artefact « release instrumenté » (bandeau « build de test », ENF-TST-010) ;
  - `APP_STATE_POISONED` (`fatal`) : état partagé de l'application inutilisable (verrou empoisonné par une panique) ; aucune reprise silencieuse.
- Codes ajoutés au lot 2b-2a (2026-12-11) :
  - `TEST_BUILD_NO_SERVICES` (`fatal`) : artefact instrumenté lancé sans `--test-*` ; il démarre sans service réseau ni coffre, et les commandes qui en ont besoin rendent ce code (ENF-TST-010) ;
  - `NOT_CONNECTED` (`user_action`) et `REAUTH_REQUIRED` (`user_action`) : appel à Colab sans connexion, ou après `invalid_grant` (`AuthError` de `collabview-core`, qui n'avait pas de code) ;
  - `COLAB_SETUP` (`fatal`) : client Colab impossible à construire (TLS, garde réseau) ;
  - `LOCAL_OFFSET_UNKNOWN` (`fatal`) : décalage horaire du système illisible, « jour local » de `usage_summary` incalculable ;
  - `UNREGISTERED_ERROR` (`fatal`) : code rendu par une crate mais absent du registre ; défaut du programme (le test ENF-ERR-002 l'interdit), jamais remplacé par un code voisin.
- Codes ajoutés au jalon 3 (liste validée le 2026-12-12 ; la spécification ne nommait jusque-là que `MAX_RUNTIMES`, `DB_TOO_NEW`, `PROJECT_NAME_TAKEN`) :
  - pilotage (`PilotError` de `collabview-engine`) : `FULL_SCOPE_REQUIRED`, `NOT_ELIGIBLE`, `DAILY_CAP_REACHED`, `UNKNOWN_SPEC`, `NOT_CONFIRMED` (confirmation native refusée), `CONFIRM_UNAVAILABLE` (boîte native impossible : jamais une acceptation supposée), `RUNTIME_UNKNOWN`, `RUNTIME_NOT_ACTIVE`, `NO_COUNTDOWN`, `COUNTDOWN_NEEDS_CAP_RAISE`, `CREATE_REQUEST_EXPIRED`, `PILOT_BUSY`, `PILOT_STOPPED`, `CANCELLED_BY_EMERGENCY`, `STOP_FAILED` (résultat d'un runtime dans `StopReport`) ;
  - application : `PILOT_UNAVAILABLE` (pilotage non démarré), et les modes dégradés `STORE_WRITE_FAILED`, `GUARDS_BLIND`, `RUNTIME_DISCOVERED`, `UNKNOWN_RATE_ACTIVE`, `UNKNOWN_RUN_ACTIVE` (EXF-RTM-010, paramètre `runtime_id`, depuis le 2026-12-12), `UNKNOWN_RUN_SCAN_FAILED` (EXF-RTM-010, lecture des runs en échec sur un runtime dont l'arrêt à l'inactivité reste suspendu, paramètre `runtime_id`, décision du 2026-12-12), `CLOSURE_COST` (EXF-RTM-031), `COLAB_RATE_LIMITED` (ENF-RES-011, paramètre `next_attempt`) et `RUNTIME_UNREACHABLE` (ENF-RES-012, paramètre `runtime_id`), ces deux derniers en bandeau depuis le 2026-12-12 (code déjà au registre) ;
  - base (`StoreError` de `collabview-core`) : `NOT_FOUND`, `DB_CORRUPT`, `DB_LOCKED`, `DB_READ_ONLY`, `DB_DISK_FULL`, `DB_BUSY`, `DB_CLOSED`, `DB_IO`, `DB_INVALID_VALUE`, `DB_CONSTRAINT`, `DB_ERROR` ; une base inutilisable à l'ouverture désactive le pilotage, explicitement (bandeau du code), sans fichier recréé ; une base en lecture seule le démarre en mode dégradé (`DB_READ_ONLY`, 06 §2) ; `DB_CLOSED` après la fermeture de la base à la sortie ;
  - identifiant d'installation (EXF-DAT-008) : `INSTALLATION_ID_IO`, `INSTALLATION_ID_INVALID` (fichier jamais remplacé), `INSTALLATION_ID_RESET` (bandeau : nouvel identifiant alors que des données existaient).
- Codes ajoutés au jalon 4 (décision du 2026-12-12, projets et prompts, [07](07-projets-prompts-execution.md)) : `NO_EXECUTOR` et `INPUT_CHANGED` (nommés par la spécification ; `INPUT_CHANGED` porte `project_file_id` et `reason` ∈ {`modified`, `missing`, `unreadable`}, jamais le chemin), `OUTPUT_DIR_MISSING` (projet sans dossier de sortie, EXF-PRJ-003), `ITEM_ARCHIVED` (prompt ou projet archivé, non lançable), `RUNS_NOT_AVAILABLE` (runs livrés au jalon 5 : « Lancer » reste désactivé au jalon 4), `DIFF_TOO_LARGE` (comparaison au-delà de la borne, paramètre `max`), `PROMPT_TITLE_TAKEN` (titre de prompt déjà utilisé dans le projet, à la création ou à la duplication ; variante `PromptTitleTaken` de `StoreError`), tous `user_action`.
- Codes ajoutés au jalon 4, lot B (décision du 2026-12-12, données locales, [03](03-domaine-donnees.md) §7, [10](10-resilience-observabilite.md) §1) : `CLOCK_SKEW_TOO_LARGE` (jeton court expiré dès sa réception, encore après une seule nouvelle tentative, ENF-RES-013, `user_action`), `OUTPUT_LOST` (bandeau : sorties perdues, `outputs.sqlite3` absent ou recréé après corruption ; paramètres `cause` ∈ {`missing`, `corrupt`} et `runs`, EXF-DAT-026, EXF-DAT-027), `MAINTENANCE_FAILED` (bandeau : tâche de maintenance en échec ; paramètres `task` et `error_code`), `RECOVERY_NOT_NEEDED` et `NO_BACKUP` (récupération d'une base non corrompue, restauration sans sauvegarde, ENF-RES-006, `user_action`), `RUNTIMES_ACTIVE` (suppression des données refusée tant qu'un runtime `app` est actif, paramètre `count`, EXF-DAT-024, `user_action`), `DATA_DELETE_FAILED` (plan de suppression impossible à préparer, `fatal`). Code propre à la CLI, hors registre `ErrorCode` (jamais rendu par l'application ni à l'IPC ; décision du 2026-12-12) : `DB_MIGRATION_REQUIRED` (`delete-all` refusé, code de sortie 2 : base lisible d'un schéma plus ancien que la CLI, « lancez l'application une fois pour mettre la base à jour, puis recommencez » ; [03](03-domaine-donnees.md) §7). Ajouté le 2026-12-12 (revue du lot B, décision A) : `DATA_DELETE_IN_PROGRESS` (`runtime_create` refusé avant toute confirmation : suppression des données engagée, après sa confirmation, ou faite ; [03](03-domaine-donnees.md) §7, `user_action`).
- Code ajouté au jalon 5, lot D (2026-12-12, [07](07-projets-prompts-execution.md) §4.3) : `EXECUTOR_PARAM_MISSING` (exécuteur d'un prompt `text` avec un paramètre requis sans valeur par défaut, décision n° 6 ; paramètre `param` ; `user_action`). `RUNS_NOT_AVAILABLE` change de sens : ce n'est plus une raison de non-lancement, c'est la réponse de `run_start` à un lancement valide tant que le moteur d'exécution (lot B) n'est pas livré (`fatal`).
- Codes ajoutés au jalon 5, lot A0 (décisions du 2026-12-12, [04](04-integration-colab.md) §3, [07](07-projets-prompts-execution.md) §4.2) : `INPUT_TOO_LARGE` (nommé par EXF-COL-012 ; entrée au-delà de `runs.max_input_file_gib`, paramètres `project_file_id`, `size_bytes`, `max_bytes`, jamais le chemin ; `user_action`) ; variantes de `GatewayError` : `RUNTIME_EXEC_OUTCOME_UNKNOWN` (`OutcomeUnknown`, ci-dessus, `fatal` : jamais relancé par la passerelle), `RUNTIME_KERNEL_NOT_FOUND` (`KernelNotFound` : poignée de main en 404, le noyau est recréé par l'appelant, rien n'a été envoyé ; `retryable`), `TRANSFER_LOCAL_IO` (`LocalTransfer` : source illisible, taille lue différente de l'annonce, écriture locale impossible ; `user_action`), `RUNTIME_OP_NOT_IMPLEMENTED` (`NotImplemented`, paramètre `operation` : opération de la session pas encore livrée, jamais une valeur feinte ; `fatal`, journal `ERROR`).
- Code ajouté au jalon 5, lot C (décision du 2026-12-12, [09](09-securite.md) §5) : `REMOTE_CLEANUP_FAILED` (bandeau de niveau `error` : suppression de `in/` ou `out/` d'un run d'un projet `sensitive` en échec sur le runtime, `GuardEvent` `remote_cleanup_failed` écrit ; paramètre `run_id` ; retiré par `AppServices::acknowledge_remote_cleanup_failure`).
- Code ajouté au jalon 5, lot C (revue du 2026-12-13, [07](07-projets-prompts-execution.md) §5, ENF-RES-005) : `OUTPUT_DISK_FULL` (`user_action` : espace libre du dossier de sortie inférieur à la taille à collecter + 10 % ; rien n'est téléchargé, run `failed`/`download_error` ; paramètres `needed_bytes`, `available_bytes` ; rendu par `RunCollection::refusal`).
- Code ajouté au jalon 5, lot C (2e revue du 2026-12-13, [07](07-projets-prompts-execution.md) §5) : `COLLECTION_IN_PROGRESS` (`retryable` : une autre opération sur les fichiers d'un run — collecte, reprise, « télécharger de nouveau », journal complet — est en cours dans l'application ; rien n'est touché, aucun verdict appliqué ; paramètre `run_id`).

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-ERR-001 | DOIT | Aucune erreur avalée : interdits `let _ = <Result>`, `.ok()` sans traitement, `unwrap`/`expect` hors tests et hors invariants prouvés commentés. | [test] `clippy` avec `unwrap_used`, `expect_used`, `let_underscore_must_use` en `deny` ; exceptions listées et justifiées. | 1 |
| ENF-ERR-002 | DOIT | Tout code d'erreur `AppError` a une traduction fr et en. | [test] Test : chaque variante de `code` a une clé dans `fr.json` et `en.json`. | 2 |
| ENF-ERR-003 | DOIT | Tout mode dégradé est explicite : journal `WARN`, bandeau visible dans l'UI, et état lisible par `doctor`. | [test] Test par mode dégradé listé dans [10](10-resilience-observabilite.md) §1. | 2 |
| ENF-ERR-004 | DOIT | Une panique est journalisée (`ERROR`, sans secret) par un hook avant la fin du processus. | [test] Test : panique provoquée en build de test → entrée de journal présente. | 1 |

## 5. Configuration

**Choix de conception** : fichier TOML dans le dossier de configuration de l'OS (crate `directories`), surcharges par variables d'environnement préfixées `COLLABVIEW_`. Aucun secret dans la configuration.

```toml'
schema_version = 1
[oauth]
client_id = ""                 # fourni par l'utilisateur (voir 05 §2)
scopes = "full"                # "full" | "readonly"
testing_project = false        # déclaré par l'utilisateur (EXF-AUTH-012)
[runtimes]
max_app_runtimes = 1           # EXF-RTM-007
creation_timeout_min = 15      # opération de création (ENF-COL-004)
startup_timeout_min = 10       # Jupyter prêt après l'opération (06 §2)
burst_max_creations = 3        # EXF-RTM-011 : au-delà, confirmation (1–10)
burst_window_min = 10          # EXF-RTM-011 : fenêtre en minutes (1–60)
[guards]
idle_timeout_min = 30
session_cap_cu = 10.0
daily_cap_cu = 30.0
expensive_accelerators = ["A100", "G4", "H100"]
[rates]                        # CU/h estimés, modifiables ; défauts en 06 §3
T4 = 1.24
[runs]
max_parallel_per_runtime = 1   # EXF-RUN-007
max_input_file_gib = 4         # EXF-COL-012 ; bornes 1–1024 (décision du 2026-12-12), hors bornes → CONFIG_INVALID
[retention]
run_output_days = 180
run_output_max_mib = 10        # EXF-DAT-020
total_output_max_gib = 2       # EXF-DAT-025
[logging]
level = "info"
[updates]
enabled = false                # opt-in (ENF-PRIV-002)

# Ce fichier est la liste exhaustive des clés en v1 : toute autre clé est refusée (EXF-CFG-002).
```

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-CFG-001 | DOIT | La configuration est validée au démarrage ; une valeur invalide arrête le démarrage du service concerné avec un message qui nomme la clé et la règle. | [test] Test : `idle_timeout_min = -1` → erreur `CONFIG_INVALID` citant `guards.idle_timeout_min`. | 1 |
| EXF-CFG-002 | DOIT | Une clé inconnue est refusée (pas d'ignorance silencieuse d'une faute de frappe). | [test] Test : clé `idle_timout_min` → erreur. | 1 |
| EXF-CFG-003 | DEVRAIT | Une variable `COLLABVIEW_*` surcharge la clé correspondante ; la source effective de chaque valeur est visible dans `doctor`. | [test] Test : `COLLABVIEW_GUARDS__IDLE_TIMEOUT_MIN=5` → `doctor` affiche 5 (source : env). | 1 |
| EXF-CFG-004 | DOIT | Un fichier absent est créé avec les valeurs par défaut documentées ; un fichier illisible n'est jamais écrasé. | [test] Test : fichier corrompu → erreur, fichier inchangé (empreinte identique). | 1 |
| EXF-CFG-005 | DOIT | Les modifications faites dans l'écran Paramètres sont écrites de façon atomique (fichier temporaire + renommage). | [test] Test : interruption simulée entre écriture et renommage → ancien fichier intact. | 2 |
