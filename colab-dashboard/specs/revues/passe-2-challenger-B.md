# Passe 2 — Challenger B : vérification des corrections

Date : 2026-12-11. Sources : `passe-1-reponses.md` et `git diff 026358d f04dc6a -- colab-dashboard/specs`, contrôlés sur le texte des specs.

## Statut des objections

| N° | Statut | Constat |
|---|---|---|
| B-01 | **Décision du porteur du projet** : la question est posée, avec deux défauts | La proposition et ses options sont claires et honnêtes (05 §2, ADR-009, Q7, EXF-AUTH-015/016), et le conflit avec le cahier est nommé. Premier défaut : ADR-009 « Alternatives écartées » écrit toujours « Client distribué par le projet : à réévaluer », ce qui contredit la décision proposée (modèle B obligatoire avant la 1.0). Le tableau 05 §2 garde aussi « A (v1, choix de conception) ». Second défaut : le modèle B dépend d'une vérification Google dont le coût et l'issue sont inconnus (EXF-VAL-004), et aucune issue n'est écrite pour le cas où elle serait refusée ou trop coûteuse. |
| B-02 | Levée | Personas en 01 §2 bis ; EXF-RUN-013 et EXF-UI-007 sont testables. |
| B-03 | Levée | EXF-CST-002 : confirmation native, coût « inconnu », `cap_not_applicable` ; 12 §4 est aligné. |
| B-04 | Levée | Taux nullable, `first_seen_at`, et `CHECK (origin = 'discovered' OR requested_at IS NOT NULL)`. |
| B-05 | Levée | 08 §1 bis (store, routeur, `mount/dispose`, dialogues), EXF-IPC-006, EXF-UI-008. |
| B-06 | Levée | ENF-SUP-004 : `happy-dom`, `axe-core` injecté, `fantoccini`, scripts maison. |
| B-07 | Levée | Matrice par OS, ENF-TST-009, et ENF-QUA-003 qui bloque le tag si `main` est rouge sous macOS. |
| B-08 | Levée | Comptage : les 300 lignes sont typées. 208 `[test]`, 38 `[ci]`, 24 `[consigné]`, 21 `[revue]`, 6 `[mesure]` ; seule ENF-SEC-004, retirée, n'a pas de type. Le fichier `milestones.toml` et le lien `# req:` rendent le script crédible. |
| B-09 | **Partiellement levée** | Les doublures sont bien sous la fonctionnalité `test-fakes`, absente du `release`, sans variable de contournement. Cette correction crée la régression R-1 ci-dessous. |
| B-10 | Levée | Contrat Jupyter observé (ENF-COL-012) ; le lanceur est testé avec de vrais processus sous Linux (ENF-COL-013). |
| B-11 | **Partiellement levée** | La séparation entre `outputs.sqlite3` et les sauvegardes est bonne, ainsi que le plafond de 2 Gio et le contrôle en tâche de fond. Il manque trois choses : la colonne `output_purged` (voir R-3) ; pour `outputs.sqlite3`, la gestion de version, les migrations, le refus d'une base trop récente (`DB_TOO_NEW`) et le contrôle d'intégrité ; et la suppression entre les deux fichiers. Sans clé étrangère, la suppression d'un projet (EXF-PRJ-002, « sorties en base ») n'est pas atomique : un plantage laisse des sorties orphelines, comptées dans le plafond et jamais purgées. |
| B-12 | Levée | Formule « sans perte jusqu'au plafond », marqueur `gap` (EXF-RUN-014), banc de 120 Mio cohérent. |
| B-13 | Levée | Budgets provisoires, protocole écrit, ENF-PERF-011 au jalon 1, macOS marqué « non mesuré » au lieu d'être supposé tenu. Le protocole est toutefois touché par R-1. |
| B-14 | **Partiellement levée** | Le `setup` est maintenant un run, avec `setup_status`. Trois manques. (1) **Valeurs des paramètres du `setup`** : EXF-RUN-002 le lance automatiquement, mais rien ne dit d'où viennent `model_repo` et `model_revision` (14 §2). Le formulaire EXF-RUN-013 ne concerne que le run principal. (2) La clé `(runtime, prompt, version)` ignore les paramètres. Scénario : on change `model_repo` sans nouvelle version, le `setup` n'est pas relancé, et le run utilise un autre modèle que celui demandé. (3) R-2. |
| B-15 | Levée | EXF-PRJ-006 : aucun chemin, paramètres `files`, et un test qui vérifie l'absence de chemin. |
| B-16 | Levée | EXF-CST-018/019 et EXF-AUTH-017 ; la piste de la durée lue dans la réponse est gardée comme hypothèse (Q19). |
| B-17 | Levée | ENF-CNC-006 : verrou d'OS, `APP_RUNNING`, code de sortie 3, test à deux processus. |
| B-18 | Levée | EXF-UI-010, avec un test e2e « frappe dans l'éditeur ». |
| B-19 | **Décision du porteur du projet** : la question est posée de façon incomplète | 00 §8 est honnête sur la portée : « proposé, non appliqué », avec des raisons ligne par ligne. Mais une seule option est proposée, et son effet est marginal (jalon 1 : 96 → 92 ; 7 DOIT de moins sur 287). Il n'est pas dit que les corrections de la passe 1 ont fait passer le jalon 1 de 89 à 96 et le total de 250 à 287 DOIT. Il manque une option « socle strict » alignée sur le cahier §8 (jalon 1 = espace de travail, CI, journaux, configuration, OAuth, coffre, client Colab, faux Colab ; le reste repoussé au jalon où il sert), avec son chiffrage, pour que le porteur du projet choisisse vraiment. |
| B-20 | **Partiellement levée** | Les chemins publiables, l'exclusion du cadrage et des revues, et le recopiage des taux sont corrects. Voir toutefois R-4. |
| B-21 | Levée | 01 §4 bis (écarts), configuration exhaustive, EXF-IPC-004 étendue. |
| B-22 | Levée | EXF-UI-009, ENF-ACC-005/006. |
| B-23 | Levée | ENF-LIV-024, EXF-UI-001 au jalon 3, ENF-SEC-008 (sensible), arcs corrigés. |
| B-24 | Levée | Les hypothèses restent des hypothèses (Q20) ; ENF-LIV-023 et ENF-LIV-006. |

## Régressions et incohérences introduites

| N° | Gravité | Constat | Correction |
|---|---|---|---|
| R-1 | Majeure | 11 §1 mesure les budgets sur un « build `release`, faux Colab ». 12 §1 lance l'e2e sur l'« application Tauri réelle + faux Colab ». Mais ENF-TST-004 retire `test-fakes` du `release`, et n'admet aucune variable de contournement ni aucun hôte de substitution (le garde ENF-COL-011 n'existe qu'« en build de test »). Un binaire `release` ne peut donc pas viser le faux Colab, ni passer les boîtes natives d'ENF-SEC-008, que WebDriver ne sait pas cliquer. Les critères `[mesure]` et e2e sont donc impossibles à exécuter tels qu'ils sont écrits. | Définir un artefact « release instrumenté » : profil `release` avec `test-fakes`, jamais publié. Dire que l'e2e et les mesures portent sur cet artefact. Couvrir le binaire publié par un test de fumée manuel (12 §4) et par la vérification `cargo tree -e features` déjà prévue. |
| R-2 | Mineure | `setup_status.run_id REFERENCES run(id)` sans `ON DELETE`, avec `foreign_keys=ON`. La suppression des runs d'un projet (EXF-PRJ-002) échoue tant que ces lignes existent. Par ailleurs, l'état `running` reste figé après un plantage, et aucune règle de reprise n'est écrite. | `ON DELETE CASCADE` ; au redémarrage, `running` suit l'état du run associé. |
| R-3 | Mineure | EXF-DAT-025 parle de l'« indication `output_purged` », mais la table `run` n'a pas cette colonne. | Ajouter la colonne. |
| R-4 | Mineure | Le motif ENF-OSS-001 (« lettre de lecteur suivie de `\` ou `/` ») trouve `\\?\C:\x` dans EXF-ART-003 (07), qui fait pourtant partie des chemins publiables (`specs/`). Les jeux de test de `tests/` le contiendront aussi. La CI sera rouge dès le jalon 1. Le motif doit aussi exclure `https:/` (une lettre précédée d'une autre lettre). | Ancrer le motif ; ajouter une liste d'exceptions versionnée et justifiée, ligne par ligne. |
| R-5 | Mineure | ADR-009 se contredit (voir B-01). | Aligner « Alternatives écartées » et le tableau 05 §2. |

Contrôles demandés, sans autre anomalie :
- **Préfixes de type** : complets et cohérents avec 00 §2.
- **Budgets** : leur caractère provisoire est assumé et encadré (ADR pour toute modification).
- **Exécution `setup`** et **base séparée des sorties** : voir B-14, B-11, R-2 et R-3.
- **Doublures sous option de compilation** : voir R-1.
- **Découpage du périmètre** : voir B-19.

## Verdict

**Acceptable sous réserve.** Il n'y a plus d'objection bloquante de mon côté. Les corrections résiduelles sont locales et ne demandent pas de troisième passe complète. Il suffit qu'un relecteur vérifie le diff.

- **Majeures**, à corriger avant le jalon indiqué :
  1. R-1, artefact de test pour l'e2e et les mesures (avant le jalon 1) ;
  2. B-14, valeurs des paramètres du `setup` et clé de réexécution qui inclut les paramètres (avant le jalon 5).
- **Mineures** : B-11 (version, migrations et suppression entre fichiers pour `outputs.sqlite3`), R-2, R-3, R-4, R-5.
- **Décisions du porteur du projet** : Q7 / B-01, à compléter par l'issue en cas de refus de la vérification Google ; Q17 / B-19, à compléter par une option « socle strict » chiffrée.
