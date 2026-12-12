# 11 — Performance

## 1. Machine de référence

Les budgets ci-dessous sont des **valeurs provisoires**. Ils sont mesurés au jalon 1 sur un squelette de l'application (ENF-PERF-011), puis fixés **par plateforme et par format de paquet** dans `docs/perf-budgets.md`. Toute modification ultérieure passe par une ADR.

Protocole (objection B-13) :
- **Où** : les runners CI de GitHub, dont le type exact (nombre de vCPU, mémoire) est noté dans chaque résultat, plus une mesure manuelle sur un poste réel par OS au jalon 7. Les budgets de latence s'appliquent au runner, pas à une « machine de référence » abstraite.
- **Combien** : 5 répétitions ; on retient la médiane ; un résultat est en échec s'il dépasse le budget de plus de 10 %.
- **Quoi** : artefact « release instrumenté » (ENF-TST-010 : profil `release` + `test-fakes`, jamais publié), faux Colab avec 100 ms de latence simulée. Les tailles de binaire et de paquet (ENF-PERF-003) sont mesurées, elles, sur les artefacts publiés.
- **Mémoire** : RSS du processus principal ; « webview comprise » = somme des processus enfants (Windows, Linux) ou des processus WebKit dont le processus responsable est l'application (macOS, outil de mesure documenté au jalon 1). Si la mesure macOS n'est pas fiable, le budget est marqué « non mesuré » pour macOS, et non supposé tenu.

## 2. Budgets

| ID | Niv. | Budget | Mesure | J |
|---|---|---|---|---|
| ENF-PERF-001 | DOIT | Démarrage à froid jusqu'au premier écran interactif (données locales affichées) ≤ 2 s ; données distantes affichées ≤ 4 s. | [mesure] Test de démarrage instrumenté (horodatage du premier rendu), médiane de 5 lancements. | 2 |
| ENF-PERF-002 | DOIT | Mémoire du processus principal (hors processus de la webview) ≤ 80 Mio au repos après 1 h ; ensemble processus webview compris ≤ 350 Mio. | [mesure] Mesure RSS par OS en CI nocturne. | 7 |
| ENF-PERF-003 | DOIT | Taille de l'installateur ≤ 25 Mio par plateforme ; binaire principal ≤ 20 Mio. | [ci] Vérification dans le workflow de release (échec si dépassé). Budget révisé par format au jalon 1 (ENF-PERF-011) : l'AppImage, qui embarque WebKitGTK, a son propre budget, et `collabview-cli` est compté. | 7 |
| ENF-PERF-004 | DOIT | Latence IPC des commandes locales (sans appel réseau) p95 ≤ 50 ms, y compris pendant une écriture de sortie soutenue. | [mesure] Banc d'essai automatisé. **Critère découpé par jalon (décision du 2026-12-12)** : **jalon 4** : p95 des commandes locales, base comprise (`notice_list`, `settings_get`, `auth_status`, `project_list`, `data_status`), mesuré dans la webview sur l'artefact release instrumenté (`docs/evidence/ENF-PERF-004.md`) ; la partie « pendant une écriture de sortie soutenue » est mesurée au **jalon 5**, quand les runs écrivent leur sortie (au jalon 4, aucune commande n'en écrit ; la réactivité pendant une écriture massive dans `outputs.sqlite3` est couverte par ENF-CNC-005). | 4 |
| ENF-PERF-005 | DOIT | Sortie en direct : 2 Mio/s soutenus pendant 60 s **sans perte jusqu'au plafond de conservation** (EXF-DAT-020) ; au-delà, troncature définie par EXF-RUN-014. Pas de croissance mémoire non bornée ; si l'interface consomme moins vite, les lots sont fusionnés (back-pressure) et l'interface affiche « sortie accélérée » au lieu de bloquer. | [mesure] Banc : générateur de 120 Mio sur faux Colab avec plafond de 10 Mio → 10 Mio conservés, un seul marqueur `gap` cohérent, mémoire stable ± 20 Mio. | 5 |
| ENF-PERF-006 | DOIT | Interface fluide pendant le flux : réponse à une interaction ≤ 100 ms ; au plus 2 000 lignes dans le DOM. | [test] Test e2e avec mesure `performance.now()`. | 5 |
| ENF-PERF-007 | DOIT | Listes (projets, runs, historique) : page de 50 éléments en ≤ 100 ms avec 100 000 runs en base (pagination par curseur, index adaptés). | [mesure] Banc sur base générée. | 4 |
| ENF-PERF-008 | DOIT | Transfert de fichiers : en téléchargement (`GET` avec `Range`), débit ≥ 80 % de celui de `curl` téléchargeant le même fichier par les mêmes plages ; en envoi, débit utile ≥ 80 % de celui de `curl` envoyant **les mêmes corps JSON base64** pré-calculés (la référence inclut donc le surcoût base64). Mémoire bornée (≤ 2 morceaux en mémoire à la fois). | [mesure] Banc sur faux Colab, fichier de 512 Mio, protocole du §1. | 5 |
| ENF-PERF-009 | DOIT | Sortie conservée par run ≤ 10 Mio par défaut (EXF-DAT-020) ; lecture paginée par tranches de 1 Mio au plus. | [test] Test : run de 30 Mio → `run_output_page` refuse `max_bytes` > 1 Mio ; lecture complète en 10 pages. | 5 |
| ENF-PERF-011 | DOIT | Mesure de tous les budgets de ce tableau sur un squelette (fenêtre, IPC, base, faux Colab) au jalon 1, sur les trois OS, et fixation des budgets par plateforme et par format de paquet dans `docs/perf-budgets.md`. **Windows seul tant que la cible est Windows seul ([00](00-index.md) §9, décision du 2026-12-11)** : Linux et macOS sont mesurés quand le porteur du projet les réintroduit comme cibles, et ne bloquent pas la livraison des jalons d'ici là. Un budget qui dépend d'une fonction d'un jalon futur est marqué « à mesurer au jalon N », jamais estimé (ajout du 2026-12-12). | [consigné] Fichier présent avec les mesures brutes et le type de runner (ou de poste). | 2 |
| ENF-PERF-010 | DOIT | Au repos (aucun run, aucun écran ouvert sur des données distantes), l'application fait au plus 1 appel `runtimes.list` par minute et 0 appel au runtime. | [test] Test sur faux Colab, comptage sur 1 h simulée. | 3 |

## 3. Stratégie

- **Flux plutôt que chargement** : la sortie est lue par plages, stockée par morceaux, envoyée à l'interface par lots (100 ms ou 64 Kio).
- **Back-pressure** : canal borné entre le `RunWorker` et l'émetteur IPC ; canal plein → fusion des lots en attente (aucune donnée perdue en base, seule la granularité d'affichage change).
- **Pagination par curseur** (clé `created_at, id`), jamais par décalage.
- **Caches courts** : abonnement et types de runtime 10 min, invalidés par l'action « actualiser ».
- **Écritures groupées** : morceaux de sortie insérés par transaction toutes les 500 ms au plus.
- **Profil de build** (pratique LockNote) : `lto = true`, `codegen-units = 1`, `strip = true`, `opt-level = 3` (et non `"z"` : la priorité est la latence, la taille reste sous budget ; à remesurer).
