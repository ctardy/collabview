# 14 — Recette de validation : image → 3D (figurine)

Ce document décrit le **premier cas réel** de l'application (jalon 6) de façon **générique** : produire un modèle 3D imprimable à partir de photos d'une personne. Il ne contient aucune donnée personnelle. Le besoin concret qui a motivé cette recette est décrit hors du dossier de l'application et n'en fait pas partie.

Le choix du modèle IA n'est **pas figé** : la recette fonctionne pour tout modèle open source image → 3D exécutable sur un runtime Colab et qui produit un maillage.

## 1. Objectif de la recette

Valider, sur un usage réel et exigeant, que l'application sait : créer un runtime GPU, préparer l'environnement, envoyer des fichiers volumineux et sensibles, exécuter un traitement long, suivre sa sortie, récupérer de gros artefacts vérifiés, supprimer les données du runtime et maîtriser le coût.

Elle n'ajoute **aucune fonction spécifique** à l'application : tout passe par les projets, prompts et runs génériques ([07](07-projets-prompts-execution.md)).

## 2. Mise en œuvre dans l'application

| Élément | Contenu |
|---|---|
| Projet | « Image vers 3D », marqué `sensitive` (photos de personne). Dossier de sortie choisi par l'utilisateur. |
| Prompt `setup` | Installe le modèle choisi et ses dépendances, télécharge ses poids sur le disque du runtime. Exécuté comme un run `setup` (sortie visible, durée maximale, annulable), une fois par runtime et par version (EXF-RUN-002). Paramètres : `model_repo` (texte), `model_revision` (texte, révision épinglée), saisis sur la fiche du projet (`setup_params_json`) ; les changer relance le `setup` (EXF-RUN-002). |
| Prompt `code` « reconstruire » | Lit les images de `COLLABVIEW_IN`, produit un maillage dans `COLLABVIEW_OUT` (`.glb` ou `.obj`), puis une conversion en `.stl`/`.3mf`. Paramètres : `photos` (`files`, extensions `.jpg`/`.png`, 1 à 8), `seed` (entier), `resolution` (énuméré), `remove_background` (booléen). Lançable par le formulaire généré (EXF-RUN-013). |
| Prompt `code` « vérifier le maillage » (option) | Contrôle d'étanchéité (manifold), dimensions, nombre de faces ; écrit un rapport texte dans `COLLABVIEW_OUT`. |
| Fichiers d'entrée | Choisis au lancement par le paramètre `photos` ; l'application garde des références, jamais de copie, et l'archive de recette n'en contient aucune trace (EXF-PRJ-006). |
| Runtime | Type GPU choisi selon l'éligibilité réelle du compte (jalon 0) ; confirmation si type cher. |

La recette est livrée comme **archive de projet** (EXF-PRJ-006) sans aucune photo, dans `docs/recipes/` du dépôt, avec une image de test libre de droits ou synthétique.

## 3. Exigences de la recette

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-FIG-001 | DOIT | La recette s'exécute de bout en bout avec les seules fonctions génériques de l'application (aucun code propre à la recette dans les crates). | [revue] Revue du diff du jalon 6 : aucun changement hors `docs/recipes/` et corrections génériques. | 6 |
| EXF-FIG-002 | DOIT | Une première exécution se fait sur une **image de test non personnelle** avant toute photo réelle. | [consigné] Procédure du guide de recette ; run de test présent dans l'historique. | 6 |
| EXF-FIG-003 | DOIT | Le projet est `sensitive` : accord explicite avant envoi, suppression de `in/` et `out/` sur le runtime après téléchargement, proposition d'arrêter le runtime (ENF-PRIV-003/004). | [consigné] Test manuel consigné : liste distante vide après le run. | 6 |
| EXF-FIG-004 | DOIT | Les artefacts (maillages de plusieurs centaines de Mio possibles) sont téléchargés par plages et vérifiés par SHA-256 (EXF-ART-001). | [consigné] Test manuel consigné avec taille et empreinte. | 6 |
| EXF-FIG-005 | DOIT | Plusieurs candidats (graines différentes) peuvent être produits et comparés dans l'historique ; chaque run garde ses paramètres. | [consigné] Historique montrant ≥ 3 runs avec graines distinctes. | 6 |
| EXF-FIG-006 | DOIT | Le coût estimé de la recette (setup + runs) est visible par run et pour la journée, et reste sous les plafonds configurés. | [consigné] Compte rendu de la recette avec le coût estimé par run et pour la journée, et la valeur des plafonds. | 6 |
| EXF-FIG-007 | DOIT | Les poids du modèle et le code tiers utilisés sont épinglés (dépôt + révision) et leur licence est relevée dans le guide de la recette avant usage. | [revue] Revue du guide. | 6 |
| EXF-FIG-008 | DEVRAIT | Le guide de recette explique la suite hors application : nettoyage du maillage, mise à l'échelle, socle, découpe et impression 3D. | [revue] Le guide contient une section par étape citée. | 6 |

## 4. Ce que la recette ne fait pas

- Elle ne choisit pas le modèle IA à la place de l'utilisateur.
- Elle ne pilote pas d'imprimante 3D (hors périmètre de l'application).
- Elle ne garantit pas la ressemblance : c'est un critère humain, évalué hors application.

## 5. Inconnues

- VRAM et durée réelles par modèle sur les types éligibles : mesurées au jalon 6.
- Disponibilité d'un GPU pour le compte : **À VÉRIFIER (jalon 0)** ; si seul un CPU est éligible, la recette n'est pas réalisable dans des délais raisonnables et le jalon 6 est bloqué (décision à prendre alors).
