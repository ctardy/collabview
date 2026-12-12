# ENF-ACC-006, jalon 2 : passage au clavier seul et au lecteur d'écran

Exigence (08 §5, ENF-ACC-006) : chaque jalon qui livre un écran inclut un
passage au clavier seul et au lecteur d'écran sur cet écran (« NVDA ou
Orca, et VoiceOver pour macOS »), consigné. L'audit complet reste au
jalon 7 (ENF-ACC-001).

Ce document est la **procédure** ; il ne prouve rien tant qu'un humain ne
l'a pas exécutée. Le compte rendu rempli (modèle au §6) devient
`docs/evidence/ENF-ACC-006.md`.

- Lecteur d'écran : **NVDA**. La spec cite « NVDA ou Orca » ; Orca est
  sous Linux, et le Narrateur de Windows n'est pas cité : il ne compte pas
  pour cette exigence.
- VoiceOver (macOS) : reporté tant que la cible est Windows seul
  (`colab-dashboard/specs/00-index.md` §9, décision du 2026-12-11 ; voir
  aussi `docs/evidence/ENF-TST-009.md`). À noter tel quel dans le compte
  rendu.
- Durée estimée : 1 h 30 à 2 h (4 scénarios, 7 écrans et les bandeaux, deux passages).

## 1. Préparer le poste (une fois)

1. Installer NVDA depuis le site officiel de NV Access
   (`https://www.nvaccess.org/download/`), version stable. Noter la
   version (menu NVDA → Aide → À propos).
2. Réglages NVDA conseillés pour le passage :
   - Touche NVDA : `Inser` (par défaut) ou `Verr. Maj` ;
   - Préférences → Paramètres → Parole : débit confortable ;
   - Outils → Visionneuse de parole : **cochée** (on lit ce que NVDA dit,
     utile pour noter les annonces exactes).
3. Raccourcis NVDA utiles (mode navigation, dans la fenêtre de
   l'application) :
   - `Tab` / `Maj+Tab` : élément interactif suivant / précédent ;
   - `H` / `Maj+H` : titre suivant / précédent ; `1` à `6` : titre de
     niveau donné ;
   - `D` : région (« landmark ») suivante ; `B` : bouton suivant ;
     `F` : champ de formulaire suivant ; `T` : tableau suivant ;
   - `NVDA+F7` : liste des éléments (liens, titres, régions) ;
   - `NVDA+Espace` : bascule mode navigation / mode formulaire ;
   - `NVDA+T` : titre de la fenêtre ; `Ctrl` : couper la parole.

## 2. Construire et lancer la version de test

Jamais l'application installée ni le profil `%APPDATA%\collabview` : la
version de test vise le faux Colab et le faux OAuth (127.0.0.1) et des
dossiers temporaires, et affiche un bandeau permanent « build de test ».

Dans un terminal PowerShell, à la racine du dépôt :

```powershell
cd ui; npm ci --ignore-scripts; npm run build; cd ..
cargo build --release --locked --features test-fakes -p collabview-app
New-Item -ItemType Directory -Force target\manual | Out-Null
Copy-Item target\release\collabview-app.exe target\manual\collabview-app-instrumented.exe
$env:E2E_COLLABVIEW_APP = "$PWD\target\manual\collabview-app-instrumented.exe"
```

Puis, pour chaque scénario du §3 (une session à la fois : l'application
est à instance unique) :

```powershell
$env:MANUAL_SCENARIO = "connected"   # puis not_configured, vault_absent, offline
cargo test --locked -p collabview-app --test manual_session -- --ignored --nocapture
```

La fenêtre s'ouvre ; fermer la fenêtre termine la session. Le terminal
affiche le dossier temporaire et le chemin du journal (gardés après la
session ; à supprimer à la main ensuite). Si le lancement échoue, noter
le message tel quel dans le compte rendu : ne pas contourner.

Pendant les passages, **ne pas activer** « Ouvrir les autorisations du
compte Google » ni « Ouvrir la console Google Cloud » : ces deux boutons
ouvrent les vraies pages Google dans le navigateur. Vérifier seulement
qu'ils sont atteints et annoncés.

## 3. Scénarios et écrans à couvrir

| Scénario (`MANUAL_SCENARIO`) | Écrans à passer |
|---|---|
| `connected` | Coque (lien d'évitement, navigation, préférences, barre supérieure), Tableau de bord, GPU, Runtimes, Paramètres, Diagnostic (écran « introuvable » : voir §4, point 8) |
| `not_configured` | Assistant de démarrage (ouvert d'office), Paramètres (client non configuré) |
| `vault_absent` | Bandeau de mode dégradé, Tableau de bord, Paramètres |
| `offline` | Bandeau hors ligne, vues d'erreur (Tableau de bord, GPU, Runtimes), boutons « Réessayer » et « Copier le code et l'identifiant » |

## 4. Passage A : clavier seul (NVDA éteint)

Souris posée hors de la fenêtre. Pour chaque écran, partir du haut de la
page (cliquer une fois dans la barre de titre, puis `Tab`).

Pour **chaque écran**, constater et noter (oui / non / remarque) :

- A1. Le premier `Tab` atteint le lien d'évitement « Aller au contenu » ;
  `Entrée` amène le focus dans la zone principale.
- A2. Tous les éléments interactifs sont atteints par `Tab` (liens de
  navigation, listes « Langue » et « Thème », boutons, champs, cases),
  dans un ordre logique (haut → bas, gauche → droite), sans piège (on
  peut toujours ressortir avec `Tab` / `Maj+Tab`).
- A3. Le focus est **toujours visible** (contour net), y compris sur les
  liens de navigation et les boutons, en thème clair et en thème sombre
  (changer le thème avec la liste « Thème » au clavier : flèches puis
  `Entrée`).
- A4. Chaque action se déclenche au clavier : `Entrée` sur un lien ou un
  bouton, `Espace` sur un bouton ou une case à cocher, flèches dans une
  liste déroulante.
- A5. Après une navigation (lien de la barre), le focus n'est pas perdu
  (il ne revient pas silencieusement en haut de la fenêtre sans raison) ;
  noter où il arrive.
- A6. Aucune information n'est portée par la couleur seule : chaque état
  coloré (badge de connexion, « Éligible / Non éligible », bandeaux) a
  aussi un texte ou une icône.

Points propres à chaque écran :

1. **Coque** : navigation (Tableau de bord, GPU, Runtimes, Paramètres,
   Diagnostic, Assistant de démarrage), préférences (Langue, Thème),
   barre supérieure (Connexion, Runtimes actifs, Coût estimé du jour) :
   aucune n'est un piège, la barre n'est pas focalisable inutilement.
2. **Tableau de bord** : formulaire « Saisir le solde lu dans Colab » : saisir `12.5`
   puis `Entrée` → message « enregistré » ; champ vide puis `Entrée` →
   message d'erreur, focus resté dans le formulaire.
3. **GPU** : trois types listés, dont un « Non éligible pour ce compte »
   visible mais non sélectionnable ; bouton « Actualiser ».
4. **Runtimes** : deux runtimes listés ; « Actualiser ».
5. **Paramètres** : case « Mon projet Google Cloud est en « Testing » »
   (cocher / décocher à `Espace`, message « Enregistré ») ; boutons
   « Importer le fichier JSON du client » (`Échap` ferme le sélecteur de
   fichier natif sans rien choisir → « Import annulé »), « Se
   déconnecter » (à faire **en dernier** dans le scénario `connected`).
6. **Diagnostic** : boutons « Relancer le diagnostic » et « Copier le
   rapport » ; tableau des vérifications.
7. **Assistant de démarrage** (`not_configured`) : étapes dans l'ordre ;
   bouton d'import du client ; ne pas aller jusqu'à la connexion Google.
8. **Écran « introuvable »** : aucun lien de l'interface n'y mène et la
   fenêtre n'a pas de barre d'adresse ; il n'est donc pas atteignable par
   un utilisateur. Le noter « non passé (inatteignable) » ; ne pas
   chercher de contournement.

Scénarios `vault_absent` et `offline` : le bandeau est atteint ou lu
dans l'ordre logique (avant le contenu) ; « Réessayer » et « Copier le code et
l'identifiant » des vues d'erreur fonctionnent au clavier.

## 5. Passage B : NVDA

Lancer NVDA (`Ctrl+Alt+N`), puis la session. Pour **chaque écran** :

- B1. À l'ouverture et après chaque navigation, NVDA annonce le titre de
  l'écran (titre de niveau 1 : « Tableau de bord », « Types de runtime »,
  « Runtimes », « Paramètres », « Diagnostic », « Assistant de
  démarrage »). Noter ce qui est dit exactement (Visionneuse de parole).
- B2. `H` parcourt les titres dans un ordre et des niveaux cohérents (un
  seul niveau 1 par écran, pas de saut de niveau).
- B3. `D` (régions) : la navigation principale (« Navigation
  principale »), les préférences (« Préférences d'affichage »), les
  avertissements (« Avertissements »), la zone principale sont annoncées
  avec leur nom.
- B4. Chaque bouton, lien, champ, liste et case est annoncé avec un nom
  qui dit son rôle (« bouton Actualiser », « case à cocher non cochée Mon
  projet Google Cloud… », « liste déroulante Langue Français »), jamais
  « bouton » ou « lien » seul, ni un nom technique.
- B5. Les valeurs de la barre supérieure sont lues avec leur libellé
  (« Connexion : Connecté », « Runtimes actifs : 2 », « Coût estimé du
  jour : … ») ; le coût est dit « estimé ».
- B6. Les messages qui apparaissent sans déplacer le focus sont
  **annoncés d'eux-mêmes** : « Enregistré. » après la case des
  Paramètres, résultat de la saisie du solde, « Import annulé », erreur de
  champ vide, bandeau qui apparaît ou disparaît, vue d'erreur
  (`offline`).
- B7. Les tableaux (Diagnostic) : `T` les atteint, NVDA annonce lignes et
  colonnes et lit les en-têtes (`Ctrl+Alt+flèches` dans les cellules).
- B8. Les listes de données (GPU, Runtimes) : chaque élément est lisible
  et compréhensible hors contexte visuel (type, état, éligibilité, âge des
  données « hors ligne » le cas échéant).
- B9. Rien d'important n'est lu deux fois, et aucun texte décoratif
  (icône seule) n'est lu comme du contenu.

## 6. Modèle de compte rendu

Copier ce modèle dans `docs/evidence/ENF-ACC-006.md`, le remplir, puis
le versionner. Une case vide n'est pas un « oui ».

```markdown
# ENF-ACC-006 : compte rendu du jalon 2

- Date : AAAA-MM-JJ
- Opérateur : …
- Commit testé : `git rev-parse --short HEAD` → …
- Poste : Windows … (build …), écran … px, mise à l'échelle … %
- WebView2 : … (registre `EdgeUpdate\Clients\{F3017226-…}`, valeur `pv`)
- NVDA : version …
- VoiceOver (macOS) : reporté, Windows seul (00 §9, 2026-12-11)

## Passage A : clavier seul

| Écran | Scénario | A1 | A2 | A3 | A4 | A5 | A6 | Remarques |
|---|---|---|---|---|---|---|---|---|
| Coque | connected | | | | | | | |
| Tableau de bord | connected | | | | | | | |
| GPU | connected | | | | | | | |
| Runtimes | connected | | | | | | | |
| Paramètres | connected | | | | | | | |
| Diagnostic | connected | | | | | | | |
| Introuvable | connected | non passé (inatteignable) | | | | | | |
| Assistant | not_configured | | | | | | | |
| Paramètres | not_configured | | | | | | | |
| Bandeau coffre + Tableau de bord | vault_absent | | | | | | | |
| Hors ligne (bandeau, vues d'erreur) | offline | | | | | | | |

## Passage B : NVDA

| Écran | Scénario | B1 | B2 | B3 | B4 | B5 | B6 | B7 | B8 | B9 | Annonce exacte du titre |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Coque | connected | | | | | | | | | | |
| Tableau de bord | connected | | | | | | | | | | |
| GPU | connected | | | | | | | | | | |
| Runtimes | connected | | | | | | | | | | |
| Paramètres | connected | | | | | | | | | | |
| Diagnostic | connected | | | | | | | | | | |
| Assistant | not_configured | | | | | | | | | | |
| Paramètres | not_configured | | | | | | | | | | |
| Bandeau coffre + Tableau de bord | vault_absent | | | | | | | | | | |
| Hors ligne (bandeau, vues d'erreur) | offline | | | | | | | | | | |

## Défauts constatés

| # | Écran | Critère | Constat (ce qui est dit ou fait) | Attendu | Gravité (bloquant / gênant / mineur) |
|---|---|---|---|---|---|
| 1 | | | | | |

## Conclusion

- Passage complet : oui / non (écrans non passés et pourquoi).
- Défauts bloquants : … (un défaut bloquant = ticket et test e2e avant
  la clôture du jalon).
```
