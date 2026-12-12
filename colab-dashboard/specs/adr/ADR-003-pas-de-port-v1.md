# ADR-003 — Aucun port réseau permanent en v1

Statut : accepté (2026-12-11, cahier §9). Jalon : 1.

## Contexte
Un port local ouvert en permanence est une surface d'attaque (navigateur, autres processus, DNS rebinding) et demande authentification et filtrage.

## Décision
En v1, l'application n'écoute sur aucun port, sauf `127.0.0.1:<port éphémère>` pendant la connexion OAuth (≤ 5 min, fermé au premier retour valide). Interface ↔ cœur par IPC Tauri uniquement.

## Conséquences
- ENF-SEC-003 vérifiable par test.
- Pas d'accès depuis d'autres outils en v1. La passerelle compatible OpenAI (v2) sera le premier port permanent : filtrage de l'en-tête Host, jeton obligatoire, ADR dédiée.
- Le serveur MCP (v2) passera par stdio.

## Alternatives écartées
- Serveur HTTP local pour l'interface : port permanent.
- Écoute OAuth permanente : inutile, augmente l'exposition.
