# ADR-007 — Coffre du système pour les secrets

Statut : accepté (2026-12-11, cahier §4.1 et §7). Jalon : 1.

## Contexte
Les outils étudiés stockent les jetons OAuth en clair (`ANALYSE.md`). Un jeton de rafraîchissement volé donne le pilotage du compte Colab.

## Décision
Crate `keyring` 4.x (version exacte épinglée au jalon 1), `default-features = false`, avec un magasin explicite par OS : `windows-native-keyring-store`, `apple-native-keyring-store`, `zbus-secret-service-keyring-store` (noms des fonctionnalités de `keyring` 4.2.0 sur docs.rs, consulté le 2026-12-11). Une garde `compile_error!` interdit une compilation sans magasin réel. Les appels passent par `spawn_blocking` avec un délai de 30 s (ENF-AUTH-006). L'utilisation directe de `keyring-core` avec les crates de magasin, évoquée par la documentation de `keyring`, sera évaluée au jalon 1 ; elle ne change pas ce contrat. Seuls le jeton de rafraîchissement et le secret client éventuel y sont écrits ; le jeton d'accès et les jetons courts restent en mémoire. Coffre absent : état `vault_unavailable`, **aucun repli en clair**.

## Conséquences
- Sous certains Linux sans Secret Service, l'application ne peut pas se connecter tant que le composant n'est pas installé : guide dédié.
- Tests en CI avec un faux coffre (fonctionnalité `test-fakes`, absente des builds `release`) et un test réel de persistance entre deux processus par OS (ENF-AUTH-005).

## Alternatives écartées
- Fichier chiffré avec une clé locale : la clé est sur le même disque, protection illusoire.
- Fichier chiffré par mot de passe : friction à chaque lancement, hors besoin.
- Repli en clair « si pas de coffre » : interdit (fail-fast, cahier §7).
