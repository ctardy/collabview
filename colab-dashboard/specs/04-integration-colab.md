# 04 — Intégration Colab

## 1. Sources et statut des faits

| Source | Statut |
|---|---|
| Documents de découverte `https://colaboratory.googleapis.com/$discovery/rest?version=v1beta` et `?version=v1`, révision `20261210`, consultés le 2026-12-11 | **Fait sourcé** (contrat machine) |
| Référence REST https://developers.google.com/colab/api/reference/rest | Fait sourcé |
| Référence MCP https://developers.google.com/colab/api/reference/mcp | Fait sourcé **pour les outils MCP** ; transposé au REST/Jupyter seulement quand c'est dit explicitement ci-dessous |
| API REST Jupyter Server https://jupyter-server.readthedocs.io/en/stable/developers/rest-api.html (citée par la ressource `Runtime`) | Fait sourcé (standard Jupyter) ; comportement réel du proxy Colab **constaté en partie** le 2026-12-11 (§3), le reste **À VÉRIFIER (jalon 0)** |
| Essais réels de l'étape 0 : [`../CONNAISSANCES.md`](../CONNAISSANCES.md) et [`../validation/jalon-0-resultats.md`](../validation/jalon-0-resultats.md) | **Constat** (observé sur un compte, non contractuel) : daté, peut changer sans préavis ; prime sur une hypothèse de cette spec, pas sur le contrat épinglé |

Une copie des deux documents de découverte est **épinglée** dans le dépôt (`crates/colab-api/contract/`) avec sa révision et son empreinte SHA-256. Les types Rust du client correspondent à cette copie.

## 2. Contrat des appels REST utilisés

Base `https://colaboratory.googleapis.com`. En-tête `Authorization: Bearer <jeton d'accès>`. Scopes déclarés par l'API : `https://www.googleapis.com/auth/colaboratory` (lecture/écriture) et `https://www.googleapis.com/auth/colaboratory.readonly` (lecture).

| Opération (port `ColabControl`) | Méthode et chemin | Scope minimal | Corps / paramètres | Réponse |
|---|---|---|---|---|
| `get_subscription` | `GET /v1beta/subscription` | readonly | — | `Subscription {name, tier}` |
| `list_runtime_specs` | `GET /v1beta/runtimespecs` | readonly | — | `{runtimeSpecs: [{key: {variant, accelerator, shape}, eligible}]}` ; `eligible` **absent** = non éligible (constaté le 2026-12-11 pour H100, CONNAISSANCES : booléen `false` omis en JSON proto3) |
| `create_runtime` | `POST /v1beta/runtimes?runtimeId=<id>&requestId=<uuid4>` | full | `Runtime {runtimeSpec: Key, version?}` | `Operation {name, done, error?, response?, metadata?}` |
| `wait_operation` | `GET /v1/{name=operations/*}:wait?timeout=<durée>` puis, si besoin, `GET /v1/{name=operations/**}` | readonly | — | `Operation` |
| `get_runtime` | `GET /v1beta/runtimes/{id}` | readonly | — | `Runtime {name, runtimeSpec, version, connectionInfo {url, token, expireTime}}` |
| `list_runtimes` | `GET /v1beta/runtimes` | readonly | aucun paramètre de pagination dans le contrat ; une réponse portant un `nextPageToken` non vide (hors contrat) est refusée comme non conforme (ENF-RES-010), jamais lue comme une liste complète (décision du 2026-12-11) | `{runtimes: [Runtime]}` ; sans runtime, la réponse est `{}` : champ absent = liste vide (constaté le 2026-12-11, CONNAISSANCES) |
| `delete_runtime` | `DELETE /v1beta/runtimes/{id}?allowMissing=true` | full | — | `Empty` |

Faits du contrat qui structurent la conception :
- `create` renvoie une **opération longue** ; `:wait` est « au mieux » et peut rendre la main avant la fin : on boucle jusqu'à `done = true` ou délai global.
- `create` est **idempotent seulement si `requestId` (UUID4) est fourni** : l'application le fournit toujours et le stocke avant l'appel.
- Si `runtimeId` existe déjà pour l'utilisateur, l'opération se termine avec `ALREADY_EXISTS` (code 6).
- Un refus de création renvoie `FAILED_PRECONDITION` (code 9) avec une raison précise dans `ErrorInfo` (dans `Operation.error.details`). La référence MCP cite comme causes : pas de capacité d'accélérateur, quota épuisé, trop de runtimes actifs. Les valeurs exactes de `ErrorInfo.reason` ne sont pas documentées : une seule est connue à ce jour (ci-dessous), les autres restent **À VÉRIFIER (jalon 0)**. Conséquence : pour une raison inconnue, l'interface affiche `reason` et `message` (masqué, voir ci-dessous) tels quels ; aucun message n'est inventé.
- **`NO_RUNTIMES`** (constaté le 2026-12-11, CONNAISSANCES ; essais CPU n°6 à 8) : opération `done` avec `error.code = 9`, `ErrorInfo.reason = "NO_RUNTIMES"`, domaine `colaboratory.googleapis.com`, message de la forme `CreateAssignment: assign quota exhausted (gaiaID=<chiffres> variant=DEFAULT): no backends available`. Le quota d'attribution est **bas et non publié** : environ 8 créations et suppressions de runtimes CPU en 10 min l'ont épuisé ; après environ 35 min de pause, **3 créations en 3 min** ont suffi à le refaire tomber. Sa fenêtre de reconstitution est **inconnue**. Conséquences : (a) le `message` contient un identifiant interne du compte (`gaiaID=<chiffres>`), masqué avant tout affichage ou journal (EXF-COL-001) ; (b) aucune relance automatique (ENF-COL-006) ; (c) réutiliser un runtime existant plutôt que d'en recréer, comme le recommande la référence de `runtimes.delete` (« Avoid deleting runtimes unless necessary. Reuse runtimes »).
- Durée de création constatée le 2026-12-11 (CONNAISSANCES, trois mesures) : environ **6,5 s** entre le POST et l'opération `done`, lue par `GET /v1/operations/{id}`. Les métadonnées de l'opération sont `google.colab.v1beta.CreateRuntimeMetadata` (`runtime: runtimes/<id>`) et sa réponse finale est le `Runtime` complet, `connectionInfo` compris. Le délai global de 15 min (ENF-COL-004) reste un plafond pour le pire cas.
- Quotas : « requests-per-minute-per-project » et « requests-per-minute-per-user » sur l'API ; la limite par utilisateur n'est ni affichée ni modifiable. Valeurs chiffrées : **À VÉRIFIER (jalon 0)** dans la console du projet Google Cloud (non relevées au 2026-12-11). Ce quota de requêtes est distinct du quota d'attribution de machines (`NO_RUNTIMES`, ci-dessus).
- `delete` est irréversible ; avec `allowMissing=true`, un runtime déjà absent n'est pas une erreur.
- Le jeton court de `connectionInfo` doit être rafraîchi par `get_runtime` à l'approche de `expireTime`. La référence MCP indique une durée d'environ une heure et qu'un jeton absent ou expiré donne **404** sur le runtime. Constaté le 2026-12-11 (CONNAISSANCES) : `expireTime` vaut environ création + 1 h, et **chaque** `get` ou `list` renvoie un **nouveau** jeton ; la réponse de création, de `get` et de `list` contient ce jeton **en clair** (`connectionInfo.token`, un JWT). Il est donc masqué dans toute réponse journalisée ou enregistrée (clé `token` et motif JWT), y compris celle de `list_runtimes`.
- `connectionInfo.url` est décrite comme « authenticated URL » : elle est traitée comme un **secret** (jamais journalisée en entier). Hôte constaté le 2026-12-11 sur 8 créations (CONNAISSANCES) : `https://<sous-domaine>.<région>.prod.r.colab.dev`, avec une région **variable** d'une création à l'autre (`us-east1`, `us-central1` observées). Le sous-domaine identifie la machine : il est masqué dans les journaux, région comprise (forme journalisée : `[REDACTED].colab.dev`). La garde réseau du binaire publié n'admet que les URL de runtime HTTPS dont l'hôte est en `*.colab.dev`, sans figer la région (ENF-COL-011).
- Le solde de CU n'est pas exposé par l'API publique (constaté le 2026-12-11, CONNAISSANCES ; EXF-VAL-009) : le CLI officiel lit un point non documenté, que l'application n'utilise pas (ADR-005). La consommation reste **estimée** ([06](06-runtimes-couts.md)).

## 3. Contrat Jupyter utilisé sur le runtime (port `RuntimeSession`)

Toutes les requêtes portent `X-Colab-Runtime-Proxy-Token: <connectionInfo.token>` (fait sourcé, schéma `ConnectionInfo`).

Racine de l'API `contents` : la **racine du système de fichiers** (`/`), pas `/content` (constaté le 2026-12-11, CONNAISSANCES). Les chemins de l'application sont donc explicites et relatifs à cette racine, sans `/` initial, sous `content/collabview/...` ([07](07-projets-prompts-execution.md) §3). Noyau par défaut constaté : `python3`.

| Opération | Requête | Statut |
|---|---|---|
| Santé | `GET {url}/api/status` | standard Jupyter ; constaté le 2026-12-11 : 200 sur un runtime neuf, mais **500** après des coupures de WebSocket, avec l'ancien comme avec un nouveau jeton, alors qu'une exécution a réussi juste après (CONNAISSANCES, `diag-exec3`). Ce n'est **pas** un indicateur de santé suffisant à lui seul. |
| Envoi de fichier | `PUT {url}/api/contents/{chemin}` JSON `{type:"file", format:"base64", content, chunk}` ; morceaux `chunk = 1, 2, …` puis `-1` pour le dernier ; dossier parent préexistant | fait sourcé (référence MCP, `get_runtime`) ; constaté le 2026-12-11 : 201 ; `chunk: 1` sur un fichier existant l'**écrase**, les morceaux suivants (`2`, …, `-1`) **s'ajoutent** (CONNAISSANCES) |
| Création de dossier | `PUT {url}/api/contents/{chemin}` `{type:"directory"}` | standard Jupyter ; constaté le 2026-12-11 : 201 |
| Lecture | `GET {url}/files/{chemin}` avec `Range` | fait sourcé (référence MCP) ; constaté le 2026-12-11 : `Range: bytes=2-5` → **206** avec les octets demandés. Présence de l'en-tête `Content-Range` : **non relevée** (absente de la capture, **À VÉRIFIER**) ; le client ne s'appuie donc pas sur cet en-tête (EXF-COL-011). |
| Liste | `GET {url}/api/contents/{dossier}` | standard Jupyter ; constaté le 2026-12-11 sur la racine (`/`, avec `content`, `tmp`, etc.) |
| Suppression | `DELETE {url}/api/contents/{chemin}` | standard Jupyter ; **À VÉRIFIER** (non essayé au 2026-12-11) |
| Exécution de contrôle | noyau : `POST {url}/api/kernels`, puis WebSocket `{url}/api/kernels/{id}/channels`, `kernel_info_request` puis message `execute_request` | standard Jupyter ; connexion constatée le 2026-12-11, mais **WebSocket non fiable** (§3.1, EXF-COL-007) |

Formes du 404 du runtime, constatées le 2026-12-11 (CONNAISSANCES) : **fichier absent** = 404 avec le corps HTML de Jupyter ; **jeton du proxy invalide ou absent** = 404 avec un **corps vide**. Ce critère direct remplace l'appel de contrôle `GET /api/status` d'EXF-COL-006.

### 3.1 WebSocket du noyau (constats du 2026-12-11)

Constats (CONNAISSANCES, diagnostics `diag-ws`, `diag-exec` 1 à 5, essais CPU n°3, 7 et 9) :
- **Protocole** : seul le protocole JSON par défaut fonctionne ; le sous-protocole `v1.kernel.websocket.jupyter.org` est refusé (« Invalid WebSocket Header »). Le jeton passe en en-tête, en paramètre `colab-runtime-proxy-token`, ou les deux, avec ou sans `Origin`.
- **Démarrage du noyau** : une connexion ouverte juste après `POST /api/kernels` est coupée ; 3 s plus tard, tout fonctionne. `GET /api/kernels/{id}` reste en `execution_state: starting` (plus de 90 s) tant qu'aucun client WebSocket n'est connecté : l'état REST n'indique pas que le noyau est prêt. Le signal fiable est l'aller-retour `kernel_info_request` / `kernel_info_reply` (0,1 à 1,4 s), avec réessais.
- **Coupures pendant `execute_request`** : la connexion est coupée (« Connection to remote host was lost ») de façon **intermittente**, même juste après un `kernel_info` réussi sur la même connexion : 2 coupures sur 4 au diagnostic n°5 (une seule machine), 4 sur 4 à l'essai CPU n°9 (4 jetons neufs en 18 s), la plupart des essais des diagnostics 1 à 4. Le résultat ne dépend ni du jeton (neuf ou non), ni de la création du noyau par `/api/sessions` (1 essai), ni du délai depuis le démarrage de la machine. **Cause inconnue.**
- **Après une fermeture** de WebSocket, réussie ou coupée, `GET /api/kernels/{id}` répond **500** ; 5 s après une réussite, il répond 200 avec `execution_state: idle` et `connections: 0` (le noyau n'est pas tué par une exécution réussie). L'état du noyau quelques secondes après une **coupure** n'est pas établi.
- Une poignée de main a été refusée une fois (HTTP 404, corps vide) au milieu d'une série de connexions réussies.
- **Non établi : le code d'un `execute_request` suivi d'une coupure a-t-il tourné ? À CONFIRMER (diagnostic n°6).** Les règles ci-dessous sont sûres dans les deux cas.

Conséquences :
- La WebSocket du noyau est **non fiable** : aucune fonction ne repose sur une connexion unique ni longue ; une connexion neuve sert à **une** commande courte puis est fermée.
- Une coupure **avant** l'envoi d'`execute_request` (poignée de main, `kernel_info`) se réessaie avec une attente croissante, en nombre borné. Une coupure **après** l'envoi laisse l'issue **inconnue** : la passerelle ne renvoie **jamais** d'elle-même l'`execute_request` ; elle rend l'issue inconnue à l'appelant, qui vérifie par fichiers (API `contents`) et ne relance qu'une commande **idempotente par construction** (EXF-RUN-015).
- Un 500 de `GET /api/kernels/{id}` juste après une fermeture n'est pas une panne ; un 500 de `/api/status` non plus, à lui seul.

**Plan B documenté** si la WebSocket n'est pas utilisable : l'outil officiel `execute_code` du point d'accès MCP `https://colaboratory.googleapis.com/mcp` (API officielle, cible `runtime`). Le choix est fait **au jalon 0** et figé dans le code ; il n'y a **pas** de bascule automatique à l'exécution. État au 2026-12-11 : la WebSocket (protocole JSON) est utilisable mais coupée de façon intermittente ; les résultats de l'étape 0 jugent le plan B « non nécessaire à ce stade ». Le choix reste **ouvert** jusqu'au diagnostic n°6 (EXF-VAL-007, Q11).

L'exécution de contrôle ne sert qu'à de courtes commandes (lancer un processus) ; l'annulation passe par un fichier `cancel.request` (décision du 2026-12-12, [07](07-projets-prompts-execution.md) §4.1) ; le suivi d'une exécution passe par des lectures de fichiers (voir [07](07-projets-prompts-execution.md) §4).

**Noyau, décision du 2026-12-12 (jalon 5, lot A0, n° 9)** : **un noyau par runtime**, créé par `RuntimeSession::create_kernel` (`POST /api/kernels`), dont l'identifiant (`KernelId`) est gardé **en mémoire** par l'appelant (jamais en base) ; chaque `exec_control` ouvre une WebSocket neuve sur ce noyau. Si la poignée de main rend **404**, la passerelle rend `GatewayError::KernelNotFound` (rien n'a été envoyé) et l'appelant **recrée** le noyau puis rejoue la commande. La santé du noyau n'est **jamais** jugée par `GET /api/kernels/{id}` (500 normal après une fermeture de WebSocket, ci-dessus). Un 404 **à corps vide** de la poignée de main peut aussi signifier un jeton du proxy refusé (§3) : **décidé le 2026-12-12**, la passerelle rafraîchit d'abord le jeton court (EXF-COL-006, une seule nouvelle tentative) et ne conclut à `KernelNotFound` que si la poignée de main rend encore 404 avec le jeton neuf.

**Signatures figées au lot A0** ([02](02-architecture.md) §2) : `RuntimeSession::{make_dir, upload, download_range, delete, create_kernel, exec_control}`. Dans `collabview-colab`, `make_dir` et `delete` sont livrés ; `upload` (en flux, `UploadSource`), `download_range` (`DownloadSink`), `create_kernel` et `exec_control` rendent `RUNTIME_OP_NOT_IMPLEMENTED` jusqu'au lot qui les livre, sans aucune requête.

## 4. Erreurs

Le corps d'erreur Google suit `google.rpc.Status {code, message, details[ErrorInfo{reason, domain, metadata}]}` (fait sourcé, schémas `Status` et `ErrorInfo`).

| Situation | Classement | Comportement |
|---|---|---|
| HTTP 429 / `RESOURCE_EXHAUSTED` | `retryable` | Relance avec attente (§5). Référence MCP : « nothing was created ». |
| HTTP 400 `FAILED_PRECONDITION` sur création (ou dans `Operation.error`) | `user_action` | **Aucune relance automatique** (pas de course aux GPU). Message générique traduit (« Colab a refusé la création : pas de capacité, quota atteint ou trop de runtimes ; réessayez plus tard ou choisissez un autre type », d'après les causes citées par la référence MCP), avec `reason` et `message` (identifiants de compte masqués, EXF-COL-001) dans une zone repliable (EXF-UI-007). Bouton « Réessayer » désactivé 60 s. Raison `NO_RUNTIMES` (constatée le 2026-12-11, §2) : le message générique dit que Colab n'a pas de machine disponible pour l'instant (quota d'attribution épuisé, d'après le texte du `message`) et propose de réutiliser un runtime existant. |
| `ALREADY_EXISTS` sur création avec notre `runtimeId` | — | Traité comme succès idempotent : `get_runtime` puis suite normale. |
| HTTP 401 | `retryable` une fois | Rafraîchir le jeton OAuth (`TokenProvider::refresh_after_rejection` avec le jeton refusé, 02 §4), rejouer une fois ; second 401 → `reauth_required`. |
| HTTP 403 `PERMISSION_DENIED` | `user_action` | Message selon `ErrorInfo.reason` (ex. API non activée dans le projet) ; pas de relance. |
| HTTP 404 sur `get_runtime` | — | Runtime absent → `lost` (si non supprimé par nous). |
| HTTP 404 sur le runtime | — | Deux causes possibles : jeton court absent ou expiré (référence MCP), ou fichier absent (comportement standard de Jupyter). On les distingue par le corps (EXF-COL-006, constaté le 2026-12-11) : corps HTML de Jupyter → fichier absent (pas de rafraîchissement) ; corps vide → rafraîchir le jeton par `get_runtime` et rejouer une fois ; second 404 à corps vide → `unreachable`. |
| HTTP 500 sur `GET {url}/api/kernels/{id}` juste après la fermeture d'une WebSocket, ou sur `GET {url}/api/status` | — | Constaté le 2026-12-11 (§3, §3.1) : pas une panne à lui seul. Relecture après quelques secondes (5 s constatées suffisantes après une exécution réussie) ; seul un échec persistant, avec les relances de §5, rend le runtime `unreachable`. |
| Coupure de la WebSocket du noyau | — | Avant l'envoi d'`execute_request` : réessai borné (EXF-COL-007). Après : issue **inconnue**, jamais de renvoi automatique ; vérification par fichiers (EXF-RUN-015). |
| `DEADLINE_EXCEEDED` / délai réseau sur `create` | `retryable` | Ne pas recréer à l'aveugle : rejouer avec **le même `requestId`** (idempotent) ou interroger l'opération. |
| HTTP 500, 502, 503, 504, erreur réseau | `retryable` | Relance (§5) pour les appels idempotents uniquement : GET, DELETE `allowMissing`, POST avec `requestId`, et PUT de contenu **en une seule requête** (sans `chunk`). Un morceau d'envoi par morceaux n'est **jamais** rejoué seul, car un morceau reçu dont la réponse s'est perdue serait écrit deux fois. L'envoi entier recommence au morceau 1 (EXF-COL-014). |
| Réponse non conforme au contrat (JSON invalide, champ requis absent) | `fatal` | Erreur `COLAB_CONTRACT_VIOLATION`, journal `ERROR` avec la révision épinglée ; pas de valeur par défaut. |

## 5. Relances, délais

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-COL-001 | DOIT | Relances à attente exponentielle avec gigue complète : attente = aléa uniforme dans [0, min(60 s, 1 s × 2^n)], au plus 6 tentatives, échéance globale 5 min. L'en-tête `Retry-After`, s'il est présent, sert de minimum. | [test] Test de propriétés sur la fonction d'attente (bornes) ; test sur faux Colab : 429 ×3 puis 200 → succès, 4 appels. | 1 |
| ENF-COL-002 | DOIT | Seuls les appels idempotents (tableau §4) sont relancés. | [test] Test : 503 sur un appel non idempotent → aucune nouvelle tentative. | 1 |
| ENF-COL-003 | DOIT | Chaque relance est journalisée en `WARN` avec `request_id`, tentative, attente, code. L'épuisement des tentatives remonte une erreur visible. | [test] Test de journaux. | 1 |
| ENF-COL-004 | DOIT | Délais : connexion 10 s ; requête REST 30 s ; `:wait` 30 s par appel, création au total 15 min (configurable) ; morceau de transfert 120 s. | [test] Test avec faux Colab lent : chaque délai déclenche l'erreur `TIMEOUT` attendue. | 1 |
| ENF-COL-005 | DOIT | Au plus 4 requêtes REST Colab simultanées par application et un débit local de 30 requêtes/min hors création (limiteur à jetons), en attendant les quotas réels (**À VÉRIFIER (jalon 0)**, valeurs à ajuster). Le limiteur ne porte que sur l'API REST Colab, pas sur les requêtes au runtime. Les suppressions (urgence, garde-fou, utilisateur) passent par une file prioritaire : aucun jeton, et la prochaine place en vol, devant les requêtes qui attendent (EXF-CST-020). | [test] Test : 100 demandes simultanées → jamais plus de 4 en vol ; 1 000 lectures de `output.log` → aucun jeton du limiteur consommé. | 1 |
| ENF-COL-006 | DOIT | Aucun appel en boucle pour obtenir un GPU : une création refusée n'est jamais relancée automatiquement. | [test] Test : `FAILED_PRECONDITION` → un seul appel `create`. | 3 |

## 6. Client et jetons courts

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-COL-001 | DOIT | Le client couvre les 7 opérations REST du §2, typées d'après la copie épinglée du contrat. Constats du 2026-12-11 appliqués (CONNAISSANCES) : `eligible` absent = non éligible ; `{}` de `list_runtimes` = liste vide ; dans le `message` d'une erreur Google, chaque `gaiaID=<chiffres>` est masqué avant tout affichage, journal ou stockage. | [test] Tests de contrat sur faux Colab, un par opération et par cas d'erreur du §4 ; `runtimespecs` sans `eligible` → non éligible ; `runtimes` → `{}` → liste vide ; `NO_RUNTIMES` avec `gaiaID=123…` → `gaiaID=<masqué>` partout. | 1 |
| EXF-COL-002 | DOIT | Le `RuntimeSupervisor` rafraîchit le jeton court par `get_runtime` quand il reste moins de 10 min avant `expireTime` (ou moins de 20 % de sa durée si elle est plus courte), sans interrompre les transferts en cours (le nouveau jeton sert aux requêtes suivantes). | [test] Test avec horloge simulée : jeton de 60 min → rafraîchi à 50 min ; jeton déjà expiré → rafraîchi avant toute requête. | 2 |
| EXF-COL-003 | DOIT | Les jetons courts restent en mémoire uniquement (jamais en base ni dans le coffre). | [test] Test : recherche du jeton factice dans les journaux et le coffre → absent (jalon 2). **Partie base de données reportée au jalon 4** (décision du 2026-12-11 : aucune base avant SQLite, ADR-006) : au jalon 4, le même test cherche aussi le jeton dans la base. | 2 |
| EXF-COL-004 | DOIT | Valeur d'énumération inconnue reçue (nouveau `tier`, `variant`, `shape`) : conservée en `unknown(<brut>)`, affichée telle quelle, `WARN`. | [test] Test de contrat avec `VARIANT_QPU` → affiché « VARIANT_QPU ». | 2 |
| EXF-COL-006 | DOIT | Un 404 du runtime n'entraîne un rafraîchissement du jeton court que si son **corps est vide** (objection A-03). Critère direct constaté le 2026-12-11 par EXF-VAL-006 (CONNAISSANCES) : 404 à corps vide = jeton du proxy invalide ou absent ; 404 avec le corps HTML de Jupyter = fichier absent. Il remplace l'appel de contrôle `GET {url}/api/status` de la version précédente, comme celle-ci le prévoyait. | [test] Test faux Colab : fichier absent (404, corps HTML) → aucun `get_runtime`, aucun `GET /api/status` ; jeton expiré (404, corps vide) → `get_runtime` puis un seul rejeu. | 2 |
| EXF-COL-007 | DOIT | **Nouvelle (v0.6, constats du 2026-12-11).** Exécution de contrôle par la WebSocket du noyau (§3.1) : connexion **neuve** par commande, fermée ensuite ; protocole JSON par défaut, sans sous-protocole ; jeton en en-tête et en paramètre `colab-runtime-proxy-token` ; aller-retour `kernel_info_request` / `kernel_info_reply` avant tout `execute_request` (jamais d'attente de `idle` par l'API REST). Une coupure **avant** l'envoi d'`execute_request` est réessayée avec l'attente d'ENF-COL-001, en nombre borné. Une coupure **après** l'envoi n'est **jamais** suivie d'un renvoi par la passerelle : elle rend une erreur « issue inconnue », distincte d'un échec. | [test] Faux runtime : poignée de main coupée 2 fois puis acceptée → 3 connexions, 1 seul `execute_request` ; coupure après `execute_request` → erreur « issue inconnue », aucun second `execute_request` ; aucun `execute_request` sans `kernel_info_reply` préalable sur la même connexion ; requête de connexion sans sous-protocole, avec le jeton en en-tête et en paramètre. | 5 |
| EXF-COL-005 | DOIT | Une tâche CI hebdomadaire télécharge les documents de découverte et échoue si leur contenu diffère de la copie épinglée, avec le diff. | [ci] Exécution de la tâche sur une copie modifiée → échec avec diff. | 1 |

## 7. Transfert de fichiers

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-COL-010 | DOIT | Envoi par morceaux de 8 Mio de données brutes (≈ 10,7 Mo encodés en base64, sous la limite de 50 Mo par requête) avec `chunk` 1…n puis −1 ; fichier de moins de 8 Mio : une seule requête sans `chunk`. | [test] Test de contrat : fichier de 20 Mio → 3 requêtes, `chunk` = 1, 2, −1. | 5 |
| EXF-COL-011 | DOIT | Téléchargement par plages `Range` de 8 Mio vers un fichier `.part`, renommé seulement après vérification du SHA-256 ; reprise à l'octet près après coupure. Le proxy répond 206 à une requête `Range` (constaté le 2026-12-11) ; la présence de `Content-Range` n'étant pas établie (§3), le client contrôle la longueur du corps reçu par rapport à la plage demandée, sans dépendre de cet en-tête. | [test] Test : coupure au milieu → reprise sans retélécharger les plages complètes ; empreinte finale correcte ; réponse 206 sans `Content-Range` acceptée ; corps plus long que la plage demandée → erreur. | 5 |
| EXF-COL-012 | DOIT | Taille maximale par fichier d'entrée configurable (défaut 4 Gio) ; dépassement refusé avant tout envoi. | [test] Fichier de 4 Gio + 1 octet avec le défaut → refus `INPUT_TOO_LARGE` avant toute requête au runtime. | 5 |
| EXF-COL-013 | DOIT | Progression émise au plus toutes les 250 ms (octets transférés, total, débit). | [test] Faux Colab, transfert de 10 s → au plus 41 événements de progression, chacun avec octets, total et débit. | 5 |
| EXF-COL-014 | DOIT | Un envoi interrompu recommence au premier morceau (le protocole `chunk` ne permet pas la reprise partielle à notre connaissance) ; l'interruption est visible. `chunk = 1` sur un fichier existant l'**écrase** (constaté le 2026-12-11, EXF-VAL-006, CONNAISSANCES) : recommencer au morceau 1 repart donc d'un fichier vide. L'empreinte reste contrôlée sur le runtime avant exécution (EXF-RUN-011). | [test] Tests : coupure au morceau 2 → nouvel envoi complet, journal `WARN` ; réponse perdue au morceau 2 → aucun rejeu isolé du morceau, et un fichier final doublé serait détecté par EXF-RUN-011. | 5 |

Décision du 2026-12-12 (jalon 5, lot A0, n° 16) : **EXF-COL-012**, défaut **4 Gio** (`runs.max_input_file_gib`, bornes **1 à 1024 Gio**, hors bornes → `CONFIG_INVALID`), à revoir après l'essai réel ; dépassement → `INPUT_TOO_LARGE` (paramètres `project_file_id`, `size_bytes`, `max_bytes`), décidé sur la taille du fichier **sans le lire**, au recontrôle des entrées (`collabview_engine::inputs::verify`), donc avant toute requête au runtime. Preuve partielle livrée (`partial_col_012_*`) ; le critère complet (aucune requête au runtime) est prouvé avec le lancement.

## 8. Faux Colab, faux runtime, faux OAuth (`collabview-testkit`)

Serveur HTTP local (port éphémère, tests uniquement), piloté par l'horloge simulée.

- **REST** : les 7 opérations du §2, validées contre le contrat épinglé (ENF-COL-010).
- **Jupyter** : `status`, `contents` (avec `chunk`), `files` (avec `Range`), suppression, liste, noyau minimal. Il n'existe pas de contrat machine officiel pour le proxy : le **contrat Jupyter observé** (requêtes et réponses brutes anonymisées relevées au jalon 0, EXF-VAL-006/007) est épinglé dans `crates/colab-api/contract/jupyter-observed/`, et le faux runtime le respecte (ENF-COL-012).
- **Faux runtime** : une table de processus simulée. Il interprète les seuls extraits de contrôle du lanceur (07 §4) : lancement → `pid`/`pgid` fictifs ; écriture progressive de `output.log` selon un scénario ; `status.json` et `manifest.json` écrits à la fin ; « terminate » puis « kill » simulés, avec un processus qui peut ignorer « terminate ». Aucun vrai signal n'est envoyé, si bien que les tests passent aussi sous Windows. Le vrai lanceur Python est testé à part (ENF-COL-013).
- **Faux OAuth** : autorisation à redirection automatique vers l'adresse de bouclage, point de jeton (succès, `invalid_grant`, scopes partiels, lenteur), point de révocation (succès, échec).
- **Plan B MCP** : si le jalon 0 retient `execute_code`, le faux serveur implémente cet outil selon la référence MCP, et les mêmes tests de lancement et d'annulation tournent dessus.
- **Pannes scriptées** : 429, 401, 403, 404 (proxy à corps vide et fichier absent à corps HTML, constatés le 2026-12-11), 5xx, `NO_RUNTIMES` avec `gaiaID` dans le message, 500 de `/api/kernels/{id}` juste après une fermeture de WebSocket, poignée de main WebSocket refusée, coupure de WebSocket après `execute_request` **avec ou sans** exécution du code (les deux cas, tant que le diagnostic n°6 ne tranche pas), `FAILED_PRECONDITION` avec `ErrorInfo`, lenteur, coupure au milieu d'un flux, réponse perdue après réception, expiration du jeton court, disparition d'un runtime, runtime qui apparaît après un délai.

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-COL-010 | DOIT | Le faux Colab valide chaque requête reçue contre le contrat épinglé (méthode, chemin, paramètres, corps) et fait échouer le test sinon. | [test] Test : requête avec champ inconnu → test rouge. | 1 |
| ENF-COL-012 | DOIT | Le faux runtime rejoue le contrat Jupyter observé au jalon 0 ; un écart entre une requête du client et ce contrat fait échouer le test. | [test] Test : requête `PUT` sans `type` → test rouge. | 1 |
| ENF-COL-013 | DOIT | Le lanceur Python (`launcher.py`) a ses propres tests, exécutés sous Linux en CI avec CPython : vrais processus, signaux, durée maximale, manifestes et vérification des entrées. | [ci] Job CI Linux : arrêt sur dépassement de durée, empreinte d'entrée fausse → refus, processus qui ignore SIGTERM → tué. | 5 |
| ENF-COL-011 | DOIT | Aucun test automatisé ne contacte le vrai Colab. | [test] En build de test et dans l'artefact « release instrumenté » (ENF-TST-010), la fabrique du client HTTP refuse tout hôte autre que `127.0.0.1` pour le faux Colab ; dans le binaire publié, aucun hôte de substitution n'est possible : l'API n'est admise qu'à `https://colaboratory.googleapis.com/`, et une URL de runtime seulement en HTTPS avec un hôte en `*.colab.dev`, région non figée (forme constatée le 2026-12-11 : `<sous-domaine>.<région>.prod.r.colab.dev`). Un test le prouve pour chaque type de build. | 1 |
