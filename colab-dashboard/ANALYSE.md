# Analyse : tableau de bord local pour Google Colab (type « Open WebUI pour Colab »)

Date : 2026-12-11
Méthode : lecture des README et LICENSE sur GitHub. **Aucun code lu ni exécuté.** Les affirmations sont celles des README, non vérifiées. Les dates de dernier commit n'étaient pas visibles.

## Besoin

1. Voir la **consommation** et les **crédits (compute units, CU) restants**
2. **Choisir un GPU** et voir ceux qui sont **disponibles**
3. Gérer des **projets** avec des **prompts** pour travailler
4. En local, installable facilement sur **Windows, Linux et macOS** (précisé le 2026-12-11)

## Comparatif

| Projet | Licence | Activité | Windows | Auth | CU / crédits | Choix GPU | Dispo live | Projets / prompts |
|---|---|---|---|---|---|---|---|---|
| [google-colab-cli](https://github.com/googlecolab/google-colab-cli) (officiel) | Apache-2.0 | 4,4k étoiles, 137 commits | **Non** (Linux/macOS seulement) | OAuth2 ou ADC (gcloud) | `colab usage` : solde + taux | `--gpu` T4/L4/G4/A100/H100, `--tpu` | Non (pas de commande de listing) | Non |
| [colab-studio](https://github.com/Li-Evan/colab-studio) | MIT | 1 étoile, 7 commits | **Non** (macOS/Linux) | via google-colab-cli | `cws usage` : solde + taux | Oui (CLI + web) | Non | Historique local, registre de modèles ; pas de prompts/projets |
| [colab-forge](https://github.com/stdevMac/colab-forge) | Apache-2.0 | 2 étoiles, 16 commits | Non documenté (tray macOS/Linux) | via google-colab-cli | Oui (solde + taux, polling 5 s) | Oui + chaînes de repli | Non (repli sur erreurs 502/503/504) | Jobs et sorties ; pas de bibliothèque de prompts. Passerelle OpenAI locale. |
| [EasyColab](https://github.com/zdxrockets/easycolab) | Apache-2.0 | 0 étoile (fork), 33 commits | **Oui** (client Qt, zip) | google-colab-cli + OAuth mobile | Affirme CU réels + taux | G4 par défaut, H100/A100/L4 | Non | Workflows vidéo/image/chat prêts à l'emploi |
| [Colab-GPU](https://github.com/Gruu6y/Colab-GPU) | **GPL-3.0** | 41 étoiles, 34 commits | **Oui** | PKCE OAuth + API Colab non documentées | Registre CU 90 j ; affichage du solde non confirmé | Oui, ordre de préférence | **Oui** (course aux GPU, sonde VRAM) | Pool de tâches multi-agents |

## Constats

- **Aucun projet ne couvre tout ton besoin.** La partie « projets + prompts » n'existe nulle part sous la forme voulue : c'est à écrire.
- **Crédits et taux de consommation** : faisable partout via `colab usage` du CLI officiel.
- **Disponibilité des GPU en direct** : seul Colab-GPU le fait, en interrogeant des API Colab non documentées, avec du comportement agressif (multi-comptes, proxys, keep-alive). Risque pour le compte Google. Les autres ne font que tenter puis replier sur un autre GPU.
- **Windows** : le CLI officiel ne le supporte pas, donc colab-studio et colab-forge non plus (ils en dépendent). Il faudrait **WSL** (non vérifié sur ta machine). EasyColab et Colab-GPU fonctionnent sur Windows.
- **Maturité** : tous sont très récents, à 0-2 étoiles sauf Colab-GPU. Aucun n'est éprouvé.
- **Sécurité** : jetons OAuth Google stockés en clair dans des fichiers locaux (CLI officiel, EasyColab). EasyColab ouvre des tunnels publics et stocke un mot de passe en clair. Colab-GPU est en GPL (obligation de rester GPL en cas de reprise de code).
- **Conditions d'utilisation** : les README de colab-studio, EasyColab et Colab-GPU se disent non affiliés à Google. Les keep-alive et la course aux GPU peuvent heurter les limites d'usage de Colab. Le CLI officiel, lui, renvoie aux conditions de Colab.

## Recommandation

> **Note du 2026-12-11** : recommandation initiale. Le cahier des charges (`CAHIER_DES_CHARGES.md` §4 et §9) a ensuite retenu **Rust** et l'**API REST officielle** de Colab en direct, au lieu de FastAPI + CLI sous WSL. C'est le cahier des charges qui fait foi.

**Écrire une petite application à nous**, en reprenant l'architecture de colab-studio (MIT, donc reprise libre) :
- **Backend** FastAPI en Python (ou Node), local sur 127.0.0.1 uniquement
- **Frontend** une page statique, sans build
- **Colab** piloté uniquement par le **CLI officiel** (`colab usage`, `colab new --gpu`, `colab status`, `colab sessions`, `colab stop`, `colab run`), exécuté **sous WSL**
- **Projets et prompts** : stockage local (fichiers JSON ou SQLite) ; un projet = description, prompts enregistrés, notebooks/scripts, historique des exécutions
- **Disponibilité GPU** : pas de course ni de sondage agressif. Afficher les GPU possibles et leur coût en CU/h (T4 ≈ 1,2 ; L4 ≈ 1,7–2,3 ; A100 ≈ 8,2–8,7 ; G4 ≈ 10 ; H100 ≈ 18), et indiquer « indisponible » quand la création échoue.
- **Garde-fous** : arrêt automatique à l'inactivité, plafond de CU par session, bouton d'arrêt visible

À ne pas faire : reprendre Colab-GPU (GPL, comportement à risque) ou EasyColab (tunnels publics, mot de passe en clair).

## Prérequis à vérifier

1. WSL installé ? (`wsl --status`)
2. Compte Colab : Pro, Pro+ ou crédits ? Sans CU, l'écran de consommation n'a pas de sens.
3. Le CLI officiel fonctionne-t-il bien sous WSL avec l'auth OAuth (navigateur Windows) ?
4. Windows bloque déjà certains `.exe` (erreur 4551 sur le MCP) : à surveiller pour les outils installés.

## Étapes proposées

1. Installer WSL + google-colab-cli, `colab usage` pour valider crédits et auth
2. Squelette FastAPI + page unique : solde de CU, liste des sessions, choix du GPU, arrêt
3. Projets et prompts (stockage local)
4. Exécution d'un script sur le GPU depuis un projet, avec retour des sorties
5. Brancher le pipeline figurine (image → 3D) comme premier projet
