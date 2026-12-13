# Budgets de performance par plateforme (ENF-PERF-011)

Mesures du squelette au jalon 2 et budgets fixés, par plateforme et par
format de paquet (11 §1, §2). Toute modification ultérieure d'un budget
passe par une ADR (11 §1).

- **Plateforme : Windows seul** (`colab-dashboard/specs/00-index.md` §9,
  décision du 2026-12-11 ; critère de ENF-PERF-011 amendé le 2026-12-12).
  Linux et macOS : non mesurés, à mesurer quand ils redeviendront cibles.
- **Formats de paquet** : aucun installateur n'est produit avant le
  jalon 7 ; seuls les binaires sont mesurés ici.
- Aucun chiffre de ce document n'est estimé : ce qui n'est pas mesurable
  au jalon 2 est marqué « à mesurer au jalon N ».

## 1. Poste de mesure (2026-12-12)

| Élément | Valeur |
|---|---|
| Type | **Machine virtuelle** VMware (`VMware20,1`), poste de développement, pas un runner CI |
| Processeur | 13th Gen Intel Core i5-13600K, 14 processeurs logiques alloués, 3 494 MHz |
| Mémoire | 40 Gio |
| Disque système | VMware Virtual disk, SSD (virtuel), 512 Go, NTFS |
| Système | Windows 11 Professionnel 10.0.26200 (build 26200) |
| WebView2 | 159.0.4402.55 (registre `EdgeUpdate\Clients\{F3017226-…}`, `pv`) |
| msedgedriver / tauri-driver | 159.0.4402.55 (signature Microsoft valide) / 2.2.0 |
| Rust | rustc 1.100.0 (2026-11-09) |
| Droits | utilisateur non élevé |
| Charge | poste **non isolé** : d'autres sessions de travail (compilations) tournent en parallèle ; charge non mesurée |

Écart au protocole de 11 §1 : la référence des budgets de latence est le
runner CI. Le banc est prêt à y tourner (bloc d'étape CI fourni avec le
lot) ; tant qu'il n'y tourne pas, les budgets de latence ci-dessous valent
pour ce poste.

## 2. Méthode

- Artefact « release instrumenté » (ENF-TST-010) : `cargo build --release
  --locked --features test-fakes -p collabview-app` (dossier cible
  `target/perf`, interface `ui/dist` reconstruite juste avant), copié en
  `collabview-app-instrumented.exe`. Profil `release` par défaut de Cargo
  pour les mesures du jalon 2 ; le profil de 11 §3 (`lto = true`,
  `codegen-units = 1`, `strip = true`, `opt-level = 3`) est dans le
  `Cargo.toml` racine depuis le jalon 5, lot A : les mesures de démarrage,
  d'IPC et de mémoire du §4.1 sont antérieures et restent à refaire avec
  lui.
- Faux Colab (100 ms de latence sur chaque requête REST) et faux OAuth de
  `collabview-testkit` sur 127.0.0.1 ; coffre de test ; dossiers
  temporaires ; état `connected` au démarrage (client configuré, jeton au
  coffre). Jamais le vrai Google, le vrai Colab ni `%APPDATA%\collabview`.
- 5 lancements, médiane retenue ; un résultat est en échec si la médiane
  dépasse le budget de plus de 10 % (11 §1).
- Démarrage, IPC, mémoire : `crates/app/tests/startup_perf.rs`
  (détail dans `docs/evidence/ENF-PERF-001.md`) :

  ```
  set E2E_COLLABVIEW_APP=<…>\collabview-app-instrumented.exe
  set E2E_TAURI_DRIVER=<…>\tauri-driver.exe
  set E2E_MSEDGEDRIVER=<…>\msedgedriver.exe
  set PERF_OUT=<…>\perf-run.jsonl
  cargo test --locked -p collabview-app --test startup_perf -- --ignored --nocapture --test-threads=1
  ```

- Base : `cargo test --release --locked -p collabview-store --test perf -- --ignored --nocapture --test-threads=1`.
- Tailles : `cargo build --release --locked -p collabview-app` et
  `-p collabview-cli` (sans `test-fakes`), taille en octets du `.exe`.

## 3. Budgets

Mesures : médiane de 5 (valeurs brutes au §4). « Fixé (Windows) » : budget
retenu pour Windows ; quand la mesure tient le budget provisoire de 11 §2
avec sa marge, ce budget est **conservé tel quel** (aucune valeur
nouvelle).

| ID | Budget provisoire (11 §2) | Mesure Windows (jalon 2) | Fixé (Windows) | État |
|---|---|---|---|---|
| ENF-PERF-001 | Premier écran interactif, données locales ≤ 2 s | 1 486 ms | ≤ 2 s | tenu (médiane) ; 1 lancement sur 5 à 3 016 ms |
| ENF-PERF-001 | Données distantes affichées ≤ 4 s | 1 685 ms | ≤ 4 s | tenu ; 1 lancement sur 5 à 3 244 ms |
| ENF-PERF-002 | Processus principal ≤ 80 Mio au repos après 1 h | 29,0 Mio (ensemble de travail) **après 60 s** | à fixer au jalon 7 | mesure après 1 h (CI nocturne) : **à mesurer au jalon 7** |
| ENF-PERF-002 | Webview comprise ≤ 350 Mio | 342,9 Mio (somme des ensembles de travail, 8 processus) **après 60 s** | à fixer au jalon 7 | à 2 % du budget dès 60 s, avant toute donnée de run : **risque** ; **à mesurer au jalon 7** (après 1 h) |
| ENF-PERF-003 | Binaire principal ≤ 20 Mio | **Jalon 5, lot A (2026-12-13, `cargo build --release --locked -p collabview-app -p collabview-cli`, sans `test-fakes`, `ui/dist` reconstruit juste avant)**, profil de 11 §3 : `collabview-app.exe` 20 727 808 o (**19,77 Mio**) ; `collabview-cli.exe` 8 369 664 o (7,98 Mio) ; après les corrections de la relecture : 20 657 664 o (19,70 Mio) et 8 333 312 o (§4.3). Même code **sans** ce profil (surcharges `CARGO_PROFILE_RELEASE_LTO=false`, `CODEGEN_UNITS=16`, `STRIP=none`) : 23 257 600 o (22,18 Mio) et 9 485 312 o. Mesure précédente (jalon 4, profil par défaut) : 22 784 512 o (21,73 Mio) | ≤ 20 Mio chacun | **tenu** pour les deux, marge faible pour `collabview-app.exe` (0,23 Mio) ; budget **non élargi**. Sans le profil, le binaire dépasserait le seuil d'échec de 11 §1 (22,0 Mio) : le profil est désormais nécessaire. **Contrôle `[ci]` en place depuis le jalon 5, lot A** (job `release-features` de `.github/workflows/ci.yml`, même build release : échec si l'un des deux `.exe` dépasse 20 971 520 o) |
| ENF-PERF-003 | Installateur ≤ 25 Mio, par format | aucun installateur | — | **à mesurer au jalon 7** (formats MSI / NSIS non encore produits) |
| ENF-PERF-004 | IPC locale p95 ≤ 50 ms | jalon 4 (2026-12-12, release instrumenté, médiane de 5 p95) : `notice_list` 3,5 ms ; `settings_get` 3,4 ms ; `auth_status` 3,8 ms ; `project_list` 3,8 ms ; `data_status` 4,8 ms | ≤ 50 ms | **tenu** (`docs/evidence/ENF-PERF-004.md`) ; « pendant une écriture de sortie soutenue » : **partiel** (lot D : p95 4,1 ms côté services ; remesure dans la webview au lot B, `ENF-PERF-004.md` §4) |
| ENF-PERF-005 | 2 Mio/s soutenus 60 s | 1,98 Mio/s, 10 Mio gardés, un trou, mémoire ± 2,8 Mio | — | **partiel** (lot D, écrivain de l'application ; de bout en bout au lot B) : `evidence/ENF-PERF-005.partial.md` |
| ENF-PERF-006 | Interaction ≤ 100 ms pendant le flux ; ≤ 2 000 lignes | — | — | **partiel** (lot D, test de composant Vitest ; e2e `performance.now()` à faire) |
| ENF-PERF-007 | Page de 50 runs ≤ 100 ms avec 100 000 runs | jalon 4 (2026-12-12, release) : première page 0,53 ms ; page après 50 000 runs 8,0 ms (`collabview-store`, hors IPC : aucune commande ne liste les runs avant `run_list`, jalon 5) | ≤ 100 ms | **tenu** (`docs/evidence/ENF-PERF-007.md`) ; latence IPC d'une page lue en base (`project_list`) : `ENF-PERF-004.md` |
| ENF-PERF-008 | Débit ≥ 80 % de `curl` | jalon 5, lot A, banc 512 Mio sur faux Colab, 2 séries de 5 (`docs/evidence/ENF-PERF-008.md`) : envoi 1,366 puis 1,554 ; téléchargement 0,977 puis 0,824 | ≥ 80 % | **tenu** ; marge faible au téléchargement sur ce poste non isolé ; le banc tourne désormais sur le runner CI (job `perf-transfer`, échec sous 0,80), référence de 11 §1 |
| ENF-PERF-009 | Sortie ≤ 10 Mio par run, pages ≤ 1 Mio | — | — | `[test]` `enf_perf_009_*` (`crates/app/tests/runs.rs`, lot D) |
| ENF-PERF-010 | ≤ 1 `runtimes.list` par minute au repos | 0 appel en 60 s de repos (5 lancements) | ≤ 1 / min | observé ; preuve officielle : `[test]` sur 1 h simulée, **jalon 3** |

Composantes mesurées sans budget propre dans 11 §2 (elles comptent dans
ENF-PERF-001 et ENF-PERF-004) :

| Mesure | Médiane | Note |
|---|---|---|
| Aller-retour `runtime_list` (faux Colab, 100 ms de latence) | p50 113,5 ms ; p95 119,6 ms | 5 appels espacés de 4 s par lancement |
| Aller-retour `catalog_get { refresh: true }` (2 requêtes) | p50 223,5 ms ; p95 229,4 ms | idem |
| Ouverture d'une base neuve (création, migrations des deux fichiers) | 22,96 ms | `collabview-store`, profil `release` |
| Réouverture d'une base existante | 7,80 ms | idem |

## 4. Mesures brutes

### 4.1 Démarrage, IPC, mémoire (2026-12-12, 00:07–00:16, 5 lancements)

Binaire : `collabview-app-instrumented.exe`, SHA-256
`72a9187c09c151d4de20f177ff5da78abeb6a05da47642bc0cbd84c46eca3b49`, construit
le 2026-12-11 vers 23:59 depuis l'arbre de travail (HEAD `83556bb` lu à
00:00, plus les modifications de ce lot : marques de `ui/src/perf.ts`).
Temps en ms depuis la création du processus (`Win32_Process.CreationDate`).

| Lancement | Début de navigation | Données locales | Données distantes | Journal : `run` → page chargée | Journal : ligne « démarrage » → page chargée |
|---|---|---|---|---|---|
| 1 | 1 796 | 1 915 | 2 113 | 1 832 | 690 |
| 2 | 1 366 | 1 446 | 1 668 | 1 389 | 535 |
| 3 | 1 376 | 1 469 | 1 669 | 1 409 | 461 |
| 4 | 1 390 | 1 486 | 1 685 | 1 427 | 539 |
| 5 | 2 862 | 3 016 | 3 244 | 2 936 | 1 276 |
| **Médiane** | **1 390** | **1 486** | **1 685** | **1 427** | **539** |

IPC (ms), p95 par lancement (n = 200, 200, 100, 5, 5) :

| Lancement | `notice_list` | `settings_get` | `auth_status` | `runtime_list` | `catalog_get` |
|---|---|---|---|---|---|
| 1 | 5,9 | 5,7 | 6,5 | 119,6 | 232,6 |
| 2 | 2,8 | 2,8 | 2,9 | 121,4 | 229,4 |
| 3 | 2,1 | 3,1 | 4,1 | 117,0 | 225,0 |
| 4 | 2,8 | 2,8 | 3,4 | 117,2 | 229,2 |
| 5 | 8,4 | 3,2 | 2,5 | 146,7 | 337,6 |
| **Médiane** | **2,8** | **3,1** | **3,4** | **119,6** | **229,4** |

Mémoire après 60 s de repos (Mio = 2^20 octets ; ensemble de travail =
équivalent Windows du RSS ; « privé » = `PrivatePageCount`) :

| Lancement | Principal, ensemble de travail | Principal, privé | Arbre (8 processus), ensemble de travail | Arbre, privé | `runtimes.list` pendant le repos |
|---|---|---|---|---|---|
| 1 | 28,9 | 5,6 | 346,3 | 111,4 | 0 |
| 2 | 29,2 | 5,9 | 342,3 | 108,1 | 0 |
| 3 | 29,0 | 5,7 | 341,8 | 107,7 | 0 |
| 4 | 29,0 | 5,7 | 342,9 | 108,0 | 0 |
| 5 | 30,4 | 5,6 | 366,9 | 112,3 | 0 |
| **Médiane** | **29,0** | **5,7** | **342,9** | **108,0** | **0** |

La somme des ensembles de travail compte plusieurs fois les pages
partagées entre processus WebView2 : elle majore l'occupation réelle. Le
protocole de 11 §1 dit « somme des processus enfants » : c'est cette
somme qui est comparée au budget.

Lignes JSON complètes : sortie du banc (`PERF_OUT`), reproduites dans
`docs/evidence/ENF-PERF-001.md`.

### 4.2 Base (`collabview-store`, profil `release`, 2026-12-11 vers 23:58)

```
{"perf":"store_open_new_with_migrations","unit":"ms","samples":[28.639,20.784,22.960,21.181,40.040],"median":22.960}
{"perf":"store_reopen_existing","unit":"ms","samples":[11.354,11.210,3.867,7.608,7.803],"median":7.803}
{"perf":"seed_100k_runs","unit":"ms","value":1984.668}
{"perf":"run_page_50_first_of_100k","unit":"ms","samples":[9.840,1.463,0.449,0.352,0.347],"median":0.449}
{"perf":"run_page_50_after_50k_of_100k","unit":"ms","samples":[11.915,14.243,13.357,14.479,13.187],"median":13.357}
```

### 4.3 Tailles

Jalon 5, lot A, après les corrections de la relecture (2026-12-13, vers
09:00 UTC), profil de 11 §3 :

```
20657664 target/perf/release/collabview-app.exe
8333312  target/perf/release/collabview-cli.exe
```

Jalon 5, lot A, avant la relecture (2026-12-13), profil de 11 §3 :

```
20727808 target/perf/release/collabview-app.exe
8369664  target/perf/release/collabview-cli.exe
```

Même arbre, profil `release` par défaut (comparaison) :

```
23257600 target/perf-noprof/release/collabview-app.exe
9485312  target/perf-noprof/release/collabview-cli.exe
```

Jalon 2 (2026-12-12, profil `release` par défaut) :

```
16045568 target/perf/release/collabview-app.exe
6577152  target/perf/release/collabview-cli.exe
```

## 5. Constats

1. **Le démarrage est dominé par l'avant-interface.** De l'entrée de `run`
   à la ligne de journal « démarrage de l'application », il s'écoule
   environ 0,85 à 1,1 s par lancement (`run` → page chargée, moins ligne
   « démarrage » → page chargée : 1 142, 854, 948, 888, 1 660 ms). Cette
   phase crée le dossier de données privé, dont le contrôle des ACL lance
   Windows PowerShell (`crates/engine/src/fs.rs`, ENF-SEC-005). C'est la
   première piste si le budget de 2 s devient serré (au jalon 4, la base
   s'ajoute : environ 23 ms pour une base neuve).
2. **La mémoire de l'arbre WebView2 frôle le budget de ENF-PERF-002**
   (342,9 Mio pour 350) dès 60 s de repos, sur une interface vide de
   données de run. À surveiller ; la mesure contractuelle (après 1 h, CI
   nocturne) est au jalon 7.
3. **Variabilité** : le lancement 5 est deux fois plus lent que les
   autres, sur toutes les phases (y compris avant l'interface), ce qui
   désigne une charge extérieure au processus plutôt que le code ; la
   charge du poste n'a pas été mesurée (hypothèse, non vérifiée).
4. **Pages profondes** : la page après 50 000 runs (13,4 ms) est 30 fois
   plus lente que la première (0,45 ms) ; la requête de `list_runs`
   (`?2 IS NULL OR created_at < ?2 OR …`) ne semble pas exploiter l'index
   `run_by_project` en plage (hypothèse, plan de requête non examiné).
   Le budget de 100 ms reste tenu à 100 000 runs ; à revoir au jalon 4.
5. **Limiteur** : des `catalog_get { refresh: true }` en rafale attendent
   le limiteur de ENF-COL-005 (30 requêtes/min) : un premier essai en
   rafale (10 appels) donnait p50 2,9 s. Le banc espace donc les appels
   distants ; ce n'est pas un défaut, mais tout bouton « Actualiser »
   répété le fera ressentir.
