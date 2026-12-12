# ENF-PERF-001 : mesure du démarrage (jalon 2)

Exigence (11 §2) : démarrage à froid jusqu'au premier écran interactif
(données locales affichées) ≤ 2 s ; données distantes affichées ≤ 4 s.
Critère : `[mesure]` test de démarrage instrumenté (horodatage du premier
rendu), médiane de 5 lancements.

## 1. Résultat (2026-12-12)

| Jalon | Médiane de 5 | Budget | Échec si > (11 §1, + 10 %) | État |
|---|---|---|---|---|
| Premier écran interactif, données locales affichées | **1 486 ms** | 2 000 ms | 2 200 ms | **tenu** |
| Données distantes affichées | **1 685 ms** | 4 000 ms | 4 400 ms | **tenu** |

Valeurs brutes (ms depuis la création du processus) : locales 1 915,
1 446, 1 469, 1 486, 3 016 ; distantes 2 113, 1 668, 1 669, 1 685, 3 244.
Le lancement 5 dépasse le budget local (3 016 ms) : la médiane, seule
retenue par 11 §1, le tient ; ce lancement est plus lent sur toutes les
phases, y compris avant l'interface (`docs/perf-budgets.md` §5, constat 3).

Poste (machine virtuelle VMware, i5-13600K, 14 processeurs logiques,
40 Gio, SSD virtuel, Windows 11 26200, WebView2 159.0.4402.55) et méthode
détaillés dans `docs/perf-budgets.md` §1 et §2.

## 2. Ce qui est mesuré

- **Origine** : heure de création du processus de l'application
  (`Win32_Process.CreationDate`, lue par le banc), et non l'entrée de
  `main` : le chargement du binaire par Windows est compté.
- **Premier écran interactif, données locales affichées** : marque
  `collabview:local-ready` (`ui/src/perf.ts`), posée après la peinture de
  l'image qui suit la réception des annonces de modes dégradés
  (`notice_list`) et de l'état de connexion (`auth_status`, lu de la
  configuration et du coffre, sans réseau). Définition du jalon 2 : il n'y
  a pas encore de base locale dans l'application ; au jalon 4, les
  données locales de la base (projets, runs) entreront dans ce jalon et
  la marque devra suivre.
- **Données distantes affichées** : marque `collabview:remote-ready`,
  posée après la peinture qui suit la réception, avec une donnée, de
  l'abonnement (`catalog_get`), des runtimes (`runtime_list`) et de la
  consommation du jour (`usage_summary`). Une erreur n'est pas une donnée
  affichée : la marque n'est alors pas posée et le banc échoue au bout de
  30 s (aucune valeur feinte).
- **Horloges** : les marques sont rapportées à l'heure murale par
  `performance.timeOrigin` (processus WebView2) et comparées à l'heure de
  création du processus (Windows) ; même horloge système, précision de
  l'ordre de la milliseconde. Le banc échoue si une marque précède la
  création du processus.
- **Journal structuré** : le journal JSON de l'application garde
  `startup_ms` (entrée de `run` → page chargée, ligne « interface
  chargée ») ; le banc écrit une ligne JSON par lancement et un résumé
  (`PERF_OUT`). Les marques de l'interface ne vont pas dans le journal de
  l'application : il faudrait une commande IPC qui n'est pas au contrat
  (08 §4, ENF-UIS-002).

## 3. Ce qui est « à froid », et ce qui ne l'est pas

- **Froid** : un nouveau processus à chaque lancement ; un profil WebView2
  neuf à chaque lancement (dossier `scoped_dir…\EBWebView` créé par
  msedgedriver, relevé par le banc) ; dossiers de configuration et de
  données neufs ; caches de l'application vides.
- **Chaud** : le cache de fichiers de Windows. Le binaire, les DLL et le
  runtime WebView2 ont été lus juste avant (construction, lancements
  précédents) : aucun vidage du cache n'est fait (il demande des droits
  d'administrateur ou un redémarrage). Un vrai premier lancement après
  redémarrage du poste n'est **pas** mesuré ici.
- **Pilote** : l'application est lancée par msedgedriver (WebDriver), qui
  lui passe des options de débogage ; le délai propre du pilote avant la
  création du processus n'est pas compté (origine = création du
  processus).
- **Hors protocole 11 §1** : poste de développement virtualisé et non
  isolé, au lieu du runner CI ; bloc d'étape CI fourni avec le lot.

## 4. Reproduire

Banc `crates/app/tests/startup_perf.rs` (ignoré par défaut) :

```
cd ui && npm ci --ignore-scripts && npm run build && cd ..
cargo build --release --locked --features test-fakes -p collabview-app
copy target\release\collabview-app.exe <dossier>\collabview-app-instrumented.exe
set E2E_COLLABVIEW_APP=<dossier>\collabview-app-instrumented.exe
set E2E_TAURI_DRIVER=<chemin>\tauri-driver.exe   (2.2.0)
set E2E_MSEDGEDRIVER=<chemin>\msedgedriver.exe   (version exacte de WebView2)
set PERF_OUT=<fichier>.jsonl
cargo test --locked -p collabview-app --test startup_perf -- --ignored --nocapture --test-threads=1
```

Le test échoue si une médiane dépasse son budget de plus de 10 %.
Durée : environ 9 min (5 lancements, 40 s d'appels distants espacés et
60 s de repos chacun).

## 5. Sortie brute du banc (`PERF_OUT`, 2026-12-12)

```
{"ipc_ms":{"auth_status":{"max":16.59999990463257,"n":100,"p50":2.200000047683716,"p95":6.5},"catalog_get":{"max":232.59999990463257,"n":5,"p50":225.10000002384183,"p95":232.59999990463257},"notice_list":{"max":11.799999952316284,"n":200,"p50":1.7999999523162842,"p95":5.899999976158142},"runtime_list":{"max":119.60000002384186,"n":5,"p50":113.0,"p95":119.60000002384186},"settings_get":{"max":20.600000023841854,"n":200,"p50":2.299999952316284,"p95":5.700000047683716}},"log_boot_line_to_page_loaded_ms":690,"log_run_entry_to_page_loaded_ms":1832,"memory_bytes_after_rest":{"main_private":5844992,"main_ws":30281728,"processes":8,"tree_private":116768768,"tree_ws":363081728,"webview_user_data":["%TEMP%\\scoped_dir21096_1510726074\\EBWebView"]},"perf_run":1,"process_created_to_local_ready_ms":1914.8000975847244,"process_created_to_navigation_ms":1796.10009765625,"process_created_to_remote_ready_ms":2113.10009765625,"rest_s":60,"runtimes_list_calls_during_rest":0,"session_request_to_response_ms":1799.1498}
{"ipc_ms":{"auth_status":{"max":14.100000023841858,"n":100,"p50":2.100000023841858,"p95":2.899999976158142},"catalog_get":{"max":229.39999997615817,"n":5,"p50":221.79999995231628,"p95":229.39999997615817},"notice_list":{"max":3.700000047683716,"n":200,"p50":2.0,"p95":2.8000000715255737},"runtime_list":{"max":121.39999997615814,"n":5,"p50":114.10000002384186,"p95":121.39999997615814},"settings_get":{"max":4.299999952316284,"n":200,"p50":2.100000023841858,"p95":2.8000000715255737}},"log_boot_line_to_page_loaded_ms":535,"log_run_entry_to_page_loaded_ms":1389,"memory_bytes_after_rest":{"main_private":6201344,"main_ws":30601216,"processes":8,"tree_private":113319936,"tree_ws":358965248,"webview_user_data":["%TEMP%\\scoped_dir16432_1666529813\\EBWebView"]},"perf_run":2,"process_created_to_local_ready_ms":1446.1000488996506,"process_created_to_navigation_ms":1366.300048828125,"process_created_to_remote_ready_ms":1667.6000488996506,"rest_s":60,"runtimes_list_calls_during_rest":0,"session_request_to_response_ms":1370.4479000000001}
{"ipc_ms":{"auth_status":{"max":7.0,"n":100,"p50":2.3000000715255737,"p95":4.100000023841858},"catalog_get":{"max":225.0,"n":5,"p50":223.5,"p95":225.0},"notice_list":{"max":3.3000000715255737,"n":200,"p50":1.5,"p95":2.100000023841858},"runtime_list":{"max":117.0,"n":5,"p50":112.39999997615814,"p95":117.0},"settings_get":{"max":5.5,"n":200,"p50":2.0,"p95":3.100000023841858}},"log_boot_line_to_page_loaded_ms":461,"log_run_entry_to_page_loaded_ms":1409,"memory_bytes_after_rest":{"main_private":5976064,"main_ws":30433280,"processes":8,"tree_private":112902144,"tree_ws":358445056,"webview_user_data":["%TEMP%\\scoped_dir28344_913240506\\EBWebView"]},"perf_run":3,"process_created_to_local_ready_ms":1468.6999024152756,"process_created_to_navigation_ms":1376.39990234375,"process_created_to_remote_ready_ms":1668.7999024391174,"rest_s":60,"runtimes_list_calls_during_rest":0,"session_request_to_response_ms":1382.1561}
{"ipc_ms":{"auth_status":{"max":7.899999976158142,"n":100,"p50":1.7999999523162842,"p95":3.4000000953674316},"catalog_get":{"max":229.20000004768372,"n":5,"p50":224.19999992847443,"p95":229.20000004768372},"notice_list":{"max":4.100000023841858,"n":200,"p50":1.7999999523162842,"p95":2.799999952316284},"runtime_list":{"max":117.19999992847444,"n":5,"p50":113.5,"p95":117.19999992847444},"settings_get":{"max":16.600000023841858,"n":200,"p50":2.0,"p95":2.8000000715255737}},"log_boot_line_to_page_loaded_ms":539,"log_run_entry_to_page_loaded_ms":1427,"memory_bytes_after_rest":{"main_private":5955584,"main_ws":30416896,"processes":8,"tree_private":113233920,"tree_ws":359575552,"webview_user_data":["%TEMP%\\scoped_dir23240_563499361\\EBWebView"]},"perf_run":4,"process_created_to_local_ready_ms":1485.6000000238419,"process_created_to_navigation_ms":1390.0,"process_created_to_remote_ready_ms":1685.2000000476837,"rest_s":60,"runtimes_list_calls_during_rest":0,"session_request_to_response_ms":1392.6189}
{"ipc_ms":{"auth_status":{"max":3.5,"n":100,"p50":1.7000000476837158,"p95":2.5},"catalog_get":{"max":337.60000002384186,"n":5,"p50":308.7999999523163,"p95":337.60000002384186},"notice_list":{"max":16.800000071525574,"n":200,"p50":2.6999999284744263,"p95":8.399999976158142},"runtime_list":{"max":146.69999992847443,"n":5,"p50":119.29999995231628,"p95":146.69999992847443},"settings_get":{"max":6.699999928474426,"n":200,"p50":2.100000023841858,"p95":3.200000047683716}},"log_boot_line_to_page_loaded_ms":1276,"log_run_entry_to_page_loaded_ms":2936,"memory_bytes_after_rest":{"main_private":5840896,"main_ws":31830016,"processes":8,"tree_private":117735424,"tree_ws":384696320,"webview_user_data":["%TEMP%\\scoped_dir17380_575412200\\EBWebView"]},"perf_run":5,"process_created_to_local_ready_ms":3016.0999023914337,"process_created_to_navigation_ms":2862.39990234375,"process_created_to_remote_ready_ms":3244.0999023914337,"rest_s":60,"runtimes_list_calls_during_rest":0,"session_request_to_response_ms":2866.7852}
{"median_ipc_p95_ms":{"auth_status":3.4000000953674316,"catalog_get":229.39999997615817,"notice_list":2.8000000715255737,"runtime_list":119.60000002384186,"settings_get":3.100000023841858},"median_local_ready_ms":1485.6000000238419,"median_log_boot_line_to_page_loaded_ms":539.0,"median_log_startup_ms":1427.0,"median_navigation_ms":1390.0,"median_remote_ready_ms":1685.2000000476837,"perf_summary":"ENF-PERF-001","runs":5}
```
