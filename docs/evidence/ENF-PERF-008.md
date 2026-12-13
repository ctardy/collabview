# ENF-PERF-008 : débit des transferts comparé à `curl` (jalon 5, lot A)

Exigence (11 §2) : en téléchargement (`GET` avec `Range`), débit ≥ 80 % de
celui de `curl` téléchargeant le même fichier par les mêmes plages ; en
envoi, débit utile ≥ 80 % de celui de `curl` envoyant les mêmes corps JSON
base64 pré-calculés ; mémoire bornée (≤ 2 morceaux en mémoire à la fois).
Critère : `[mesure]` banc sur faux Colab, fichier de 512 Mio.

## 1. Résultat (2026-12-12)

| Mesure (médiane de 5, Mio/s de données brutes) | Client | `curl` | Rapport | Seuil | État |
|---|---|---|---|---|---|
| Envoi, 64 morceaux de 8 Mio (`chunk` 1…63 puis −1) | **186,6** | 136,5 | **1,366** | ≥ 0,80 | **tenu** |
| Téléchargement, 64 plages `Range` de 8 Mio | **1 082,7** | 1 107,9 | **0,977** | ≥ 0,80 | **tenu** |

Valeurs brutes (Mio/s) :
- envoi client 186,6 ; 178,7 ; 185,0 ; 197,6 ; 196,9 ;
- envoi `curl` 127,5 ; 136,5 ; 150,1 ; 133,7 ; 148,0 ;
- téléchargement client 1 115,7 ; 1 082,7 ; 1 092,9 ; 952,4 ; 712,9 ;
- téléchargement `curl` 821,8 ; 1 210,6 ; 1 107,9 ; 1 307,3 ; 1 083,3.

Seconde mesure (relecture, 2026-12-13 08:36–08:38 UTC, même commande, même
poste, d'autres compilations en cours sur le poste) :

| Mesure (médiane de 5, Mio/s) | Client | `curl` | Rapport | État |
|---|---|---|---|---|
| Envoi | 164,9 | 106,2 | 1,554 | tenu |
| Téléchargement | 688,1 | 834,8 | **0,824** | tenu, **marge faible** |

Valeurs brutes : envoi client 119,6 ; 173,5 ; 186,0 ; 164,9 ; 104,1 —
envoi `curl` 106,2 ; 141,0 ; 118,0 ; 74,6 ; 81,7 — téléchargement client
874,4 ; 934,5 ; 640,4 ; 291,7 ; 688,1 — téléchargement `curl` 904,7 ;
1 074,0 ; 834,8 ; 276,7 ; 675,5. La dispersion (facteur 3 d'une répétition
à l'autre) suit la charge du poste, non isolé ; le rapport du
téléchargement passe de 0,977 à 0,824 entre les deux séries : le critère
est tenu deux fois, mais la marge n'est pas établie. À remesurer sur le
runner CI (référence de 11 §1).

**Banc sur le runner CI** (décision du 2026-12-13) : job `perf-transfer` de
`.github/workflows/ci.yml` (`windows-latest`, `curl.exe` de Windows, type du
runner affiché avant la mesure), même commande, en échec sous 0,80. Le
seuil n'est jamais abaissé. Risque connu : la mesure locale du
téléchargement (0,824) a **peu de marge**, et un runner partagé est lui
aussi soumis à la charge de ses voisins ; si le job échoue sans changement
de code, la piste est le protocole, pas le seuil : client et `curl` alternent déjà
à chaque répétition ; comparer la médiane des rapports par paire (au lieu
du rapport des médianes) et augmenter le nombre de répétitions. Premier résultat sur le
runner : à relever à la première exécution du job.

Commande (profil `release` du `Cargo.toml` racine, 11 §3 ; poste de
`docs/perf-budgets.md` §1 ; `curl` 8.21.0 du `PATH`) :

```
cargo test --release --locked -p collabview-colab --test perf_transfer -- --ignored --nocapture --test-threads=1
```

Test : `enf_perf_008_transfer_throughput_vs_curl_on_512_mib`
(`crates/colab-api/tests/perf_transfer.rs`). Contenu synthétique, aucune
donnée personnelle ; corps de `curl` écrits dans un dossier temporaire puis
supprimés.

## 2. Protocole

- Même faux Colab (`collabview-testkit`, 127.0.0.1, sans latence ajoutée)
  pour les deux. Le client tourne sur **son propre exécuteur et son propre
  fil**, comme `curl` dans son propre processus ; le faux garde l'exécuteur
  du test.
- `curl` : un seul processus par mesure (`--config`, une entrée par
  requête séparée par `next`), connexion réutilisée, sortie vers `NUL`.
- Envoi : `curl` envoie les corps JSON **octet pour octet** identiques à
  ceux du client (`{"type":"file","format":"base64","chunk":n,"content":…}`),
  pré-calculés : sa mesure ne compte pas l'encodage base64, celle du client
  le compte.
- Téléchargement : mêmes plages `bytes=a-b` de 8 Mio ; le client remet
  chaque fragment à une destination qui compte sans garder.

## 3. Écart constaté pendant la mise au point

Première mesure, client et faux sur le **même** exécuteur (4 fils) :
téléchargement 0,623 de `curl` (client 591,0 Mio/s, `curl` 949,0). Le
client et le serveur se disputaient alors les fils ; ce montage ne
compare pas le client à `curl` à conditions égales et a été corrigé
(§2). Aucune modification du code livré entre les deux mesures.

## 4. Mémoire (≤ 2 morceaux)

Non mesurée par le banc (le faux partage le processus). Prouvée par
construction et par test :
- envoi : un morceau lu à la demande, encodé, envoyé ; le morceau suivant
  n'est lu qu'après la réponse au précédent (test
  `partial_perf_008_next_chunk_is_read_only_after_the_previous_reply`,
  `crates/colab-api/tests/jupyter_transfers.rs`) ; données brutes
  libérées avant l'envoi, corps gardé (`bytes::Bytes`) pour une relance ;
- téléchargement : chaque fragment reçu est remis à la destination puis
  libéré (`Response::chunk`), jamais la plage entière en mémoire.
