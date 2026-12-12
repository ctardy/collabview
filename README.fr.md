# collabview

**Un tableau de bord de bureau, local, pour Google Colab.** collabview est une application Rust et Tauri 2 qui réunit en un seul endroit l'usage à distance des GPU de Google Colab : voir son abonnement et les GPU auxquels on a droit, créer et arrêter des runtimes avec des garde-fous de coût, organiser son travail en projets et prompts.

[English version](README.md)

> **Windows seul pour l'instant.** Le développement, les tests et les builds visent aujourd'hui uniquement Windows 10 et 11 (décision du 2026-12-11). Linux et macOS sont des cibles prévues par la spécification, mais rien n'y est construit ni testé à ce jour.

> **Développement en cours.** Aucune version n'est publiée : l'application se construit depuis les sources. Voir [État d'avancement](#état-davancement).

## Engagements

- **API officielle uniquement.** collabview n'appelle que des points d'accès Google documentés : l'API REST de Colab (`colaboratory.googleapis.com`), le serveur Jupyter d'un runtime via le `connectionInfo` de la ressource `Runtime`, et OAuth 2.0 de Google ([ADR-005](colab-dashboard/specs/adr/ADR-005-api-officielle.md)).
- **Aucune limite contournée.** L'application ne contourne aucune limite : pas de course aux GPU, pas de relance en boucle d'une création refusée, pas de maintien artificiel d'activité, pas de comptes multiples. Quotas et éligibilité sont affichés tels que Colab les donne.
- **Non affilié à Google.** collabview est un projet open source indépendant. Il n'est ni affilié à Google LLC, ni approuvé, ni soutenu par Google. Google et Colab sont des marques de Google LLC.

## Fonctions

Ce que fait l'application aujourd'hui (jalons 1 à 4, voir [État d'avancement](#état-davancement)) :

- **Connexion Google** par OAuth 2.0 pour applications de bureau (PKCE, redirection de bouclage sur `127.0.0.1`, navigateur du système). Les jetons sont rangés dans le Gestionnaire d'identification de Windows, jamais dans un fichier.
- **Abonnement et GPU** : niveau d'abonnement, types de runtime (CPU et GPU) avec leur éligibilité, coût estimé en unités de calcul (CU) par heure. Les taux de CU sont des estimations, signalées comme telles : Colab n'expose ni solde ni taux officiels.
- **Runtimes** : lister, créer et arrêter des runtimes ; confirmation avant un GPU coûteux ; arrêt automatique à l'inactivité ; plafonds de CU par session et par jour ; réconciliation périodique avec les runtimes réellement présents sur Colab.
- **Projets et prompts** : projets locaux avec un dossier de sortie et des fichiers d'entrée choisis par des sélecteurs natifs ; bibliothèque de prompts avec versions, duplication, archivage, comparaison, et schéma de paramètres rendus en littéraux Python sûrs.
- **Ligne de commande** (`collabview-cli`) : `login`, `logout`, `doctor [--json]` (diagnostic en lecture seule, sans secret dans le rapport) ; `export` et `delete-all` arrivent avec le jalon 4.
- **Interface** : français et anglais, thèmes clair et sombre, IPC typé entre la webview et Rust, affichage explicite des erreurs et des modes dégradés.

Prévu, pas encore disponible : exécution de code sur un runtime avec sortie en direct et récupération des fichiers produits (jalon 5), premier cas réel (jalon 6), durcissement, installateurs signés et mise à jour automatique (jalon 7).

Le premier cas réel est générique : **produire une figurine imprimable à partir de photos** (un modèle open source image → 3D exécuté sur un GPU Colab), décrit dans [la recette de validation](colab-dashboard/specs/14-recette-figurine.md). L'application n'ajoute aucune fonction propre à ce cas : tout passe par les projets, prompts et runs génériques.

## État d'avancement

Lu dans [`docs/milestones.toml`](docs/milestones.toml) et l'historique du dépôt (2026-12-12) :

| Jalon | Contenu | État |
|---|---|---|
| 1 | Socle : espace de travail, journaux, configuration, OAuth et coffre, client Colab typé, faux Colab | **Livré** : listé dans `docs/milestones.toml`, chaque exigence DOIT a sa preuve (`cargo xtask traceability`) |
| 2 | Écrans en lecture seule : abonnement, GPU, runtimes, coûts estimés | Réalisé, pas encore déclaré dans `docs/milestones.toml` |
| 3 | Pilotage : création, arrêt, arrêt automatique, plafonds de CU, réconciliation | Réalisé, pas encore déclaré dans `docs/milestones.toml` |
| 4 | Base SQLite, projets, bibliothèque de prompts, historique | En cours (projets et prompts faits) |
| 5 | Exécution de code, sortie en direct, récupération des fichiers | Non commencé |
| 6 | Premier cas réel (image → 3D) | Non commencé |
| 7 | Durcissement, tests de bout en bout, binaires signés, version 1.0 | Non commencé |

Le contrôle `traceability` échoue dès qu'une exigence DOIT d'un jalon listé dans `docs/milestones.toml` n'a pas de preuve de son type.

## Construire depuis les sources

Prérequis :

- Windows 10 ou 11, avec WebView2 (présent d'office sur les deux) ;
- Rust stable récent (édition 2024), avec `rustfmt` et `clippy` ;
- `cargo-audit` et `cargo-deny` pour les contrôles de la chaîne d'approvisionnement (`cargo install cargo-audit cargo-deny --locked`) ;
- Node.js 24 et npm, pour l'interface.

L'application embarque `ui/dist` à la compilation : construire l'interface **avant** toute commande `cargo` qui compile `collabview-app` (`clippy`, `build`, `test --workspace`).

```sh
cd ui
npm ci --ignore-scripts
npm run build
cd ..
cargo run -p collabview-app
```

### Client OAuth Google

Tant qu'un client vérifié par Google n'est pas fourni par le projet (exigé avant toute 1.0 publique, [ADR-009](colab-dashboard/specs/adr/ADR-009-client-oauth-utilisateur.md)), chaque utilisateur apporte son propre client OAuth : créer un projet Google Cloud, activer l'API Colab, s'ajouter comme utilisateur test, créer un client OAuth de type « Desktop », puis le saisir dans l'assistant de l'application ou lancer `collabview-cli login --client-file <client.json>`. Détails : [05, authentification et secrets](colab-dashboard/specs/05-authentification-secrets.md).

## Vérification locale

La même vérification tourne sur GitHub Actions (runner Windows) à chaque envoi sur `main` et pour chaque pull request ; voir [`.github/workflows/ci.yml`](.github/workflows/ci.yml). Lancez-la en local avant d'envoyer.

Interface (dans `ui/`) :

| Commande | Rôle |
|---|---|
| `npm ci --ignore-scripts` | Installation figée par `package-lock.json` (ENF-SUP-003) |
| `npm run typecheck` | TypeScript strict, `tsc --noEmit` (ENF-QUA-002) |
| `npm run lint` | API HTML interdites (ENF-UIS-003), aucun texte affiché en dur (ENF-I18N-001) |
| `npm test` | Tests de composants (Vitest, happy-dom) |
| `npm run build` | Construction dans `ui/dist` |
| `npm audit` / `npm run licenses` | Avis de sécurité, licences (même liste blanche que `deny.toml`) |

Espace de travail (à la racine du dépôt) :

| Commande | Rôle |
|---|---|
| `cargo fmt --all -- --check` | Format (ENF-QUA-001) |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Lints, dont l'interdiction des erreurs avalées (ENF-ERR-001) |
| `cargo test --workspace --locked` | Tests |
| `cargo xtask check-arch` | Dépendances entre crates, crates d'I/O, client HTTP, commentaires des dépendances, `unsafe`, dossiers injectés, ni webview ni lancement de programme non listé (ENF-ARC, ENF-QUA-005, ENF-TST-004, EXF-AUTH-005) |
| `cargo xtask check-failure-tests` | Un test d'intégration ou e2e par mode de défaillance de 10 §1, au jalon de la ligne (ENF-TST-008) |
| `cargo xtask check-workflows` | Actions épinglées, permissions, `--locked`, `npm ci --ignore-scripts`, verrous présents (ENF-SUP-003, ENF-SUP-005) |
| `cargo xtask traceability --out traceability.md` | Matrice exigence → preuve (ENF-TST-002) |
| `cargo deny check` / `cargo audit` | Licences, interdictions, sources, avis de sécurité (ENF-SUP-001, ENF-SUP-002) |

Build de test (bandeau « build de test », dossiers injectables par `--config-dir` et `--data-dir`) : `cargo run -p collabview-app --features test-fakes -- --config-dir <dossier> --data-dir <dossier>`.

Tests de bout en bout (ENF-UIS-001, ENF-UIS-004, ENF-ACC-005), sur le binaire de test en release (`cargo build --release --locked --features test-fakes -p collabview-app`) : `cargo test --locked -p collabview-app --test e2e -- --ignored --test-threads=1`, avec `E2E_COLLABVIEW_APP` (chemin du binaire), `E2E_TAURI_DRIVER` (`cargo install tauri-driver --version 2.2.0 --locked`) et `E2E_MSEDGEDRIVER` (msedgedriver à la version **exacte** du runtime WebView2 du poste, lue dans le registre ; téléchargement `https://msedgedriver.microsoft.com/<version>/edgedriver_win64.zip`).

Types TypeScript générés depuis Rust : après un changement d'un type IPC, `COLLABVIEW_UPDATE_BINDINGS=1 cargo test -p collabview-app exf_ipc_003` (le test échoue sinon, EXF-IPC-003).

## Architecture en bref

| Chemin | Contenu |
|---|---|
| `crates/core` | Domaine : entités, invariants et ports (traits), sans I/O |
| `crates/engine` | Services d'application : configuration, journaux structurés, horloge, superviseur, pilotage des runtimes, `doctor` |
| `crates/colab-api` | Client Colab typé, copie épinglée du contrat de l'API |
| `crates/auth` | OAuth 2.0 (PKCE, bouclage) et coffre (Gestionnaire d'identification de Windows) |
| `crates/store` | Persistance SQLite et migrations |
| `crates/updater` | Mise à jour maison (jalon 7, [ADR-004](colab-dashboard/specs/adr/ADR-004-updater-maison.md)) |
| `crates/cli` | Ligne de commande `collabview-cli` |
| `crates/app` | Application de bureau Tauri 2 : commandes IPC, sécurité de la webview (`tauri.conf.json`, `capabilities/`) |
| `crates/testkit` | Faux Colab, horloge simulée, capture des journaux (tests seulement) |
| `ui/` | Interface : TypeScript sans framework, Vite ; `src/ipc/generated/` contient les types générés depuis Rust (ne pas modifier) |
| `xtask/` | Vérifications du dépôt : architecture, traçabilité, workflows, tests de défaillance |
| `colab-dashboard/specs/` | Spécification : exigences, ADR, revues |
| `docs/` | Jalons livrés, preuves, budgets de performance, procédures manuelles |

Point d'entrée de la spécification : [`colab-dashboard/specs/00-index.md`](colab-dashboard/specs/00-index.md) ; découpage en crates : [02, architecture](colab-dashboard/specs/02-architecture.md) §2. Chaque exigence a un identifiant (`EXF-…` fonctionnelle, `ENF-…` non fonctionnelle) et chaque test porte le nom de l'exigence qu'il prouve.

## Confidentialité

- **Tout est local.** Configuration, journaux, base SQLite et fichiers produits restent sur le poste. L'application n'envoie de données qu'à Google (OAuth et Colab).
- **Secrets dans le coffre Windows.** Les jetons OAuth sont gardés dans le Gestionnaire d'identification de Windows et effacés de la mémoire après usage ; ils n'apparaissent jamais dans un fichier, un journal ou un rapport `doctor`.
- **Aucune télémétrie.** Les métriques sont calculées en local et ne sont envoyées nulle part. La vérification des mises à jour (jalon 7) est spécifiée en opt-in.
- **Vos données, sous votre contrôle.** `collabview-cli export` écrit un export complet et `collabview-cli delete-all` supprime toutes les données locales (jalon 4, en cours).

## Documentation

- [Contribuer](CONTRIBUTING.md) (DCO, règles de test, commandes de vérification ; en anglais)
- [Politique de sécurité](SECURITY.md)
- [Code de conduite](CODE_OF_CONDUCT.md)
- [Journal des modifications](CHANGELOG.md)
- [Index de la spécification](colab-dashboard/specs/00-index.md) et [décisions d'architecture](colab-dashboard/specs/adr/)
- [Cahier des charges](colab-dashboard/CAHIER_DES_CHARGES.md) et [comparatif des projets existants](colab-dashboard/ANALYSE.md)
- [Base de connaissances sur l'API Colab](colab-dashboard/CONNAISSANCES.md) : comportements constatés et pièges
- [Budgets de performance](docs/perf-budgets.md)

## Licence

Au choix de l'utilisateur, sous l'une des deux licences suivantes :

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- licence MIT ([LICENSE-MIT](LICENSE-MIT))

Sauf mention contraire explicite, toute contribution soumise intentionnellement pour être incluse dans le projet, au sens de la licence Apache-2.0, est placée sous cette double licence, sans condition supplémentaire. Les contributions sont acceptées sous le [Developer Certificate of Origin](CONTRIBUTING.md#developer-certificate-of-origin-dco).
