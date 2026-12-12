# ADR-004 — Outil de mise à jour maison, comme LockNote

Statut : accepté (2026-12-11, cahier §4.1 et §9). Jalon : 7.

## Contexte
LockNote publie déjà ses releases avec `SHA256SUMS.txt` signé Ed25519, vérifié par le client. Un seul circuit de release (même procédé, mêmes procédures) est souhaité.

## Décision
Crate `collabview-updater` : lecture de la dernière release d'un dépôt public de releases, vérification `verify_strict` Ed25519 d'un **manifeste signé** (`product`, `version`, `channel`, empreintes) avec l'une des clés publiques embarquées, contrôle de la version **après** la vérification de signature, vérification SHA-256 du paquet, application selon le format installé ([13](../13-livraison-mise-a-jour.md) §2 et §4). `SHA256SUMS.txt` signé est aussi publié, comme pour LockNote. Le plugin updater de Tauri n'est pas utilisé.

« Une seule clé » s'entend **par produit** : la clé de cette application est distincte de celle de LockNote, pour qu'un fichier signé pour un produit ne soit jamais valide pour l'autre (objection A-09). Le procédé et les procédures sont communs ; les clés ne le sont pas.

## Conséquences
- Contrôle complet du circuit ; même procédure de clé et de rotation que LockNote.
- Code à écrire et tester par format (NSIS, AppImage, paquets guidés) ; macOS et paquets Linux système : installation guidée plutôt qu'automatique.
- Clé privée critique : perte = rupture de la mise à jour pour tous les postes.

## Alternatives écartées
- Plugin updater Tauri : second circuit de signature (sa propre clé et son format), différent de LockNote.
- Pas de mise à jour intégrée : utilisateurs non techniques laissés sur d'anciennes versions.
