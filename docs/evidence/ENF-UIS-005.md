# ENF-UIS-005 : modèle d'isolation, mesure et décision consignées

Exigence (08 §5, PEUT) : modèle d'isolation de Tauri activé si compatible
avec les budgets de performance. Critère : `[consigné]` mesure de l'impact
sur ENF-PERF-001 et ENF-PERF-004, décision consignée dans un ADR.

## 1. Décision

Le modèle d'isolation n'est **pas activé**. La décision est proposée dans
[ADR-010](../../colab-dashboard/specs/adr/ADR-010-modele-isolation.md),
statut « proposé » au 2026-12-12, à trancher par le porteur du projet.
ENF-PERF-001 et ENF-PERF-004 tiennent avec l'isolation. En revanche,
l'arbre WebView2 prend un processus de rendu et 56,5 Mio de plus, ce qui
dépasse ENF-PERF-002. Le démarrage local perd 40 % de sa marge, et le
cadre d'isolation reste visible sous la CSP stricte. La configuration
livrée est inchangée.

## 2. Méthode (2026-12-12)

- Banc `crates/app/tests/startup_perf.rs` sans changement, avec la méthode
  de `docs/evidence/ENF-PERF-001.md` §2 à §4 et de `docs/perf-budgets.md`
  §2. Artefact « release instrumenté » (`--features test-fakes`), faux Colab
  avec 100 ms de latence et faux OAuth sur 127.0.0.1, coffre de test,
  dossiers temporaires injectés (`--config-dir=`, `--data-dir=`). Jamais le
  vrai Google, le vrai Colab ni `%APPDATA%\collabview`.
- Poste de `docs/perf-budgets.md` §1 : VM VMware, i5-13600K, 14 processeurs
  logiques, 40 Gio, Windows 11 Professionnel 26200, WebView2 et msedgedriver
  159.0.4402.55, tauri-driver 2.2.0, rustc 1.100.0, Node 24.21.0. Poste non
  isolé : d'autres sessions de travail tournaient.
- Binaires construits depuis le même arbre (HEAD `8c00c85`, `ui/dist`
  reconstruit) :
  - **A**, sans isolation (configuration livrée) : SHA-256
    `d11bf0bbed17eca30412bf9bd0d9fadc7ee6d74a9025085daefdd0111464001f` ;
  - **B**, avec isolation : fonctionnalité `isolation` de `tauri` et de
    `tauri-build`, `app.security.pattern = {"use": "isolation", "options":
    {"dir": "../../ui/isolation"}}`, application d'isolation de deux
    fichiers dont le crochet transmet le message sans le modifier. SHA-256
    `f4202fe2c6c3ff930ade437b35f648336a411b75c4ce3414a673626c24c28364`.
- Quatre séries de 5 lancements, alternées pour répartir la dérive de
  charge du poste : B1 (06:53–07:02), A1 (07:02–07:11), B2 (07:11–07:19),
  A2 (07:19–07:28). Soit **10 lancements par configuration**, médiane
  retenue. Les quatre séries ont réussi (`test result: ok`), et le banc a
  vérifié les budgets de chaque série.
- Commande, par série :
  `cargo test --locked -p collabview-app --test startup_perf -- --ignored --nocapture --test-threads=1`
  avec `E2E_COLLABVIEW_APP` (binaire A ou B), `E2E_TAURI_DRIVER`,
  `E2E_MSEDGEDRIVER` et `PERF_OUT`.

## 3. Valeurs brutes

Temps en ms depuis la création du processus. IPC : p95 sur n = 200, 200,
100, 5 et 5 appels. Mémoire après 60 s de repos, en Mio (2^20 octets).

| Lancement | Navigation | Locales | Distantes | `notice_list` p95 | `settings_get` p95 | `auth_status` p95 | `runtime_list` p95 | `catalog_get` p95 | Arbre, ens. de travail | Arbre, privé | Processus |
|---|---|---|---|---|---|---|---|---|---|---|---|
| A1#1 | 1 537 | 1 661 | 1 840 | 2,6 | 2,9 | 2,2 | 112,1 | 224,5 | 362,7 | 113,2 | 8 |
| A1#2 | 1 419 | 1 505 | 1 721 | 3,1 | 2,8 | 2,1 | 117,1 | 226,8 | 352,1 | 113,2 | 8 |
| A1#3 | 1 671 | 1 841 | 2 039 | 4,7 | 5,0 | 3,6 | 116,9 | 230,3 | 350,3 | 110,0 | 8 |
| A1#4 | 1 648 | 1 741 | 1 963 | 2,3 | 2,3 | 2,7 | 113,8 | 224,0 | 345,6 | 108,7 | 8 |
| A1#5 | 1 439 | 1 566 | 1 749 | 2,3 | 2,2 | 2,1 | 118,3 | 232,5 | 349,9 | 109,8 | 8 |
| A2#1 | 1 459 | 1 544 | 1 742 | 2,2 | 2,7 | 2,1 | 113,9 | 223,8 | 355,5 | 109,2 | 8 |
| A2#2 | 1 636 | 1 758 | 1 968 | 2,0 | 2,2 | 2,2 | 114,1 | 230,4 | 360,9 | 112,2 | 8 |
| A2#3 | 1 361 | 1 460 | 1 672 | 2,3 | 2,3 | 1,9 | 117,2 | 228,9 | 345,4 | 108,6 | 8 |
| A2#4 | 1 307 | 1 404 | 1 603 | 2,0 | 2,0 | 1,7 | 112,9 | 228,2 | 352,6 | 112,3 | 8 |
| A2#5 | 1 542 | 1 648 | 1 861 | 2,6 | 2,6 | 2,7 | 117,3 | 228,4 | 346,7 | 109,9 | 8 |
| **A, médiane** | **1 498** | **1 607** | **1 794** | **2,3** | **2,5** | **2,1** | **115,5** | **228,3** | **351,2** | **109,9** | 8 |
| B1#1 | 1 720 | 1 949 | 2 132 | 4,0 | 3,7 | 3,6 | 116,1 | 230,9 | 417,8 | 132,8 | 9 |
| B1#2 | 1 427 | 1 646 | 1 849 | 3,4 | 4,7 | 3,9 | 113,4 | 229,7 | 407,9 | 138,2 | 9 |
| B1#3 | 1 401 | 1 573 | 1 769 | 2,5 | 2,5 | 3,2 | 115,5 | 229,8 | 408,9 | 135,6 | 9 |
| B1#4 | 1 339 | 1 526 | 1 728 | 3,5 | 3,5 | 2,7 | 114,1 | 230,2 | 404,5 | 133,9 | 9 |
| B1#5 | 1 434 | 1 648 | 1 846 | 3,3 | 4,1 | 3,6 | 122,3 | 228,7 | 404,7 | 134,1 | 9 |
| B2#1 | 1 423 | 1 657 | 1 851 | 3,6 | 3,8 | 3,4 | 114,8 | 230,0 | 410,0 | 139,1 | 9 |
| B2#2 | 1 634 | 1 874 | 2 054 | 5,4 | 3,9 | 3,8 | 117,4 | 235,8 | 408,1 | 136,4 | 9 |
| B2#3 | 3 169 | 3 996 | 4 187 | 16,8 | 10,5 | 13,2 | 131,7 | 227,8 | 407,1 | 136,0 | 9 |
| B2#4 | 1 687 | 1 960 | 2 159 | 7,4 | 4,2 | 5,6 | 114,8 | 228,8 | 405,5 | 136,4 | 9 |
| B2#5 | 1 688 | 1 903 | 2 108 | 4,9 | 3,4 | 2,7 | 116,7 | 242,9 | 407,4 | 136,1 | 9 |
| **B, médiane** | **1 534** | **1 766** | **1 953** | **3,8** | **3,9** | **3,6** | **115,8** | **229,9** | **407,7** | **136,1** | 9 |

Phases tirées des mêmes lignes (médianes de 10) :
- début de navigation → données locales : A 102 ms, B 224 ms. Toutes les
  valeurs de B (172 à 827 ms) dépassent toutes celles de A (85 à 170 ms) ;
- avant l'interface (journal : entrée de `run` → ligne « démarrage ») :
  A 990 ms, B 986 ms, donc aucun effet ;
- processus principal seul : ensemble de travail 32,3 Mio dans les deux
  configurations.

Le lancement B2#3 est lent sur toutes les phases, y compris avant
l'interface (navigation à 3 169 ms). Comme le lancement 5 de
`docs/evidence/ENF-PERF-001.md`, il désigne une charge extérieure
(hypothèse, charge non mesurée). Il ne change aucune médiane de plus de
quelques ms.

Résumés du banc (`PERF_OUT`, une ligne par série, champs utiles arrondis à 0,1) :

```
A1 {"median_local_ready_ms":1661.1,"median_remote_ready_ms":1839.7,"median_ipc_p95_ms":{"notice_list":2.6,"settings_get":2.8,"auth_status":2.2,"runtime_list":116.9,"catalog_get":226.8}}
A2 {"median_local_ready_ms":1544.1,"median_remote_ready_ms":1742.2,"median_ipc_p95_ms":{"notice_list":2.2,"settings_get":2.3,"auth_status":2.1,"runtime_list":114.1,"catalog_get":228.4}}
B1 {"median_local_ready_ms":1645.5,"median_remote_ready_ms":1846.3,"median_ipc_p95_ms":{"notice_list":3.4,"settings_get":3.7,"auth_status":3.6,"runtime_list":115.5,"catalog_get":229.8}}
B2 {"median_local_ready_ms":1903.1,"median_remote_ready_ms":2107.5,"median_ipc_p95_ms":{"notice_list":5.4,"settings_get":3.9,"auth_status":3.8,"runtime_list":116.7,"catalog_get":230.0}}
```

Tailles, `cargo build --release --locked -p collabview-app` sans
`test-fakes` : A 20 417 024 o, B 20 508 672 o (+91 648 o).

## 4. Compatibilité (binaire B)

Le test e2e a été écrit pour l'essai, puis retiré avec la configuration
(ADR-010, « Conséquences »). Il passait le binaire de test à tauri-driver,
avec dossiers temporaires et sans services distants. Constats :
- toutes les commandes passent par le cadre `#__tauri_isolation__`
  (`sandbox="allow-scripts"`, origine
  `http://isolation-<uuid>.localhost/`) : messages renvoyés par une
  origine opaque `null`, de forme `{contentType, nonce, payload}`, nonce de
  12 octets ; réponses reçues ;
- une commande hors capabilities (`plugin:opener|open_url`) reste
  refusée ;
- la CSP de la page tient : un script en ligne injecté est bloqué
  (`script-src-elem inline`), sans autre violation pendant les appels ;
- les e2e `enf_uis_001_*`, `enf_uis_004_*` et `enf_acc_005_*` passent ;
- **défaut** : le `<style>` en ligne que Tauri injecte pour cacher le
  cadre est bloqué par `style-src 'self'`. Le cadre reste visible
  (`display: inline`, 304 × 154 px) ;
- sur A, le même test échoue comme attendu (« cadre d'isolation
  absent »).

Second processus de rendu : un lancement de A et un de B, avec la liste
des processus descendants et de leur type. A compte 1 `renderer`, B en
compte 2 (le second à environ 45 Mio). Ce lancement direct, avec dossiers
temporaires injectés, a utilisé le profil WebView2 de l'identifiant
instrumenté (`%LOCALAPPDATA%\io.github.ctardy.collabview.instrumented`),
jamais celui de l'application installée ni `%APPDATA%\collabview`.
