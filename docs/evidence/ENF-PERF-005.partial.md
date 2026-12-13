# ENF-PERF-005 : sortie en direct à 2 Mio/s (jalon 5, lot D) — preuve **partielle**

> Fichier `ENF-PERF-005.partial.md` : la matrice de traçabilité
> (`cargo xtask traceability`) l'affiche comme preuve partielle, jamais
> comme preuve. Le banc de bout en bout du lot B le remplacera par
> `ENF-PERF-005.md`.

Exigence (11 §2) : 2 Mio/s soutenus pendant 60 s sans perte jusqu'au
plafond de conservation ; au-delà, troncature d'EXF-RUN-014 ; pas de
croissance mémoire non bornée ; si l'interface consomme moins vite, lots
fusionnés et « sortie accélérée ». Critère : `[mesure]` banc : générateur
de 120 Mio sur faux Colab, plafond de 10 Mio → 10 Mio conservés, un seul
`gap` cohérent, mémoire stable ± 20 Mio.

## 1. Résultat (2026-12-12) : **partiel**

| Mesure | Valeur | Attendu | État |
|---|---|---|---|
| Volume écrit | 120 Mio en 60,7 s (1,98 Mio/s) | 120 Mio à 2 Mio/s | tenu |
| Sortie conservée | 10 485 760 octets (10 Mio) | 10 Mio | tenu |
| Trou | un seul, `from` = 1 048 576 (fin de la tête), `to` = 116 391 936, `end` = 125 829 120 | un seul, cohérent | tenu |
| Abonné lent (40 ms par lot) | 371 lots, dont 186 fusionnés (`accelerated`), rattrapé jusqu'à `end` | fusion, jamais de blocage | tenu |
| Mémoire privée du processus (6 relevés, toutes les 10 s) | 6,5 à 9,3 Mio, écart 2,8 Mio | ± 20 Mio | tenu |

Relevé brut :

```
ENF-PERF-005 {"batches":371,"end":125829120,"fused_batches":186,"gap":{"from":1048576,"to":116391936},"local_commands":2685,"local_max_ms":113.6905,"local_p95_ms":4.0938,"private_bytes_samples":[6844416,7393280,7176192,7417856,9773056,7536640],"private_bytes_spread_mib":2.79296875,"rate_mib_s":1.9764716694815603,"retained_bytes":10485760,"subscriber_caught_up_to":125829120,"write_seconds":60.7142525,"written_mib":120}
```

**Pourquoi partiel** : la sortie est produite par l'écrivain de
l'application (`AppServices::record_output`, celui qu'appellera le suivi
des runs), pas encore lue dans `output.log` d'un faux Colab : la lecture
incrémentale du runtime et le lancement arrivent au **lot B**. Le banc
doit être rejoué alors, de bout en bout (faux Colab → base → canal →
webview). Les commandes locales mesurées pendant l'écriture (ENF-PERF-004)
le sont côté services ; elles seront remesurées dans la webview au lot B
(`ENF-PERF-004.md` §4).

## 2. Méthode

- Test `bench_perf_005_120_mib_at_2_mib_per_s_keeps_10_mib_one_gap_stable_memory`
  (`crates/app/tests/runs.rs`, ignoré par défaut), build release :

```
cargo test --release -p collabview-app --test runs -- --ignored --nocapture bench_
```

- Base SQLite temporaire, configuration par défaut (`retention.run_output_max_mib = 10`),
  aucun accès réseau, rien dans `%APPDATA%\collabview`.
- Morceaux de 64 Kio cadencés toutes les 31,25 ms ; un abonné simulé qui
  met 40 ms par lot (affichage lent) ; mémoire privée lue par
  `Get-Process` (PowerShell) toutes les 320 écritures.
- Poste : `docs/perf-budgets.md` §1 (machine virtuelle VMware, i5-13600K,
  Windows 11).
