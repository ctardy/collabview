# Étape 0 : résultats des essais réels

Compte de test : compte personnel du porteur du projet, abonnement Google payant. L'adresse et les identifiants ne sont pas consignés.
Outil : `outils/sonde_jalon0.py`, lecture seule, scope `colaboratory.readonly`.
Réponses brutes : conservées hors du dépôt, jetons masqués.

## Sonde en lecture seule du 2026-12-11, 14:56 (heure de Paris)

### EXF-VAL-001 : niveau d'abonnement
`GET v1beta/subscription` → `{"name": "subscription", "tier": "SUBSCRIPTION_TIER_PRO"}`

Constat : le compte est vu comme **Colab Pro**. L'abonnement souscrit n'est pas un abonnement Colab direct (voir `jalon-0-documentaire.md`, bonus : Google AI Pro donne 200 CU par mois).

### EXF-VAL-002 : types de runtime et éligibilité
`GET v1beta/runtimespecs` → 11 entrées.

| Variante | Accélérateur | Forme | `eligible` |
|---|---|---|---|
| CPU | NONE | HIGHMEM | true |
| CPU | NONE | STANDARD | true |
| GPU | T4 | STANDARD, HIGHMEM | true |
| GPU | L4 | STANDARD | true |
| GPU | A100 | STANDARD, HIGHMEM | true |
| GPU | G4 | STANDARD | true |
| GPU | H100 | STANDARD | **champ absent** |
| TPU | V5E1 | STANDARD | true |
| TPU | V6E1 | STANDARD | true |

Constats :
- Des GPU sont accessibles, donc le jalon 6 (recette image → 3D) n'est **pas bloqué** par les droits du compte (Q1).
- Pour H100, le champ `eligible` est **absent** de la réponse, pas `false`. En JSON proto3, un booléen à `false` est omis. Règle pour le client : un `eligible` absent vaut **non éligible**. À reporter dans 04.

### EXF-VAL-010 (en partie) : runtimes visibles
`GET v1beta/runtimes` → `{}` : aucun runtime actif, et un objet vide plutôt que `{"runtimes": []}`. Le client doit traiter l'absence du champ comme une liste vide. Reste à vérifier si un runtime ouvert dans le navigateur apparaît dans cette liste.

### EXF-VAL-013 : durée du jeton de rafraîchissement
Champs de la réponse de jeton : `access_token`, `expires_in` (3599), `refresh_token`, `refresh_token_expires_in` (**604799**, soit 7 jours moins 1 s), `scope`, `token_type`.

Constat : le champ **`refresh_token_expires_in`** existe et donne la durée réelle en mode Testing. L'application peut s'en servir pour EXF-AUTH-017 (prévenir avant l'expiration).

### EXF-VAL-003 (en partie) : secret client à l'échange du code
- Essai **sans** `client_secret`, avec PKCE S256, client « Desktop app » : **refusé**. Réponse : HTTP 400 `{"error": "invalid_request", "error_description": "client_secret is missing."}`.
- Essai **avec** `client_secret` : accepté.

Constat : **contrairement à la documentation**, qui marque le secret « Optional », le serveur de jetons l'exige pour ce client Desktop. L'application doit donc lire le `client_secret` du fichier client et l'envoyer. Pour un client Desktop, ce secret n'est pas confidentiel : Google le dit lui-même, « Desktop apps are public clients ». C'est sans effet sur le modèle de menaces, mais 05 doit le spécifier.

### Mise en place (EXF-VAL-003, partie procédure)
Procédure suivie : celle de `jalon-0-documentaire.md` §EXF-VAL-003. Observations :
- **Utilisateurs test** : sans l'ajout du compte dans *Audience > Test users*, Google bloque avec « Erreur 403 : access_denied » (l'application n'a pas terminé la procédure de validation). Google ne fait alors **aucune redirection** vers l'application : la sonde a attendu jusqu'à son délai de 300 s. L'application doit montrer clairement que la connexion peut se bloquer à cette étape, et offrir une annulation.
- Case « Use this client for an AI-powered agent » : laissée décochée. Elle concerne les clients qui utilisent les outils MCP de Google. Si le plan B MCP (EXF-VAL-007) est retenu, il faudra un client séparé.
- Aucun message d'allowlist ni de facturation obligatoire n'a été signalé à l'activation de l'API.

### EXF-VAL-004 : classification des scopes
Dans la console (*Data Access*), les deux scopes `colaboratory` et `colaboratory.readonly` sont marqués **sensibles** (« sensitive »), pas restreints.

Conséquence : une application publiée devra passer la vérification Google des scopes sensibles. L'évaluation de sécurité CASA, réservée aux scopes restreints, ne s'applique pas.

## Essais sur runtime CPU du 2026-12-11, entre 15:01 et 15:09 (heure de Paris)

Outil : `outils/sonde_runtime.py`, scope `colaboratory`, accordé par le porteur du projet le 2026-12-11 dans une enveloppe de 30 min CPU au plus. Six exécutions de la sonde et deux diagnostics (`diag-ws`, `diag-exec`), chacun sur une machine CPU STANDARD, **supprimée à chaque fois**, vérifié par `runtimes.list` vide. Chaque machine a vécu moins d'une minute.

### EXF-VAL-005 : création, durée, erreurs
- Durée entre le POST et l'opération `done` : 6,4 à 6,5 s, mesurée trois fois.
- Opération lue par `GET v1/operations/{id}`. Métadonnées `CreateRuntimeMetadata`. La réponse finale contient le `Runtime` avec `connectionInfo`.
- Erreur observée après 8 créations en environ 10 min : `error.code = 9`, `ErrorInfo.reason = "NO_RUNTIMES"`, message « assign quota exhausted (…) no backends available ». Le message contient un identifiant interne du compte, non consigné ici. Délai de levée : inconnu, à observer.
- Quotas visibles dans la console : **non relevés**, à faire.

### EXF-VAL-006 : Jupyter par le proxy
| Essai | Résultat |
|---|---|
| `GET /api/status` | 200 |
| `GET /api/kernelspecs` | défaut `python3` |
| Racine de `contents` | racine du système de fichiers (`/`), avec `content`, `tmp`, etc. |
| `PUT contents`, dossier | 201 |
| `PUT contents`, fichier texte | 201 |
| `chunk: 1` sur un fichier existant | 200, contenu **écrasé** (`BBBB`) |
| `chunk: 2` puis `chunk: -1` | **ajout** (`BBBBCCCCDDDD`) |
| `GET /files/...` avec `Range: bytes=2-5` | 206, contenu `BBCC`. En-tête `Content-Range` : **non relevé** (absent de la capture, à revérifier) |
| `GET /files/` d'un fichier absent | 404, corps HTML de Jupyter |
| Jeton du proxy invalide ou absent | 404, **corps vide** |

### EXF-VAL-007 : WebSocket du noyau
- Connexion réussie (101) avec le protocole JSON par défaut, une fois le noyau prêt. Le jeton peut être en en-tête, en paramètre `colab-runtime-proxy-token`, ou les deux ; `Origin` présent ou absent. Le sous-protocole `v1.kernel.websocket.jupyter.org` est refusé.
- Une connexion ouverte immédiatement après `POST /api/kernels` est coupée. L'état REST reste `starting` tant qu'aucun client n'est connecté. Signal fiable : un aller-retour `kernel_info` (prêt en 0,1 à 1,4 s), avec réessais.
- `execute_request` fonctionne dans `diag-exec`, mais pas encore dans la sonde complète : voir `../CONNAISSANCES.md`. **Point ouvert.**
- Plan B MCP : non nécessaire à ce stade.

### EXF-VAL-008 : processus détaché
**Non encore vérifié** : l'essai dépend de `execute_request` dans la sonde complète.

### EXF-VAL-010 : liste des runtimes
Un runtime créé par l'API apparaît dans `runtimes.list` pendant sa vie, et n'y est plus après suppression. Le cas d'un runtime ouvert dans le navigateur est **à faire**.

## Restent à faire
- EXF-VAL-005 : quotas dans la console, délai de levée de `NO_RUNTIMES`.
- EXF-VAL-007 / 008 : `execute_request` dans la sonde complète, puis survie du processus détaché.
- Essai T4 (10 min au plus) : présence du GPU.
- EXF-VAL-010 : runtime ouvert dans le navigateur.
- EXF-VAL-011 : observation de l'arrêt automatique (sans activité artificielle).
