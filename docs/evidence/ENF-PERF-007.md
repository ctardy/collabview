# ENF-PERF-007 : page de 50 éléments avec 100 000 runs (jalon 4)

Exigence (11 §2) : listes (projets, runs, historique) : page de 50
éléments en ≤ 100 ms avec 100 000 runs en base (pagination par curseur,
index adaptés). Critère : `[mesure]` banc sur base générée.

## 1. Résultat (2026-12-12)

| Mesure (médiane de 5) | Valeur | Budget | Échec si > (11 §1, + 10 %) | État |
|---|---|---|---|---|
| Première page de 50 runs d'un projet qui en compte 100 000 | **0,528 ms** | 100 ms | 110 ms | **tenu** |
| Page de 50 runs après 50 000 runs (curseur profond) | **8,045 ms** | 100 ms | 110 ms | **tenu** |

Valeurs brutes (ms) : première page 17,077 ; 1,561 ; 0,250 ; 0,193 ;
0,528. Page profonde 7,809 ; 6,497 ; 8,045 ; 12,878 ; 11,703. Génération
des 100 000 runs : 2 103,6 ms. Mesures voisines du même banc : ouverture
d'une base neuve avec migrations 16,2 ms, réouverture 6,6 ms (médianes).

Commande (profil `release`, poste de `docs/perf-budgets.md` §1 : machine
virtuelle VMware, i5-13600K, 14 processeurs logiques, Windows 11) :

```
cargo test --release --locked -p collabview-store --test perf -- --ignored --nocapture --test-threads=1
```

Test : `enf_perf_007_page_of_50_runs_among_100k_measured`
(`crates/store/tests/perf.rs`), base temporaire, aucune donnée personnelle.

## 2. Portée

- Mesuré : la requête paginée de `collabview-store` (curseur, index
  `run_by_project` sur `run(project_id, created_at DESC)`), sans l'IPC. Au jalon 4, aucune
  commande IPC ne liste les runs (`run_list` arrive au jalon 5, 08 §4) ;
  la latence IPC d'une liste lue en base est mesurée pour `project_list`
  (page de 50) dans `ENF-PERF-004.md`.
- Les listes de projets et d'historique utilisent la même pagination par
  curseur (EXF-IPC-004) ; la liste des projets, bornée par les projets de
  l'utilisateur, n'atteint pas 100 000 lignes.
