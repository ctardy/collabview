# ADR-006 — SQLite pour les données locales

Statut : accepté (2026-12-11, cahier §4.1) ; choix de la crate : proposé dans cette spécification. Jalon : 4.

## Contexte
Projets, prompts versionnés, historique des runs, sorties, coûts : données relationnelles locales, mono-utilisateur, à faire évoluer par migrations.

## Décision
SQLite, fichier unique dans le dossier de données de l'OS, mode WAL, clés étrangères actives, migrations versionnées en avant uniquement (`PRAGMA user_version`). Crate **`rusqlite` avec SQLite embarqué (`bundled`)**, appelée depuis un thread dédié.

## Conséquences
- Même version de SQLite sur les trois OS ; pas de dépendance système.
- Accès synchrone isolé hors de l'exécuteur tokio (ENF-CNC-005).
- Requêtes non vérifiées à la compilation : compensé par des tests d'intégration sur chaque dépôt et chaque migration.

## Alternatives écartées
- `sqlx` : vérification des requêtes à la compilation, mais exige une base à la compilation ou des fichiers de cache, et ajoute une pile asynchrone pour un usage local mono-utilisateur.
- Fichiers JSON : pas de transactions ni d'intégrité référentielle.
