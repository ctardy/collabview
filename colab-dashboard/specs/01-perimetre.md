# 01 — Périmètre

Source : `../CAHIER_DES_CHARGES.md` §1, §2, §8, §9. Ce document ne rouvre aucune décision prise.

## 1. Vision

Une application de bureau **locale** qui sert d'interface unique pour utiliser les GPU de Google Colab à distance, voir ce que l'on consomme, et organiser son travail en projets et prompts. Elle s'installe sans Python, Node ni autre environnement d'exécution, sur Windows, Linux et macOS.

Elle est destinée à être **publiée en open source** plus tard (voir [15-publication-open-source.md](15-publication-open-source.md)). Elle ne contient donc rien de propre à un utilisateur ou à une machine.

## 2. Acteurs

| Acteur | Rôle |
|---|---|
| Utilisateur | Personne qui installe l'application et la connecte à **son** compte Google. Une seule personne par installation. |
| Google OAuth | Serveur d'autorisation (`accounts.google.com`, `oauth2.googleapis.com`). |
| API Colab | `https://colaboratory.googleapis.com` (REST v1beta et v1). |
| Runtime Colab | Serveur Jupyter attribué à l'utilisateur, joint par `connectionInfo.url`. |
| Canal de publication | Dépôt public de releases sur GitHub, lu par l'outil de mise à jour. |
| Mainteneur | Personne qui publie les versions (signature, clé Ed25519). |

## 2 bis. Personas (objection B-02)

| Persona | Profil | Ce qu'elle fait en v1 |
|---|---|---|
| **Utilisatrice non technique** | Sait installer une application ; n'écrit pas de code. | Se connecte, voit ses runtimes et ses coûts, importe une recette, la lance par le formulaire généré (EXF-RUN-013), récupère les fichiers, arrête les runtimes. Ne crée pas de prompt `code`. Jusqu'au jalon 6, elle configure son propre client OAuth avec le guide ; à la 1.0 publique, elle utilise le client vérifié du projet (05 §2, ADR-009). |
| **Développeur** | Écrit du Python. | Tout ce qui précède, plus l'écriture de prompts `code`, `text` et `setup`, et l'export de recettes. |

Cas d'usage par persona : UC-01 à UC-06, UC-09 à UC-14 pour les deux ; UC-07 et UC-08 (écrire des prompts) pour le développeur ; pour l'utilisatrice non technique, UC-08 se limite au lancement par formulaire.

## 3. Cas d'usage (v1)

| ID | Cas d'usage | Jalon |
|---|---|---|
| UC-01 | Configurer son client OAuth puis se connecter à Google (par la CLI au jalon 1, par l'assistant au jalon 2) | 1 |
| UC-02 | Voir son abonnement, les types de runtime et son éligibilité, le coût estimé par heure | 2 |
| UC-03 | Voir les runtimes en cours, y compris ceux non créés par l'application | 2 |
| UC-04 | Créer un runtime sur un type éligible, avec confirmation si le GPU est cher | 3 |
| UC-05 | Arrêter un runtime ; arrêt d'urgence de tous les runtimes | 3 |
| UC-06 | Être protégé par les garde-fous de coût (inactivité, plafonds) | 3 |
| UC-07 | Créer un projet, y ranger des prompts versionnés et des fichiers d'entrée | 4 |
| UC-08 | Lancer une exécution (code ou prompt) sur un runtime, suivre la sortie en direct | 5 |
| UC-09 | Récupérer les fichiers produits, vérifiés par empreinte | 5 |
| UC-10 | Consulter l'historique des exécutions et leurs coûts estimés | 4–5 |
| UC-11 | Diagnostiquer un problème (`doctor`, interface et ligne de commande) | 1–7 |
| UC-12 | Mettre à jour l'application de façon vérifiée | 7 |
| UC-13 | Exporter ou supprimer toutes ses données locales | 4 |
| UC-14 | Dérouler une recette image → 3D de bout en bout (premier cas réel) | 6 |

## 4. Versions

### v1 (jalons 0 à 7)
Les fonctions §2.1 du cahier des charges, couvertes par UC-01 à UC-14.

### v2 (liste d'attente, non spécifiée ici)
Passerelle compatible OpenAI (premier port permanent), recettes prêtes à l'emploi, tableau de bord de coût détaillé, alertes hors application, sauvegarde vers Google Drive, serveur MCP en stdio, mode d'exécution « noyau persistant » (voir [07](07-projets-prompts-execution.md) §4.1), signature et notarisation Apple.

### Hors périmètre (définitif)
- Contourner les limites de Colab : course aux GPU, multi-comptes, proxys, keep-alive artificiel.
- Toute API Colab non documentée.
- Héberger l'application sur Internet ; tunnel public.
- Utiliser Colab gratuit comme infrastructure continue.
- Télémétrie vers un service tiers.
- Garde-fous de coût actifs quand l'application est fermée (il n'y a pas de service d'arrière-plan en v1 ; voir [06](06-runtimes-couts.md) §6).

## 4 bis. Écarts tracés avec le cahier des charges

| Cahier | Spécification | Raison |
|---|---|---|
| §8 jalon 6 : export vers `../modeles/` | Dossier de sortie choisi par l'utilisateur pour chaque projet (EXF-PRJ-003) | Application générique et publiable (15 §1) ; l'utilisateur peut choisir ce dossier. |
| §6 : winget, Homebrew | Reporté en v2 (ENF-LIV-022, PEUT) | Pas un prérequis de la 1.0 ; décidé le 2026-12-11 (00 §8). |
| §5 : « Client OAuth à nous » | Modèle A (client de l'utilisateur) pour les jalons 0 à 6 ; modèle B (client du projet vérifié par Google) exigé avant la 1.0 publique | Décidé le 2026-12-11 (ADR-009, 05 §2) ; reste ouvert : la conduite si Google refuse (Q7). |
| §4.2 : crates | Ajout de `collabview-engine` et `collabview-testkit` | 02 §2. |

## 5. Hypothèses de travail et inconnues

Toute inconnue sur Colab est listée dans [00-index.md](00-index.md) §7 (« Questions ouvertes ») et marquée `À VÉRIFIER (jalon 0)` à l'endroit où elle a un effet. Le jalon 0 conditionne les jalons 1 à 7 : aucune exigence marquée `À VÉRIFIER` n'est implémentée avant sa levée.
