# ENF-ARC-004 : preuve de revue

Exigence (02 §2) : chaque dépendance externe a ses fonctionnalités par défaut
désactivées sauf justification, et la raison de sa présence est commentée
dans `Cargo.toml`. Critère : `[revue]` revue + script CI qui vérifie la
présence d'un commentaire au-dessus de chaque dépendance.

## 1. Script CI

- Script : `xtask/src/manifest.rs` (`check_text`, `check_workspace`), lancé par
  `cargo xtask check-arch`, job CI `repo-checks` (annoté `# req: ENF-ARC-004`
  dans `.github/workflows/ci.yml`).
- Portée : tous les `Cargo.toml` de l'espace de travail, toutes les sections
  de dépendances (`[dependencies]`, `[dev-dependencies]`,
  `[build-dependencies]`, `[workspace.dependencies]`, sections par cible,
  tables `[dependencies.nom]`) ; une valeur sur plusieurs lignes n'est pas
  prise pour une nouvelle dépendance.
- Le script sait échouer : test `enf_arc_004_uncommented_dependency_is_detected`
  (manifestes fautifs construits) ; le vrai dépôt est vérifié par
  `enf_arc_004_real_manifests_comment_every_dependency`.
- Limite assumée, d'où le critère `[revue]` : le script vérifie la présence du
  commentaire, pas sa pertinence ni la désactivation des fonctionnalités par
  défaut. Ces deux points sont l'objet de la revue ci-dessous.

## 2. Revue du 2026-12-11 (lot 1d, fin du jalon 1)

Méthode : lecture de `[workspace.dependencies]` du `Cargo.toml` racine et des
manifestes des membres (`crates/*/Cargo.toml`, `xtask/Cargo.toml`).

Constats :

1. Toutes les dépendances externes sont déclarées une seule fois, dans
   `[workspace.dependencies]` ; les membres les héritent
   (`dep.workspace = true`, avec au plus des fonctionnalités ajoutées). Aucun
   membre ne déclare de version en propre (`grep "version *="` vide sur
   `crates/*/Cargo.toml` et `xtask/Cargo.toml`).
2. Fonctionnalités par défaut désactivées (`default-features = false`) pour
   les 31 dépendances externes suivantes : async-trait, thiserror, time, uuid,
   zeroize, serde, toml, tracing, tracing-subscriber, serde_json, reqwest,
   tokio, tokio-util, fastrand, httpdate, base64, hyper, hyper-util,
   http-body-util, bytes, sha2, getrandom, subtle, form_urlencoded,
   keyring-core, windows-native-keyring-store, directories, rcgen,
   tokio-rustls, rustls, proptest.
3. Seule exception : `tempfile` (dépendance de test seulement), défauts
   conservés, avec la justification écrite au-dessus de sa déclaration : la
   seule fonctionnalité par défaut (`getrandom`) sert aux noms aléatoires des
   dossiers temporaires (ENF-TST-004).
4. Chaque déclaration porte un commentaire qui dit pourquoi la dépendance est
   là et pourquoi chaque fonctionnalité activée l'est (exigence et section de
   spec citées) ; les fonctionnalités écartées sont nommées quand le choix
   n'est pas évident (ex. reqwest : ni `default-tls`, ni `native-tls`, ni
   `http2`).
5. Dépendances internes (`collabview-*`, chemins locaux) : commentées ; elles
   n'ont pas de fonctionnalités par défaut. Les dev-dependencies d'une crate
   sur elle-même activent seulement `test-fakes` (ENF-TST-004), commentées.
6. Dépendance ajoutée au lot 1d : `tokio-util` 0.7.20 (dernière version
   publiée), `default-features = false` et aucune fonctionnalité :
   `CancellationToken` (module `sync`) n'en demande pas. `collabview-engine`
   reçoit `tokio` avec `rt`, `sync`, `time`, chacune justifiée.

Résultat : conforme. Aucune objection ouverte.

## 2 bis. Revue du 2026-12-12 (jalon 5, lot A, WebSocket du noyau)

Besoin : client WebSocket pour l'exécution de contrôle (EXF-COL-007, 04
§3.1). Options comparées sur `Cargo.lock` :

- `tokio-tungstenite` / `tungstenite` : absents du verrou ; ajouteraient une
  seconde pile de poignée de main HTTP et leurs dépendances (`http`, `sha1`,
  `rand`, `utf-8`, …), en double de `reqwest`/`hyper`.
- **Retenu** : poignée de main par `reqwest::Response::upgrade()` (HTTP/1.1,
  déjà dans le binaire, aucune fonctionnalité ajoutée) et trame RFC 6455
  minimale écrite dans `collabview-colab` (`jupyter_ws.rs`). Seule crate
  nouvelle : **`sha1` 0.11.0**, `default-features = false` (clé
  d'acceptation `Sec-WebSocket-Accept`), dont les dépendances (`digest`,
  `cfg-if`, `cpufeatures`) sont déjà tirées par `sha2` 0.11.3.

Autres ajouts du lot, sans crate nouvelle au verrou : `bytes` et `getrandom`
dans `collabview-colab` (corps sans copie à chaque relance ; clé et masques
de trame), `sha1` et `tokio/io-util` dans `collabview-testkit` (WebSocket du
faux noyau), `async-trait` en dépendance de développement de
`collabview-cli` (destination de téléchargement des tests), `async-trait`
en dépendance de `collabview-engine` (destination compteur du rejeu d'un
téléchargement partiel, ajout de la relecture du 2026-12-13 ; macro
procédurale déjà au verrou, rien de plus dans le binaire). Chaque
déclaration est commentée ; `cargo xtask check-arch` vert.

Résultat : conforme. Aucune objection ouverte.

## 3. Comment refaire cette revue

À chaque ajout ou changement de dépendance : `cargo xtask check-arch` (vert
exigé), puis relecture du commentaire et des fonctionnalités de la
déclaration modifiée ; `cargo-deny --locked check` (licences, sources,
interdictions).
