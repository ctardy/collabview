# Colab Dashboard — Cahier des charges

Date : 2026-12-11
Statut : cadrage. Aucun code écrit. Les faits sur Google Colab viennent de la documentation publique et des README de projets tiers, lus mais **non testés**.

Document associé : [ANALYSE.md](ANALYSE.md) (comparatif des projets existants).

## 1. Vision

Une application **locale** qui joue pour Google Colab le rôle qu'Open WebUI joue pour Ollama : une interface unique pour utiliser des GPU Google à distance, voir ce que l'on consomme, et organiser son travail en projets et prompts.

Public visé : **n'importe qui** doit pouvoir l'installer **facilement** sur son poste **Windows, Linux ou macOS**, sans installer Python, Node ni d'autre environnement d'exécution. C'est ce qui justifie le choix de Rust (binaire natif unique par plateforme).

Objectif de qualité : **projet industriel**, c'est-à-dire fiable, testé, sécurisé, documenté, maintenable et livrable sous forme d'un binaire installable. Pas un prototype jetable.

**Ordre des objectifs (décidé le 2026-12-11)** : l'application est le **premier objectif** du projet. La figurine vient ensuite et sera construite **avec l'application** : produire une figurine imprimable à partir de photos (modèle 3D par image → 3D, modèles open source, puis impression 3D). L'application doit rester générique ; la figurine est son premier cas réel (jalon 6) et sert de recette de validation.

## 2. Fonctionnalités

### 2.1 Indispensables (v1)

1. **Connexion Google** (OAuth 2.0, voir §5), jetons stockés de façon sécurisée.
2. **Abonnement et crédits** : afficher le niveau d'abonnement (Free, Pro, Pro+) et, si une source fiable existe, le solde de compute units (CU) et le taux de consommation.
3. **GPU** : lister les types de runtime (CPU, T4, L4, A100, G4, H100, TPU), indiquer ceux auxquels le compte a droit, afficher le coût estimé en CU/h.
4. **Runtimes** : créer, voir l'état, arrêter un runtime ; arrêt automatique à l'inactivité ; plafond de CU par session.
5. **Projets** : un projet regroupe description, prompts enregistrés, scripts/notebooks, fichiers, historique des exécutions.
6. **Prompts** : bibliothèque par projet, modèles paramétrables, historique des réponses.
7. **Exécution** : lancer du code ou un prompt sur le runtime actif, suivre la sortie en direct, récupérer les fichiers produits.

### 2.2 Souhaitables (v2)

- Passerelle compatible OpenAI en local pour utiliser des LLM open source hébergés sur Colab depuis d'autres outils
- Recettes prêtes à l'emploi (chat LLM, image → 3D, génération d'images)
- Tableau de bord de coût par projet, par jour, par GPU
- Alertes (solde bas, runtime oublié)
- Sauvegarde/restauration vers Google Drive
- Serveur MCP pour que Claude Code pilote l'application

### 2.3 Hors périmètre

- Contourner les limites de Colab : pas de course aux GPU, pas de multi-comptes, pas de proxys, pas de keep-alive artificiel
- Héberger l'application sur Internet : usage local uniquement
- Utiliser Colab gratuit comme infrastructure continue

## 3. Ce que l'on sait de Colab

### 3.1 API officielle

Base : `https://colaboratory.googleapis.com` (REST v1beta et v1, plus un endpoint MCP `/mcp`).

| Besoin | Méthode | Notes |
|---|---|---|
| Abonnement | `GET /v1beta/subscription` | Retourne Free, Pro ou Pro+ |
| Liste des specs et droits | `GET /v1beta/runtimespecs` | Variante CPU/GPU/TPU, accélérateur, forme standard/highmem, et si l'utilisateur y est éligible |
| Créer un runtime | `POST /v1beta/runtimes` | Soumis à quota ; erreurs `RESOURCE_EXHAUSTED`, `FAILED_PRECONDITION` (pas de capacité, quota épuisé, trop de runtimes) |
| Lister / lire | `GET /v1beta/runtimes`, `GET /v1beta/runtimes/{id}` | `connectionInfo` : URL + jeton court (envoyé dans l'en-tête `X-Colab-Runtime-Proxy-Token`), à rafraîchir avant expiration |
| Supprimer | `DELETE /v1beta/runtimes/{id}` | Irréversible : fichiers et état perdus |
| Opérations | `GET /v1/operations/...` | Suivi des opérations longues |

Le runtime est un **serveur Jupyter** : exécution de code et fichiers passent par l'API Jupyter standard sur `connectionInfo.url`. Transfert de fichiers : téléchargement `GET {url}/files/{chemin}`, envoi `PUT {url}/api/contents/{chemin}`, 50 Mo par requête, par morceaux au-delà.

Limites d'exécution relevées : 600 s par appel d'exécution (le code continue), appels d'une même session sérialisés, sortie texte uniquement et tronquée si trop longue.

### 3.2 Ce qui n'est pas documenté (à vérifier par test)

- **Solde de CU et consommation** : non exposés par l'API REST ni MCP. Le CLI officiel les affiche via `colab usage`, mais on ne sait pas quel appel il utilise.
- **Scope OAuth** exact et obligation d'avoir son propre projet Google Cloud
- **Stabilité** de v1beta (aucune garantie écrite)
- **Quotas chiffrés** et limite de runtimes simultanés
- **Conditions d'utilisation** applicables à l'API
- **Droits du compte** : l'utilisateur a un abonnement Gemini, pas un abonnement Colab. Ce que cela donne côté Colab (GPU, crédits) est inconnu. À vérifier dans Colab (Exécution > Modifier le type d'exécution) et via `getSubscription`.

### 3.3 Outils officiels existants

- **Serveur MCP Colab** ([googlecolab/colab-mcp](https://github.com/googlecolab/colab-mcp)) : déjà installé dans Claude Code sur cette machine. Pilote un notebook ouvert dans le navigateur. Sous Windows il est lancé via `python -c "import colab_mcp; colab_mcp.main()"` car le lanceur `.exe` est bloqué par une stratégie de contrôle d'application (erreur 4551).
- **CLI Colab** ([googlecolab/google-colab-cli](https://github.com/googlecolab/google-colab-cli)) : Linux et macOS seulement selon son README. Commandes utiles : `colab usage`, `colab new --gpu`, `colab status`, `colab sessions`.

## 4. Architecture proposée

### 4.1 Choix technologiques

| Couche | Choix | Raison |
|---|---|---|
| Langage | **Rust** | Binaire natif unique par plateforme (Windows, Linux, macOS), installation simple pour tout utilisateur, sûreté mémoire, aucune dépendance d'exécution |
| Application | **Tauri 2** (fenêtre de bureau, webview du système) + `tokio` | Vraie application et vrais installateurs sur les 3 systèmes ; pas de serveur HTTP local permanent en v1 |
| Client HTTP | `reqwest` (rustls) | |
| OAuth | crate `oauth2` (PKCE) | |
| Stockage des secrets | Coffre du système via la crate `keyring` : Gestionnaire d'identification Windows, Trousseau macOS, Secret Service (GNOME Keyring / KWallet) sous Linux | Pas de jeton en clair sur disque |
| Base de données | SQLite via `sqlx` ou `rusqlite`, migrations versionnées | Projets, prompts, historique, coûts |
| Interface | TypeScript **sans framework**, construit avec Vite, intégré au binaire par Tauri | Peu de dépendances npm ; aucune installation côté utilisateur |
| Temps réel | Événements Tauri (commandes IPC + `emit`) pour les sorties et l'état des runtimes | Pas de port réseau |
| Mise à jour | Outil maison **comme LockNote** : archive + `SHA256SUMS.txt` signé Ed25519 (`ed25519-dalek`). Le plugin updater de Tauri n'est **pas** utilisé | Une seule clé et un seul circuit de release |
| Journalisation | `tracing`, secrets masqués | |
| Configuration | Fichier TOML + variables d'environnement | |

Règles Tauri (décidées le 2026-12-11) :
- **Connexion Google dans le navigateur du système** (plugin `opener`), jamais dans la fenêtre Tauri : Google refuse OAuth dans une webview intégrée (`disallowed_useragent`). Le port de retour 127.0.0.1 n'est ouvert que pendant la connexion.
- **Sécurité de l'interface** : capabilities Tauri minimales et CSP stricte. La sortie du code exécuté sur Colab est affichée comme texte non fiable, jamais interprétée en HTML.
- **Signature Windows** : `bundle.windows.signCommand` appelle Azure Artifact Signing, comme LockNote.
- **Linux** : WebKitGTK 4.1, donc Ubuntu 22.04 ou équivalent au minimum. Le risque d'écran blanc avec Nvidia sous Wayland (`WEBKIT_DISABLE_DMABUF_RENDERER=1`) est à documenter dans le guide d'installation. Ce point vient du relecteur et n'est pas vérifié.
- **Windows** : WebView2 est présent sur Windows 11 ; l'installateur NSIS l'installe au besoin (avec Internet).
- **macOS** : non signé pour l'instant, donc installation peu commode (Réglages > Confidentialité et sécurité). Pour la rendre « facile », il faudra un compte Apple Developer et la notarisation : à décider plus tard.
- **CI** : runners Windows, Linux et macOS.
- **v2** (passerelle compatible OpenAI) : ce sera le premier port permanent ; filtrage de l'en-tête Host et jeton obligatoire. Le serveur MCP passe par stdio, sans port.

### 4.2 Modules

```
colab-dashboard/
  crates/
    core/         domaine : projets, prompts, runs, coûts (sans I/O)
    colab-api/    client typé de l'API Colab (REST + Jupyter), mockable
    auth/         OAuth PKCE, rafraîchissement, stockage des jetons
    store/        SQLite, migrations
    app/          Tauri : commandes IPC, événements, fenêtre (src-tauri)
    updater/      mise à jour vérifiée (SHA256SUMS + Ed25519), comme LockNote
    cli/          commandes en ligne (diagnostic, connexion, export)
  ui/             interface TypeScript + Vite (sans framework)
  docs/           architecture, décisions (ADR), guide utilisateur
  tests/          intégration, bout en bout avec Colab simulé
```

Principe : `core` ne dépend d'aucun service externe ; `colab-api` est derrière un trait pour pouvoir tester avec un faux Colab sans consommer de crédits.

### 4.3 Modèle de données (esquisse)

- `project` : id, nom, description, créé le
- `prompt` : id, projet, titre, contenu, paramètres, version
- `run` : id, projet, prompt, runtime, GPU, début, fin, CU estimés, statut, sortie
- `runtime_session` : id, spec, créé le, arrêté le, motif d'arrêt
- `usage_sample` : horodatage, solde, taux (si disponible)
- `artifact` : id, run, chemin, taille, empreinte

### 4.4 Référence interne : LockNote

LockNote (https://github.com/ctardy/LockNote, Rust, v2.7.0) est une application du porteur du projet déjà livrée selon ce modèle. Relevé du 2026-12-11, en lecture seule :

- **Différence majeure** : LockNote est **Windows uniquement** (interface `native-windows-gui`, description « for Windows » dans `Cargo.toml`, CI et release sur `windows-latest`). Colab Dashboard doit être **multiplateforme** : on ne reprend ni l'interface ni les dépendances propres à Windows (`clipboard-win`, GDI).
- **À reprendre** :
  - Chaîne de release (`.github/workflows/release.yml`) : build sur tag, signature Authenticode via **Azure Artifact Signing** (`azure/artifact-signing-action`), vérification de la signature avant empaquetage (« never package an unsigned exe »), `SHA256SUMS.txt` signé en **Ed25519** avec auto-contrôle, publication par `softprops/action-gh-release` (un asset manquant fait échouer la release).
  - **Mise à jour automatique** : le client télécharge l'archive et vérifie `SHA256SUMS.txt` et sa signature Ed25519 (`ed25519-dalek`, `ureq` avec `platform-verifier`).
  - Pour un code source non public, un **dépôt public de releases** à part permet à l'outil de mise à jour de télécharger sans authentification.
  - Organisation du dépôt : `CHANGELOG.md`, `CONTRIBUTING.md`, `SECURITY.md`, README en anglais et en français, `docs/SPEC.md`, `docs/releasing.md`, `docs/release-signing-setup.md`, scripts `build`, `test`, `sign`, binaire CLI à côté de l'application.
  - Pratique des dépendances : les fonctionnalités par défaut sont désactivées, et la raison de chaque dépendance est commentée dans `Cargo.toml`.
- **À ajouter par rapport à LockNote** : une matrice de build Linux/macOS (x86_64 et arm64), la signature et la notarisation Apple, des paquets Linux (`.deb`/AppImage), et une interface multiplateforme (page web servie par le binaire, ou Tauri, voir décision 4).

## 5. Authentification Google

Flux OAuth 2.0 « application de bureau » avec **PKCE**, dans l'esprit de `gcloud auth login`.

1. L'application génère le défi PKCE et affiche (ou ouvre) une **URL de connexion** Google.
2. L'utilisateur s'identifie et accepte dans n'importe quel navigateur.
3. Google redirige vers `http://127.0.0.1:<port>/callback?code=...`.
4. **Mode automatique** : l'application écoute ce port et récupère le code.
5. **Mode manuel (copier-coller)** : si le navigateur est sur une autre machine, la page de redirection échoue ; l'utilisateur copie l'URL complète (ou le code) depuis la barre d'adresse et la colle dans l'application.
6. Échange du code contre jeton d'accès + jeton de rafraîchissement, stockés dans le coffre du système (Windows, macOS ou Linux, voir §4.1).

Remarques :
- L'ancien mode « code affiché à copier » (OOB) est supprimé par Google ; le mode manuel ci-dessus le remplace.
- Le flux « appareil » (code court sur google.com/device) n'accepte qu'une liste restreinte de scopes ; non retenu tant que le scope Colab n'est pas confirmé compatible.
- **Client OAuth à nous** (projet Google Cloud, type Desktop). Ne pas réutiliser l'identifiant public d'un autre outil.
- Une appli OAuth externe en mode « test » voit, à notre connaissance, son jeton de rafraîchissement expirer après 7 jours : prévoir la reconnexion ou la vérification de l'application. À valider.
- Paramètre `state` vérifié, port aléatoire, délai d'attente, jamais de jeton dans les journaux.

## 6. Exigences non fonctionnelles (« industriel »)

- **Sécurité** : écoute locale uniquement ; secrets hors disque en clair ; masquage dans les journaux ; en-têtes de sécurité et CSP stricte et capabilities Tauri minimales ; dépendances auditées (`cargo audit`, `cargo deny`) ; pas de tunnel public.
- **Maîtrise des coûts** : arrêt à l'inactivité, plafond de CU par session et par jour, confirmation avant GPU coûteux (A100, G4, H100), bouton d'arrêt d'urgence, réconciliation périodique des runtimes réellement actifs.
- **Fiabilité** : relances avec attente exponentielle sur `RESOURCE_EXHAUSTED`, reprise après perte de connexion, états explicites (en démarrage, actif, expiré, arrêté), aucune fuite de runtime orphelin.
- **Tests** : unitaires sur `core`, tests de contrat sur le client Colab avec serveur simulé, tests d'intégration, un test manuel documenté contre le vrai Colab, couverture mesurée.
- **Qualité** : `cargo fmt`, `clippy` sans avertissement, CI (GitHub Actions) sous Windows, Linux et macOS.
- **Observabilité** : journaux structurés, page de diagnostic (`doctor`) qui vérifie connexion, abonnement, API, stockage.
- **Livraison et installation** : installation facile pour un utilisateur non technique sur les trois systèmes. Paquets produits par la CI à chaque version : Windows (installateur `.msi` ou `.exe`, et winget), macOS (`.dmg` ou paquet Homebrew, Intel et Apple Silicon), Linux (`.deb`, `.rpm` ou AppImage, x86_64 et arm64). Guide d'installation d'une page par système. Versionnage sémantique, journal des modifications. Signature : Windows seulement pour l'instant, comme LockNote (§4.4) ; signature et notarisation Apple reportées. Sans signature, Windows SmartScreen et macOS Gatekeeper bloquent ou effraient l'utilisateur (le Windows de cette machine bloque déjà certains `.exe` non signés).
- **Conformité** : respecter les conditions d'utilisation de Colab et de Google ; ne rien faire qui ressemble à un contournement des limites.
- **Documentation** : README, guide d'installation, architecture, décisions (ADR), guide de contribution, politique de sécurité.
- **Vie privée** : tout est local ; aucune donnée envoyée ailleurs que Google ; export et suppression des données.

## 7. Risques

| Risque | Gravité | Parade |
|---|---|---|
| API Colab en v1beta, changements sans préavis | Élevée | Couche d'abstraction, tests de contrat, version épinglée, mode dégradé |
| Solde de CU inaccessible par API officielle | Moyenne | Estimation locale par durée × coût/h ; saisie manuelle ; lecture via un chemin documenté si découvert |
| Abonnement sans accès GPU payant | Élevée | Vérifier tout de suite avec `getSubscription` et `runtimespecs.list` ; sinon limiter à T4 gratuit |
| Appel non conforme aux conditions d'utilisation | Élevée | Rester sur l'API officielle, aucun keep-alive ni course aux GPU |
| Jeton OAuth volé | Élevée | Coffre du système, portée minimale, révocation facile |
| Runtime oublié qui consomme des crédits | Moyenne | Arrêt automatique, alertes, réconciliation |
| Binaire non signé bloqué (SmartScreen, Gatekeeper) | Élevée (installation grand public) | Signature Authenticode et notarisation Apple ; à défaut, procédure d'autorisation documentée |
| Coffre de secrets absent sous certains Linux (pas de Secret Service) | Moyenne | Détection au démarrage, message clair, procédure documentée ; pas de repli silencieux en clair |
| Dérive de périmètre | Moyenne | Fonctions v1 figées, v2 en liste d'attente |

## 8. Plan de livraison

**Jalon 0 : validation (avant tout développement)**
- Confirmer le niveau d'abonnement et les GPU accessibles depuis le compte
- Obtenir le scope OAuth exact ; créer le projet Google Cloud et le client Desktop
- Appeler à la main `getSubscription` et `runtimespecs.list` ; noter les réponses réelles
- Chercher comment obtenir le solde de CU (observer ce que fait le CLI officiel)

**Jalon 1 : socle**
- Espace de travail Rust, CI, lint, journalisation, configuration
- Authentification OAuth (mode automatique + copier-coller), coffre de jetons
- Client Colab typé + faux Colab pour les tests

**Jalon 2 : lecture seule**
- Interface : abonnement, GPU disponibles et éligibles, runtimes en cours, coûts estimés

**Jalon 3 : pilotage**
- Créer / arrêter un runtime, arrêt automatique, plafonds de CU, réconciliation

**Jalon 4 : projets et prompts**
- Base SQLite, projets, bibliothèque de prompts, historique

**Jalon 5 : exécution**
- Exécuter du code sur le runtime, flux de sortie en direct, récupération des fichiers

**Jalon 6 : premier cas réel (début du second objectif, la figurine)**
- Recette image → 3D (modèle open source) pour la figurine ; export STL/3MF vers `../modeles/`

**Jalon 7 : durcissement et livraison**
- Audit de sécurité, tests de bout en bout, documentation, binaire signé, version 1.0

## 9. Décisions prises et ouvertes

Prises :
- Colab est le service GPU (pas Vertex AI ni Cloud Run)
- Application locale de bureau ; aucun port permanent en v1 (seulement le retour OAuth sur 127.0.0.1 pendant la connexion)
- Interface (décidée le 2026-12-11) : **Tauri 2**, interface TypeScript sans framework + Vite, connexion Google dans le navigateur du système, mise à jour maison comme LockNote (pas l'updater Tauri)
- Rust, pour une installation facile sur Windows, Linux et macOS
- Authentification par OAuth avec URL à ouvrir et copier-coller en repli
- API officielle Colab plutôt que API non documentées
- Pas de course aux GPU ni de contournement des limites
- Ordre des objectifs : l'application d'abord, puis la figurine réalisée avec elle
- Signature (décidé le 2026-12-11) : **Windows uniquement pour l'instant, exactement comme LockNote** (Authenticode via Azure Artifact Signing, vérification avant empaquetage, `SHA256SUMS.txt` signé Ed25519). macOS et Linux sont livrés non signés pour l'instant ; leur procédure d'installation est documentée.
- Dépôt GitHub `ctardy/collabview` (sans aucune photo ni modèle de la figurine), publié en open source sous licence MIT OR Apache-2.0 (décision du 2026-12-12)

Ouvertes :
1. Niveau d'abonnement réel et GPU accessibles avec l'abonnement Gemini
2. Source fiable pour le solde de CU
3. Scope OAuth et nécessité d'un projet Google Cloud personnel
4. ~~Nom définitif de l'application et licence~~ : nom `collabview` (Q4), licence MIT OR Apache-2.0 avec DCO (Q5, décidée le 2026-12-12)

## 10. Références

- Référence API Colab : https://developers.google.com/colab/api/reference/rest
- Référence MCP Colab : https://developers.google.com/colab/api/reference/mcp
- CLI officiel : https://github.com/googlecolab/google-colab-cli
- Serveur MCP Colab officiel : https://github.com/googlecolab/colab-mcp
- Annonce du serveur MCP : https://developers.googleblog.com/en/announcing-the-colab-mcp-server-connect-any-ai-agent-to-google-colab/
- Projets étudiés : colab-studio, colab-forge, EasyColab, Colab-GPU (détails dans `ANALYSE.md`)
