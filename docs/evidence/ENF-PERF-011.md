# ENF-PERF-011 : mesures du squelette et budgets par plateforme

Exigence (11 §2) : mesure de tous les budgets du tableau de 11 §2 sur un
squelette (fenêtre, IPC, base, faux Colab), et fixation des budgets par
plateforme et par format de paquet dans `docs/perf-budgets.md`. Critère :
`[consigné]` fichier présent avec les mesures brutes et le type de runner
(ou de poste).

Critère amendé le 2026-12-12 (11 §2, ligne ENF-PERF-011) : **Windows seul**
tant que la cible est Windows seul (`colab-dashboard/specs/00-index.md` §9,
décision du 2026-12-11) ; Linux et macOS seront mesurés quand ils
redeviendront cibles. Un budget qui dépend d'une fonction d'un jalon futur
est marqué « à mesurer au jalon N », jamais estimé.

## Preuve

- Mesures brutes, poste, méthode et budgets fixés : **`docs/perf-budgets.md`**.
- Bancs reproductibles (ignorés par défaut, lancés à part) :
  - `crates/app/tests/startup_perf.rs` : démarrage (ENF-PERF-001),
    aller-retour IPC, appels au faux Colab, mémoire au repos, appels
    `runtimes.list` au repos ;
  - `crates/store/tests/perf.rs` : ouverture et migrations de la base,
    page de 50 runs sur 100 000 (ENF-PERF-007, anticipée) ;
  - taille du binaire publié : commande citée dans `docs/perf-budgets.md`
    (information seulement, ENF-PERF-003 retirée par l'ADR-011).

## Limites consignées

- Mesures faites sur un poste de développement (machine virtuelle VMware,
  détail dans `docs/perf-budgets.md` §1), pas sur un runner GitHub : 11 §1
  prévoit le runner CI comme référence des budgets de latence. Le banc est
  prêt pour la CI (variables d'environnement identiques aux e2e) ; tant
  qu'il n'y tourne pas, les budgets de latence fixés valent pour ce poste.
- Budgets dont la fonction n'existe pas au jalon 2 : listés « à mesurer
  au jalon N » dans `docs/perf-budgets.md` §3.
