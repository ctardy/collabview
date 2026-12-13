# ENF-PERF-004 : latence IPC des commandes locales (jalon 4)

Exigence (11 §2) : latence IPC des commandes locales (sans appel réseau)
p95 ≤ 50 ms, y compris pendant une écriture de sortie soutenue. Critère :
`[mesure]` banc d'essai automatisé. **Critère découpé** (11 §2, décision du
2026-12-12) : au jalon 4, commandes locales, base comprise ; la partie
« pendant une écriture de sortie soutenue » est mesurée au jalon 5, quand
les runs écrivent leur sortie.

## 1. Résultat (2026-12-12)

Médiane, sur 5 lancements, du p95 de chaque lancement (aller-retour
`invoke` mesuré par `performance.now()` dans la webview) :

| Commande | Appels par lancement | p95 (médiane de 5) | p95 des 5 lancements (ms) | Budget | État |
|---|---|---|---|---|---|
| `notice_list` | 200 | **3,5 ms** | 4,2 ; 3,5 ; 3,7 ; 3,4 ; 3,3 | 50 ms | tenu |
| `settings_get` | 200 | **3,4 ms** | 4,2 ; 3,4 ; 4,2 ; 3,3 ; 3,0 | 50 ms | tenu |
| `auth_status` | 100 | **3,8 ms** | 3,8 ; 6,4 ; 6,4 ; 2,7 ; 3,3 | 50 ms | tenu |
| `project_list` (page de 50, lue en base) | 200 | **3,8 ms** | 4,0 ; 4,8 ; 3,5 ; 3,8 ; 3,4 | 50 ms | tenu |
| `data_status` (base, sauvegardes, tailles) | 200 | **4,8 ms** | 10,4 ; 5,2 ; 4,0 ; 4,8 ; 4,1 | 50 ms | tenu |

Commandes distantes du même banc (hors budget, faux Colab à 100 ms de
latence simulée) : `runtime_list` 119,9 ms, `catalog_get` 229,5 ms.

Limite : la base du banc est neuve (aucun projet) ; une page de 50 sur une
base volumineuse est mesurée sans l'IPC dans `ENF-PERF-007.md` (8,0 ms au
pire).

## 2. Méthode

- Artefact « release instrumenté » (ENF-TST-010 : `cargo build --release
  --locked --features test-fakes -p collabview-app`, interface construite
  avant), faux OAuth et faux Colab sur 127.0.0.1, coffre de test,
  dossiers temporaires ; jamais le vrai Google ni `%APPDATA%\collabview`.
- Poste : `docs/perf-budgets.md` §1 (machine virtuelle VMware, i5-13600K,
  14 processeurs logiques, Windows 11).
- Commande (variables `E2E_COLLABVIEW_APP`, `E2E_TAURI_DRIVER`,
  `E2E_MSEDGEDRIVER`, `PERF_OUT`) :

```
cargo test --locked -p collabview-app --test startup_perf -- --ignored --nocapture --test-threads=1
```

  Test `enf_perf_001_startup_median_of_five_launches_within_budget`
  (`crates/app/tests/startup_perf.rs`), qui échoue si une médiane de p95
  locale dépasse 55 ms (budget + 10 %, 11 §1) ; `project_list` et
  `data_status` y sont ajoutés au jalon 4. Résultat : `test result: ok`,
  516 s.

## 3. Réactivité sous charge (ENF-CNC-005, complément)

- Coffre bloqué (4 appels bloqués, exécuteur à 2 fils) : p95 des commandes
  locales ≤ 50 ms (`enf_cnc_005_blocked_vault_keeps_local_commands_within_ipc_budget`,
  `crates/app/tests/data.rs`).
- Écriture de 100 Mio de sortie dans `outputs.sqlite3` : lecture d'une
  page de 50 projets p95 1,38 ms, retard de l'exécuteur p95 13,7 ms
  (plancher de la minuterie Windows) en build de débogage
  (`enf_cnc_005_reads_and_executor_stay_responsive_during_massive_output_write`,
  `crates/store/tests/outputs.rs`). Ce n'est pas la mesure IPC du jalon 5.

## 4. Pendant une écriture de sortie soutenue (jalon 5, lot D) : **partiel**

Banc d'ENF-PERF-005 (`bench_perf_005_*`, `crates/app/tests/runs.rs`,
release, 2026-12-12) : pendant l'écriture de 120 Mio à 2 Mio/s (plafond de
10 Mio, troncature en continu), 2 685 appels de commandes locales lues en
base, au niveau des **services** (sans l'aller-retour `invoke` de la
webview) : `run_list` (page de 50), `run_get`, `run_output_page` (64 Kio),
toutes les 50 ms.

| Mesure | Valeur | Budget | État |
|---|---|---|---|
| p95 | **4,1 ms** | 50 ms | tenu |
| maximum | 113,7 ms | — | un pic isolé |

Partiel (arbitrage du lot D) : au lot D, la latence pendant l'écriture est
mesurée **côté services** ; elle sera **remesurée dans la webview au lot
B** (comme au §1), avec l'écriture de sortie réelle d'un run et l'artefact
release instrumenté. Jusque-là, cette partie du critère n'est pas prouvée. Le surcoût de l'IPC mesuré au §1 est de
l'ordre de 3 à 5 ms.
