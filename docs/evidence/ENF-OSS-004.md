# ENF-OSS-004 — Recherche de secrets avant publication

Date : 2026-12-12. Décision de publication : historique neuf (un seul commit), après audit de l'historique privé (données personnelles retirées de l'arbre, voir 15 §1).

## Outil

- gitleaks 8.30.1 (Windows x64, installé par winget, empreinte de l'archive vérifiée par winget), règles par défaut, **aucun fichier d'exclusion**.
- Commandes :
  - `gitleaks dir <extraction du commit de publication> --report-format json` (arbre complet, 4,12 Mo) ;
  - `gitleaks git . --log-opts=<commit de publication> --report-format json` (le commit unique).

## Résultat

2 trouvailles (règle `jwt`), identiques dans les deux passes, toutes deux **factices** :

| Fichier | Ligne | Valeur | Analyse |
|---|---|---|---|
| `crates/engine/tests/enf_err_004_panic_hook.rs` | 42 | JWT de test | en-tête `{"alg":"HS256"}`, charge `{"sub":"fake"}`, signature `fake-signature` : sert à prouver que le jeton est masqué dans le message d'une panique |
| `crates/engine/tests/telemetry.rs` | 58 | même JWT de test | sert à prouver le masquage des jetons dans les journaux |

Aucun secret réel. Les trouvailles sont laissées visibles (pas d'exclusion) : elles se reproduisent à chaque nouvelle analyse et s'expliquent ici.

## Compléments

- Recherche par motifs sur tout l'arbre publié : aucune adresse e-mail réelle, aucun chemin de profil, aucune IP privée, aucun identifiant Google réel (`client_id`, `gaiaID`), aucun nom de machine ; seules des valeurs factices de test (`GOCSPX-…-de-test`, `gaiaID=123456789`).
- Auteur du commit de publication : adresse `noreply` de GitHub.
