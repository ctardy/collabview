# ADR-001 — Rust comme langage

Statut : accepté (2026-12-11, cahier §9). Jalon : 1.

## Contexte
L'application doit s'installer facilement sur Windows, Linux et macOS, sans Python, Node ni autre environnement d'exécution, et viser une qualité industrielle (fiabilité, sécurité).

## Décision
Tout le cœur (domaine, client Colab, authentification, stockage, mise à jour, CLI) est écrit en Rust, organisé en espace de travail de crates ([02](../02-architecture.md) §2).

## Conséquences
- Binaire natif par plateforme, aucune dépendance d'exécution côté utilisateur (hors webview du système, ADR-002).
- Sûreté mémoire ; `unsafe` interdit sauf ADR dédiée (ENF-QUA-005).
- Matrice de build CI sur 3 OS et 2 architectures ; temps de compilation plus long.
- Reprise des pratiques et de la chaîne de release de LockNote, déjà en Rust.

## Alternatives écartées
- Python + FastAPI + CLI officiel sous WSL (`ANALYSE.md`) : CLI officiel absent de Windows, environnement d'exécution à installer.
- Go : binaire unique aussi, mais pas de base de pratiques existante chez le mainteneur et intégration Tauri impossible.
- Electron/Node : environnement lourd, surface d'attaque plus grande.
