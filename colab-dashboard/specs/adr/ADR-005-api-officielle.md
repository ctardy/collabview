# ADR-005 — API officielle Colab uniquement, sans contournement

Statut : accepté (2026-12-11, cahier §2.3 et §9). Jalon : 0.

## Contexte
Des projets tiers utilisent des API non documentées, la course aux GPU, le multi-comptes ou des keep-alive (`ANALYSE.md`), avec un risque pour le compte Google de l'utilisateur et une forte instabilité.

## Décision
Seuls les points d'accès documentés sont appelés : API REST `colaboratory.googleapis.com` (v1beta, v1), le serveur Jupyter du runtime via `connectionInfo` comme le prévoit la ressource `Runtime`, et, en plan B pour l'exécution, le point MCP officiel. Aucune relance automatique d'une création refusée, aucune activité artificielle.

## Conséquences
- Solde de CU non disponible tant qu'aucune source officielle n'est trouvée : estimation locale étiquetée (06 §3).
- Dépendance à une API v1beta sans garantie écrite : contrat épinglé, tests de contrat, détection de dérive (EXF-COL-005).
- Disponibilité des GPU connue seulement par l'éligibilité et l'échec de création.

## Alternatives écartées
- Reprendre le chemin interne du CLI officiel pour `colab usage` sans documentation publique.
- Sondes de disponibilité en boucle.
