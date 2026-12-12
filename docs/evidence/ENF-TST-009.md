# ENF-TST-009 : exigence reportée (Windows seul)

Exigence (12 §2) : une liste de contrôle manuelle macOS (parcours
principal, clavier, VoiceOver, thèmes, zoom à 200 %) est exécutée et
consignée à chaque jalon qui livre ou modifie un écran. Critère :
`[consigné]` compte rendu daté par jalon dans `docs/evidence/`.

## 1. Constat du 2026-12-12 (jalon 2)

- **Non exécutée, reportée.** Aucun passage macOS n'a été fait au jalon 2,
  et aucun n'est dû tant que macOS n'est pas une cible.
- Source de la décision : `colab-dashboard/specs/00-index.md` §9,
  « Plateforme cible — DÉCIDÉ le 2026-12-11 » : décision du porteur du
  projet (« tu codes pour Windows pour le moment ») ; le développement, la
  CI et les livrables visent Windows seul ; Linux et macOS ne sont ni
  testés ni livrés tant qu'ils ne sont pas réintroduits.
- Source dans l'exigence elle-même : `colab-dashboard/specs/12-tests-qualite.md`,
  ligne ENF-TST-009 : « **Reportée tant que la cible est Windows seul
  ([00](00-index.md) §9, décision du 2026-12-11)** : elle ne bloque pas la
  livraison des jalons tant que macOS n'est pas une cible. » Le tableau de
  12 §1 renvoie au même document manuel (`docs/manual-macos.md`), qui
  n'existe pas encore pour la même raison.
- Écrans livrés au jalon 2 et non passés sous macOS : coque et barre
  supérieure, Accueil (abonnement, consommation, saisie du solde), GPU,
  Runtimes, Paramètres, Diagnostic, assistant de démarrage, écran
  « introuvable », bandeaux de modes dégradés.
- Ce qui couvre le clavier et le lecteur d'écran sous Windows en
  attendant : ENF-ACC-006 (procédure `docs/manual/acc-006-jalon2.md`,
  passage humain à consigner).

## 2. Condition de reprise

L'exigence redevient exigible **dès que le porteur du projet réintroduit
macOS comme cible** (modification de 00 §9). À partir de ce jalon :

1. écrire `docs/manual-macos.md` (parcours principal, clavier, VoiceOver,
   thèmes clair et sombre, zoom à 200 %) ;
2. l'exécuter sur un Mac réel pour chaque écran livré ou modifié depuis le
   jalon 2 compris (les écrans listés au §1 ne sont jamais passés sous
   macOS : le premier passage les couvre tous) ;
3. consigner le compte rendu daté ici, un paragraphe par jalon.

Tant que 00 §9 n'est pas modifié, chaque jalon qui livre un écran ajoute
ici une ligne datée « reportée, Windows seul ».

## 3. Journal

| Date | Jalon | État |
|---|---|---|
| 2026-12-12 | 2 | Reportée (Windows seul, 00 §9 du 2026-12-11). Aucun passage macOS. |
