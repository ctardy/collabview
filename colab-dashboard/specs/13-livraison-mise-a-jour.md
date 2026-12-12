# 13 — Livraison et mise à jour

Pratiques reprises de LockNote, projet public du même auteur (https://github.com/ctardy/LockNote : workflow de release, procédures de release et de clé de signature, outil de mise à jour), adaptées au multiplateforme. Les points repris sont résumés ici : la spécification ne dépend d'aucun document non public.

## 1. Build et paquets

Build par la CI sur tag `vX.Y.Z` uniquement. Bundler Tauri.

| Plateforme | Cibles | Paquets | Signature |
|---|---|---|---|
| Windows | x86_64 | installateur NSIS `.exe` (installe WebView2 au besoin) ; `.msi` DEVRAIT | **Authenticode via Azure Artifact Signing** |
| macOS | x86_64, aarch64 | `.dmg` | aucune (non signé, non notarisé) |
| Linux | x86_64, aarch64 | `.deb`, `.AppImage` ; `.rpm` DEVRAIT | aucune (intégrité par `SHA256SUMS.txt` signé) |

Disponibilité de runners Linux arm64 et macOS x86_64 pour un dépôt privé, et coût associé : **À VÉRIFIER (jalon 1)** ; à défaut, compilation croisée documentée.

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-LIV-001 | DOIT | Le workflow de release produit tous les paquets du tableau ; un asset manquant fait échouer la release (`fail_on_unmatched_files`). | [ci] Release d'essai sur un tag `v0.0.0-test` dans un dépôt de test. | 7 |
| ENF-LIV-002 | DOIT | Les tests complets passent dans le workflow de release avant toute signature. | [ci] Ordre des étapes vérifié. | 7 |
| ENF-LIV-003 | DOIT | Windows : `bundle.windows.signCommand` appelle Azure Artifact Signing pour le binaire et l'installateur ; horodatage RFC 3161 SHA-256. | [ci] Paquet produit signé. | 7 |
| ENF-LIV-004 | DOIT | Windows : vérification `Get-AuthenticodeSignature` = `Valid` de chaque `.exe` (binaire extrait et installateur) avant publication ; sinon échec (« never package an unsigned exe »). | [ci] Étape présente ; test avec exe non signé → échec. | 7 |
| ENF-LIV-005 | PEUT | Les builds sont reproductibles à l'identique pour une même version d'outils : `--locked`, chaîne Rust épinglée (`rust-toolchain.toml`), `npm ci`. | [test] Deux builds Linux du même commit → binaires identiques (empreinte) ; écart documenté sinon. | 7 |
| ENF-LIV-006 | DOIT | Guide d'installation d'une page par OS, en français et en anglais, avec les procédures d'autorisation pour macOS non signé, l'avertissement SmartScreen éventuel, WebKitGTK 4.1 (Ubuntu 22.04 minimum), la variable `WEBKIT_DISABLE_DMABUF_RENDERER=1` (écran blanc Nvidia/Wayland, **non vérifié**) et la dépendance `libfuse2` de l'AppImage (absente par défaut de certaines Ubuntu récentes selon le challenger B, **À VÉRIFIER (jalon 7)**). | [consigné] Chaque guide est suivi pas à pas sur une installation neuve de l'OS (machine virtuelle), compte rendu consigné. | 7 |
| ENF-LIV-022 | PEUT | **Reportée en v2 (décision Q17 du 2026-12-11)** : distribution par gestionnaire de paquets, prévue au cahier §6 : winget (Windows) et Homebrew (macOS). Hors prérequis de la 1.0 ; l'écart avec le cahier est tracé en 01 §4 bis. | [revue] Manifestes présents ou report en v2 consigné. | 7 |
| ENF-LIV-023 | DOIT | macOS : le paquet `.app` reçoit au minimum une signature ad hoc (`codesign -s -`), pour éviter le message « endommagé » rapporté pour un binaire arm64 sans signature. Le comportement réel de Gatekeeper sur macOS 15 est **À VÉRIFIER (jalon 7)** sur une installation neuve. | [ci] Étape du workflow ; `codesign -dv` sur le paquet produit. | 7 |

## 2. Intégrité : `SHA256SUMS.txt` signé Ed25519

1. Après signature Windows, calcul du SHA-256 de **chaque asset publié**, écrit dans `SHA256SUMS.txt` (format `sha256sum`, comme LockNote, pour la vérification à la main).
2. **Manifeste signé** (objection A-09) : `release-manifest.json` = `{ "product": "<identifiant de l'application>", "version": "X.Y.Z", "channel": "stable", "files": [{ "name", "sha256", "size" }] }`. Il lie le produit et la version aux empreintes, alors que l'étiquette GitHub n'est pas signée.
3. Signature Ed25519 des octets bruts du manifeste → `release-manifest.json.sig` (64 octets), et de `SHA256SUMS.txt` → `SHA256SUMS.txt.sig`, avec la graine `RELEASE_SIGNING_KEY_HEX` (secret GitHub Actions). **Clé propre à cette application**, jamais partagée avec LockNote ni avec un autre produit.
4. **Auto-contrôle** : vérification des signatures avec la clé publique dérivée, et présence de cette clé dans le tableau de clés **embarquées dans le code** de `collabview-updater` ; sinon échec.
5. Génération de la paire de clés hors ligne, stockage et rotation selon la procédure LockNote (`release-signing-setup.md`), reprise dans `docs/release-signing-setup.md`.

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-LIV-010 | DOIT | Étapes 1 à 4 dans le workflow ; secret absent → échec explicite. | [ci] Workflow sans secret → échec avec message. | 7 |
| ENF-LIV-011 | DOIT | Les clés publiques acceptées forment un **tableau constant non vide** de `collabview-updater` dès la première version publiée (pas de mode « sans clé ») ; une signature est valide si elle l'est pour l'une d'elles (texte révisé en passe 2, objection A-10). | [test] Chaque entrée est une clé Ed25519 valide de 32 octets ; tableau vide → échec de compilation ; signature par la 2e clé → acceptée. | 7 |
| ENF-LIV-012 | DOIT | Procédure de rotation planifiée documentée : version de transition signée par l'ancienne clé, qui embarque l'ancienne et la nouvelle ; retrait de l'ancienne deux versions plus tard. | [revue] `docs/release-signing-setup.md`. | 7 |
| ENF-LIV-013 | DOIT | Procédure en cas de **compromission** de la clé privée : avis publié dans `SECURITY.md` et sur la page des releases ; arrêt des publications ; version de transition qui retire la clé compromise, publiée le plus vite possible et signée avec la nouvelle clé seule. Les postes qui ne connaissent que l'ancienne clé ne peuvent pas la recevoir automatiquement : l'avis leur demande une réinstallation manuelle. Cette limite est écrite. | [revue] Procédure présente dans `SECURITY.md` et dans `docs/release-signing-setup.md`. | 7 |

## 3. Canal de publication

Le code étant privé pour l'instant, les releases sont publiées dans un **dépôt public dédié aux releases**, lisible sans authentification (même principe que pour l'ancienne édition Pro de LockNote). Après passage en open source, le dépôt du code pourra porter les releases ; le dépôt lu par l'outil de mise à jour est une constante, et son changement passe par une version de transition.

## 4. Outil de mise à jour maison (`collabview-updater`)

**Pas** de plugin updater Tauri ([ADR-004](adr/ADR-004-updater-maison.md)).

Déroulé :
1. Si activé (opt-in, ENF-PRIV-002) : au démarrage puis toutes les 24 h, lecture de la dernière release (« Latest ») du dépôt de releases.
2. Version plus récente (semver) → proposition à l'utilisateur, avec le lien du CHANGELOG.
3. Accord (confirmation native, ENF-SEC-008) → téléchargement de `release-manifest.json` (≤ 1 Mio) et de sa signature (exactement 64 octets) ; `verify_strict` avec l'une des clés embarquées ; contrôle **après signature** de `product` = cette application, `channel` = `stable` et `version` > version installée ; puis téléchargement du paquet de la plateforme dans un fichier `.part` (taille maximale 200 Mio) ; comparaison SHA-256 et taille avec le manifeste ; renommage.
4. Application selon le format :

| Format installé | Application |
|---|---|
| Windows NSIS | Vérification Authenticode (`Valid`, même sujet de certificat que la version courante) puis lancement de l'installateur vérifié et fermeture propre de l'application (ENF-CNC-002 s'applique). |
| Linux AppImage | Remplacement atomique du fichier (renommage) puis proposition de redémarrer. |
| Linux `.deb`/`.rpm`, macOS `.dmg` | Pas de remplacement automatique : le paquet vérifié est placé dans le dossier Téléchargements et l'utilisateur est guidé pour l'installer. |

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-UPD-001 | DOIT | Aucune mise à jour n'est appliquée sans accord explicite de l'utilisateur, donné par confirmation native (ENF-SEC-008). | [test] Port de confirmation simulé « refus » → aucun téléchargement du paquet. | 7 |
| EXF-UPD-002 | DOIT | Refus si : signature du manifeste absente, de taille ≠ 64, invalide ; empreinte du paquet absente de `release-manifest.json` ou différente ; taille au-delà des maxima ; (Windows) signature Authenticode non `Valid` ou sujet différent. Chaque refus a un code d'erreur distinct et un journal `ERROR`. | [test] Un test par cas (fichiers falsifiés). | 7 |
| EXF-UPD-003 | DOIT | Une mise à jour interrompue laisse la version courante intacte ; les `.part` sont supprimés au démarrage suivant (ENF-RES-007). | [test] Test de coupure. | 7 |
| EXF-UPD-004 | DOIT | L'outil ne propose que la release « Latest » ; une release défectueuse est retirée en la marquant pré-release (procédure LockNote) ; jamais de tag déplacé ou réutilisé. | [revue] Revue de `docs/releasing.md`. | 7 |
| EXF-UPD-005 | DOIT | Une version plus ancienne n'est jamais proposée (pas de retour arrière automatique). | [test] Version installée 1.2.0, manifeste « Latest » 1.1.0 → aucune proposition. | 7 |
| EXF-UPD-007 | DOIT | Le manifeste signé fait foi pour le produit, le canal et la version ; l'étiquette GitHub ne sert qu'à trouver les fichiers. Une ancienne version authentique republiée sous une étiquette plus récente est refusée (`UPDATE_DOWNGRADE`), de même qu'un manifeste d'un autre produit (`UPDATE_WRONG_PRODUCT`). | [test] Manifeste valide de version 1.0.0 sous l'étiquette `v9.9.9`, version installée 1.1.0 → refus ; manifeste signé `product = autre` → refus. | 7 |
| ENF-LIV-024 | DOIT | L'étape « opt-in de mise à jour » est ajoutée à l'assistant de démarrage au jalon 7, avec la fonction de mise à jour ; aux jalons antérieurs, l'assistant ne la propose pas. | [test] e2e de l'assistant au jalon 7. | 7 |
| EXF-UPD-006 | DOIT | Le format installé est détecté de façon fiable (variable `APPIMAGE`, chemin d'installation NSIS, sinon « paquet système ») ; détection impossible → mode « téléchargement guidé », jamais de remplacement à l'aveugle. | [test] Tests par format. | 7 |

## 5. Versionnage, changelog, migrations

- Versionnage sémantique ; la version de `Cargo.toml` de l'espace de travail est la seule source (application, « À propos », outil de mise à jour, `tauri.conf.json` généré).
- `CHANGELOG.md` au format « Keep a Changelog » ; section `[Unreleased]` renommée à chaque release.
- Une version qui ajoute une migration de base l'indique dans le CHANGELOG (retour à une version antérieure impossible, EXF-DAT-012).

## 6. Procédure de release (résumé de `docs/releasing.md`)

1. `main` à jour, CI verte sur les trois OS.
2. Version dans `Cargo.toml` ; CHANGELOG ; version citée dans les guides fr/en.
3. Test manuel contre le vrai Colab ([12](12-tests-qualite.md) §4) passé sur cette version.
4. Tag annoté `vX.Y.Z`, push du tag.
5. Après : suivi du workflow, vérification des assets, de la signature Ed25519 et Authenticode sur les fichiers téléchargés.
6. Échec : correctif puis relance des jobs en échec (le tag reste).
7. Pour une 1.0 publique : case « vérification Google du client du projet obtenue, ou option de repli décidée (Q7) » cochée avec sa référence (EXF-AUTH-016).
8. Pour une 1.0 publique, exigences relevées au jalon 7 par la décision du 2026-12-11 (00 §8) : anglais complet (ENF-I18N-001), thèmes clair et sombre AA (ENF-THM-001), MSRV testée (ENF-QUA-004), seuils de couverture bloquants (ENF-TST-005).

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-LIV-020 | DOIT | `docs/releasing.md` et `docs/release-signing-setup.md` existent et décrivent les étapes ci-dessus. | [revue] Les deux fichiers existent et couvrent les étapes 1 à 8 du §6 et la procédure de clé. | 7 |
| ENF-LIV-021 | DOIT | `collabview-cli` est livré à côté de l'application dans chaque paquet. | [ci] Contenu des paquets vérifié dans le workflow. | 7 |
