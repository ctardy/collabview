# Passe 2 — Challenger A : vérification des corrections

Base : `passe-1-reponses.md` et l'état de la spec au commit `f04dc6a` (diff `026358d..f04dc6a`). Fichiers relus : 02, 03, 04, 05, 06, 07, 08, 09, 13, ADR-007 et ADR-008.

Remarque sur A-01 : la citation MCP « repeating the identical call waits for it instead of creating another » figure bien dans la ligne `create_runtime` de https://developers.google.com/colab/api/reference/mcp, consultée le 2026-12-11. Le Rédacteur peut l'utiliser.

## Statut des objections

| ID | Statut | Justification |
|---|---|---|
| A-01 | **partiellement levée** | Le rejeu du `POST` et EXF-RTM-003 (cas a, b, c) corrigent bien l'orphelin. Il reste deux problèmes. **R-1** : le rejeu n'est pas borné dans le temps (voir les régressions). **R-2** : la machine à états n'a pas été mise à jour. En 03 §3.2, `failed --> [*]` reste un état final et il n'existe aucun arc `failed → starting`. Or la nouvelle ligne de 06 §5 (« local `requested` ou `failed` → rattaché, état `starting` ou `ready` ») déclenche exactement cette transition, qu'EXF-DAT-005 classe `IllegalTransition`. Les deux tests ne peuvent pas passer ensemble. |
| A-02 | levée | 04 §4 ne relance plus que les PUT d'une seule requête. L'empreinte des entrées est vérifiée par le lanceur à partir de `in.manifest.json`, envoyé en dernier (EXF-RUN-011, 07 §3). La sémantique de `chunk` est renvoyée au jalon 0 (Q18). |
| A-03 | levée | EXF-COL-006 sépare les deux 404 par un appel de contrôle `GET /api/status`, et EXF-RUN-012 traite l'absence de fichier comme un état normal. Les deux sont testables et confirmés au jalon 0. |
| A-04 | levée | ENF-CNC-006 (verrou de l'OS, refus de la CLI avec le code 3) et `delete_if_equals` corrigent la course décrite. Reste un point mineur, **R-6**. |
| A-05 | **partiellement levée** | ENF-SEC-008 et les boîtes de dialogue natives sont corrects. Mais `settings_save` (08 §4) reste une commande IPC sans aucune confirmation native, et ce sont ses valeurs qui déclenchent les garde-fous. Une webview compromise peut vider `expensive_accelerators` ou baisser `rates.A100`, puis appeler `runtime_create` sur un A100 : aucune boîte de dialogue n'apparaît et les plafonds sont faussés. ENF-SEC-008 dit « relèvement d'un plafond » sans préciser si une modification par `settings_save` est couverte. **R-3**. |
| A-06 | levée | EXF-IPC-005 et ENF-UIS-002 sont cohérents avec EXF-PRJ-003, EXF-ART-005 et EXF-AUTH-008/013. |
| A-07 | levée | Fonctionnalités par OS, `compile_error!`, ENF-AUTH-005. |
| A-08 | levée | ENF-AUTH-006. |
| A-09 | levée | Manifeste signé, contrôles après signature, EXF-UPD-007, clé propre. |
| A-10 | levée | ENF-LIV-011, ENF-LIV-013. |
| A-11 | levée | EXF-RUN-006, ENF-COL-013. |
| A-12 | **partiellement levée** | EXF-RTM-009 corrige le cas de la base restaurée, mais introduit la régression **R-4** (voir ci-dessous). Autre angle mort, **R-5** : après la restauration, les runs en cours sur le runtime reclassé sont inconnus localement. Pour EXF-CST-011, un runtime « sans run » est inactif : il est donc arrêté au bout de 30 min, et le run détaché est tué. EXF-RTM-022 interdit en plus de sonder `cdash/runs/` pour s'en apercevoir. |
| A-13 | levée | EXF-PRJ-007 et 09 §3 ; risque résiduel écrit. |
| A-14 | levée | EXF-ART-003 révisée, tests sur les trois OS. |
| A-15 | levée | EXF-ART-007. |
| A-16 | levée | 02 §2. |
| A-17 | levée | EXF-DAT-007. |
| A-18 | levée | EXF-CST-020. |
| A-19 | levée | EXF-VAL-007. |

## Régressions et nouvelles failles

**R-1 (majeure) — le rejeu du `POST` peut ressusciter un runtime.** Scénario : plantage pendant un `requested`, puis la machine reste éteinte trois jours. Entre-temps, le runtime a été créé puis supprimé (dans le navigateur ou par Colab). Au redémarrage, EXF-RTM-003 rejoue le `POST`. Le `runtimeId` n'existe plus, donc il n'y a pas d'`ALREADY_EXISTS`. Le contrat Colab ne donne aucune durée de conservation du `requestId` (le document de découverte ne cite que AIP-155). Un nouveau GPU est donc créé sans que personne l'ait demandé. Ce rejeu ne revérifie ni le plafond journalier, ni EXF-RTM-007, ni la confirmation « type cher », qui date de trois jours.
*Correction* : ne rejouer que si `maintenant − requested_at` est inférieur à `creation_timeout_min`. Au-delà, n'utiliser que `runtimes.list` et `get` : runtime présent → rattaché ; absent → `failed`, sans aucun `POST`. Ajouter un test : `requested` vieux de 3 jours et runtime absent → zéro `create`.

**R-2 (majeure)** — contradiction entre la machine à états et la réconciliation (voir A-01). *Correction* : ajouter les arcs `requested → starting` (rejeu) et `failed → starting` (rattachement), ou faire rattacher le runtime par un nouveau `RuntimeSession` ; et mettre à jour EXF-DAT-005.

**R-3 (majeure)** — contournement des confirmations natives par `settings_save` (voir A-05). *Correction* : appliquer ENF-SEC-008 à toute modification de `guards.*`, `rates.*`, `expensive_accelerators`, `oauth.client_id` et `updates.enabled` faite par l'IPC, avec un test : `settings_save` qui vide `expensive_accelerators` → boîte de dialogue demandée.

**R-4 (majeure) — le préfixe `cd-` est commun à toutes les installations.** Scénario : le même compte Google est utilisé sur deux postes, ce qui est possible avec le modèle A puisque deux clients peuvent appartenir au même compte. Le poste B voit le runtime `cd-…` du poste A, le classe `app` (EXF-RTM-009) et l'arrête au bout de 30 min d'« inactivité », en plein run de A, parce qu'il ne connaît pas ce run. Avant la passe 2, ce runtime était `discovered` et protégé.
*Correction* : ajouter un identifiant d'installation au préfixe, par exemple `cd-<8 car. d'installation>-<ulid>` (38 caractères, sous la limite de 63 d'EXF-DAT-001), conservé hors de la base (dans la configuration) pour survivre à une restauration. Ne reclasser automatiquement que les runtimes de la même installation ; ceux d'une autre installation restent `discovered`.

**R-5 (mineure à majeure)** — arrêt à l'inactivité d'un runtime reclassé qui exécute un run détaché (voir A-12). *Correction* : pour un runtime reclassé, l'arrêt à l'inactivité demande une confirmation, ou bien une lecture unique de `cdash/runs/*/status.json` est autorisée par exception à EXF-RTM-022.

**R-6 (mineure)** — ENF-CNC-006 refuse `cdash-cli stop-all` pendant que l'application tourne. Si l'application est figée mais vivante (le verrou est tenu), il n'existe plus de voie d'arrêt d'urgence en dehors de l'interface. *Correction* : autoriser `stop-all` même quand le verrou est pris, puisque `delete` avec `allowMissing` est idempotent et que la commande n'écrit que l'état local des runtimes concernés ; ou documenter qu'il faut d'abord tuer le processus. Par ailleurs, la mise au premier plan de la première instance suppose un canal local entre processus (non précisé) : le citer dans les surfaces d'attaque (09 §2).

**Arrêt préventif (EXF-CST-018/019)** : pas de régression. La date d'expiration n'est utilisée que si elle est connue (EXF-AUTH-017), sinon l'interface affiche « inconnue ». Le comportement est explicite et testable. Point mineur : il ne s'applique qu'avec l'application ouverte, ce qui est déjà écrit en 06 §6.

## Verdict

**Non acceptable en l'état, mais proche.** 15 objections sur 19 sont levées. Les points résiduels sont localisés et peuvent être corrigés sans changer l'architecture.

Points résiduels par gravité :
- **Majeure** : R-1 (rejeu du `POST` non borné : création non voulue), R-2 (machine à états en contradiction avec la réconciliation), R-3 (`settings_save` contourne les confirmations natives), R-4 (préfixe `cd-` commun à toutes les installations : arrêt du runtime d'un autre poste).
- **Mineure** : R-5 (arrêt d'un run détaché après restauration, majeure si la restauration est fréquente), R-6 (CLI `stop-all` bloquée si l'application est figée ; canal entre instances non décrit).

Une fois R-1 à R-4 corrigés, avec leurs tests, la spec serait acceptable de mon point de vue.
