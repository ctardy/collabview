# Jalon 0 : validation documentaire

Date de consultation de toutes les sources : **2026-12-11**.
Règle : chaque fait a une source (URL ou fichier:ligne) et une citation courte. Ce qui n'a pas été trouvé est écrit « non trouvé ». Les déductions sont marquées **[Hypothèse]**.

Sources primaires :

- Référence REST : https://developers.google.com/colab/api/reference/rest
- Référence MCP : https://developers.google.com/colab/api/reference/mcp
- Document de découverte : `https://colaboratory.googleapis.com/$discovery/rest?version=v1beta` (champ `revision` = `20261210`)
- CLI officiel : https://github.com/googlecolab/google-colab-cli, commit `c8e05b6538660dc4023160422b08636235337d2e` (2026-12-09)
- FAQ Colab : https://research.google.com/colaboratory/faq.html
- Conditions Colab : https://research.google.com/colaboratory/tos_v6.html (« Last Modified: August 13, 2026 »)

Source non consultable : l'article d'annonce officiel « The Google Colab API and MCP Endpoint for Developers and Agents » (https://medium.com/google-colab/the-google-colab-api-and-mcp-endpoint-for-developers-and-agents-65cfef497056) renvoie HTTP 403 et une page « Please enable cookies ». Son contenu n'a pas été lu.

---

## EXF-VAL-003 : mise en place du projet, de l'API et du client OAuth

### 1. Créer un projet Google Cloud

Source : https://developers.google.com/workspace/guides/create-project

1. « In the Google Cloud console, go to Menu > IAM & Admin > Create a Project. »
2. « In the Project Name field, enter a descriptive name for your project. »
3. Facultatif : modifier l'ID de projet, qui « can't be changed after the project is created ».
4. Champ **Location** : « click Browse to display potential locations for your project », puis choisir.
5. Cliquer sur **Create**.

### 2. Activer l'API Colab

- Nom du service : `colaboratory.googleapis.com`. Source : https://developers.google.com/colab/api/reference/rest (« Service: colaboratory.googleapis.com »).
- Nom affiché : « Colab API ». Source : document de découverte, champ `title` = `"Colab API"`. Que la bibliothèque de la console affiche ce même libellé : non vérifié (console non consultée).
- Procédure console, source https://support.google.com/googleapi/answer/6158841 : choisir le projet, puis menu « APIs & services » > « Library », cliquer sur l'API, puis « ENABLE ».
- Une fois l'API activée, ses quotas sont visibles sur https://console.cloud.google.com/apis/api/colaboratory.googleapis.com/quotas. Source : description de `runtimes.create` dans le document de découverte (« after you enable the Colab API, view it in your project's Quotas & System Limits page »).
- En ligne de commande, la syntaxe générique est `gcloud services enable colaboratory.googleapis.com`. Source de la syntaxe : https://cloud.google.com/sdk/gcloud/reference/services/enable. Commande non testée.
- Accès sur liste blanche : un résultat de recherche affirmait que l'API est « available on an allowlist basis », mais **aucune page officielle consultée ne le confirme** (ni la référence REST, ni la référence MCP, ni le CLI). Statut : non trouvé, à vérifier en activant l'API.

### 3. Écran de consentement (Google Auth Platform)

Source : https://developers.google.com/workspace/guides/configure-oauth-consent

1. Menu > « Google Auth platform » > « Branding ».
2. Si la page affiche « Google Auth platform not configured yet », cliquer sur « Get Started ».
3. « App Information » : nom de l'application et e-mail d'assistance.
4. « Audience » : choisir le type d'utilisateur (External).
5. « Contact Information » : e-mail qui recevra les avis de modification du projet.
6. « Finish » : accepter la User Data Policy, puis créer la configuration.
7. Pour le type External : « Audience » > « Test users » > « Add users », saisir les e-mails, enregistrer.
8. « Data Access » > « Add or Remove Scopes » : choisir les scopes minimaux (`.../auth/colaboratory`, et/ou `.../auth/colaboratory.readonly`).

Contraintes du statut Testing :

- Plafond de 100 utilisateurs test. Source : https://support.google.com/cloud/answer/15549945 (« limited to up to 100 test users listed in the OAuth consent screen »).
- Le consentement expire au bout de 7 jours :
  - https://support.google.com/cloud/answer/15549945 : « Authorizations by a test user will expire seven days from the time of consent ».
  - https://developers.google.com/identity/protocols/oauth2 : « external user type and a publishing status of 'Testing' is issued a refresh token expiring in 7 days », sauf si les seuls scopes demandés sont nom, e-mail et profil.
  - **Conséquence** : en Testing, l'application devra refaire le consentement OAuth chaque semaine.
- Limite de jetons : « a limit of 100 refresh tokens per Google Account per OAuth 2.0 client ID ». Source : https://developers.google.com/identity/protocols/oauth2.

### 4. Créer le client OAuth « Desktop app »

Source : https://developers.google.com/workspace/guides/create-credentials

1. « In the Google Cloud Console, go to Menu > Google Auth platform > Clients. »
2. « Click Create Client. »
3. « Click Application type > Desktop app. »
4. Champ « Name » : nom visible uniquement dans la console.
5. Facultatif : option « Use this client for an AI-powered agent », à cocher si l'application est un agent IA agissant pour les utilisateurs.
6. « Click Create. » Le client apparaît sous « OAuth 2.0 Client IDs ».

La page https://developers.google.com/identity/protocols/oauth2/native-app décrit la même procédure : « Clients page » > « Create client » > « Desktop app » > « Name » > « Create ».

### 5. Le `client_secret` est-il requis à l'échange du code avec PKCE ?

Source : https://developers.google.com/identity/protocols/oauth2/native-app

- « Desktop apps are public clients and cannot keep secrets confidential. »
- Dans le tableau des paramètres de l'échange du code, `client_secret` est marqué **Optional** : « The client secret obtained from the Cloud Console. »
- Les autres paramètres de l'échange sont `client_id`, `code`, `code_verifier`, `grant_type=authorization_code` et `redirect_uri`.
- PKCE : « Always use PKCE (Proof Key for Code Exchange) when requesting authorization codes ». Le `code_verifier` fait entre 43 et 128 caractères. La méthode S256 est « recommended ».
- Redirection loopback : recommandée pour « macOS, Linux, and Windows desktop apps » (« this is the recommended mechanism for obtaining the authorization code »).
- **Réponse** : selon la documentation, le `client_secret` n'est pas requis. Le comportement réel du serveur de jetons pour un client Desktop sans secret n'a pas été testé et reste à valider en pratique.

Point voisin (CLI officiel) : le CLI n'utilise ni le loopback ni son propre client. Il réutilise le client OAuth du Cloud SDK (`764086051850-...`), avec la redirection `https://sdk.cloud.google.com/applicationdefaultauthcode.html` et un code copié-collé. Source : `src/colab_cli/auth.py:247-264` (commentaire « We deliberately do NOT use a localhost redirect »). Ses scopes sont `openid`, `userinfo.profile`, `userinfo.email`, `cloud-platform`, `colaboratory` et `drive.file`. Source : `src/colab_cli/auth.py:50-57`.

### 6. L'API Colab est-elle activable sans facturation ?

**Non trouvé.** Aucune source officielle consultée ne dit si l'API Colab exige un compte de facturation Cloud :

- La référence REST n'en parle pas.
- La page https://developers.google.com/workspace/guides/create-project dit seulement « might also need to enable billing for your Cloud project », selon les API.
- La page https://support.google.com/googleapi/answer/6158841 dit qu'activer une API « enables billing for that API if billing is enabled for the project ». Elle ne dit pas que la facturation est obligatoire.

À vérifier en pratique sur un projet personnel sans facturation.

---

## EXF-VAL-004 : classement du scope `auth/colaboratory`

- La liste officielle des scopes (https://developers.google.com/identity/protocols/oauth2/scopes, version `.md` de 136 489 caractères lue en entier) ne contient **aucune occurrence** de « colab » ni de « colaboratory ».
- La même page explique comment le classement est signalé : « Sensitive scopes require review by Google and have a *sensitive* indicator on the Google Cloud Console's OAuth consent screen configuration page. »
- La liste des scopes restreints (https://support.google.com/cloud/answer/13464325) couvre Gmail, Drive, Fit, Chat, Data Portability, Photos Ambient et Google Health API. **Colab n'y figure pas.**
- Le document de découverte décrit les deux scopes ainsi :
  - `colaboratory` : « Read, write, and delete your Colab resources » ;
  - `colaboratory.readonly` : « Read-only access to your Colab resources ».
- **Classement « sensible » ou non sensible : non trouvé.** Pour trancher, il faut regarder dans la console (« Data Access » > « Add or Remove Scopes ») si le scope porte l'indicateur *sensitive*.
- **[Hypothèse]** Le scope n'est pas restreint, puisqu'il est absent de la liste restreinte. Il reste soit sensible, soit non sensible.

Conséquences pour une application publiée (statut In production) :

- Si le scope est sensible :
  - Vérification de l'application obligatoire. Source : https://support.google.com/cloud/answer/13464321 (« Apps requesting access to sensitive or restricted scopes must complete the following requirements »).
  - Pièces demandées : justification du cas d'usage, vidéo de démonstration du parcours OAuth complet (écran de consentement en anglais), respect de la Limited Use, scopes les plus étroits possible.
  - Vérification de marque : politique de confidentialité hébergée sur le domaine de la page d'accueil, et domaine vérifié dans Google Search Console.
  - Tant que l'application n'est pas vérifiée, les utilisateurs voient l'avertissement « Unverified apps ». Source : https://support.google.com/cloud/answer/15549945.
- Si le scope n'est pas sensible : « If your app utilizes only non-sensitive scopes, it is not mandatory for your app to complete the app verification process. » Source : https://support.google.com/cloud/answer/13463073.
- Évaluation de sécurité (CASA) : elle ne vise que les scopes restreints. « applications requesting access to restricted scopes must undergo an annual security assessment », niveaux AL1/AL2. Source : https://support.google.com/cloud/answer/13465431. La page des scopes sensibles ne l'exige pas pour les scopes sensibles. **[Hypothèse]** Pas de CASA pour `colaboratory`, puisqu'il n'est pas restreint.
- Cas où la vérification n'est pas requise (https://support.google.com/cloud/answer/13464323) :
  - usage personnel : « If you are the only user of your app » ;
  - moins de 100 utilisateurs, qui franchissent l'avertissement ;
  - mode développement, test ou préproduction : « Apps in development/testing/staging mode are not subject to verification » ;
  - usage interne à une organisation Workspace.
- Scopes ajoutés par le CLI officiel : il demande aussi `cloud-platform` et `drive.file` (`src/colab_cli/auth.py:50-57`). Leur classement n'a pas été vérifié ici.

---

## EXF-VAL-009 : source du solde et de la consommation de compute units

- **API publique : aucune méthode ne renvoie de solde ni de consommation.**
  - Méthodes existantes : `getSubscription`, `runtimes.create`, `runtimes.delete`, `runtimes.get`, `runtimes.list`, `runtimespecs.list`, `operations.get`, `operations.list`, `operations.wait`. Source : https://developers.google.com/colab/api/reference/rest.
  - Le schéma `Subscription` ne contient que `name` et `tier`. `tier` vaut `SUBSCRIPTION_TIER_FREE`, `SUBSCRIPTION_TIER_PRO` ou `SUBSCRIPTION_TIER_PRO_PLUS` (document de découverte, révision 20261210). Il n'y a pas de valeur « pay-as-you-go » ni de valeur pour les forfaits Google AI.
- **CLI officiel, commande `colab usage`** :
  - `src/colab_cli/commands/usage.py:20-21` : `def usage(): """Show account compute-unit usage rate and balance"""`.
  - Elle appelle `state.client.get_consumption_user_info()` (`usage.py:25`).
  - `src/colab_cli/client.py:339-343` : `get_consumption_user_info`, documentée comme « Fetch account-level CCU balance and usage rate from the session backend ».
  - La requête part en **`client.py:341`** : `url = urljoin(self.colab_domain, f"{TUN_ENDPOINT}/ccu-info")`.
  - Les constantes : `TUN_ENDPOINT = "/tun/m"` (`client.py:221`) et `domain = "https://colab.research.google.com"` (`client.py:55`).
  - **Endpoint réel : `GET https://colab.research.google.com/tun/m/ccu-info`.** C'est le backend de session web (« tunnel »), pas `colaboratory.googleapis.com`.
  - Format de la réponse, `src/colab_cli/consumption.py:20-27` : `currentBalance` (float), `consumptionRateHourly` (float), `assignmentsCount` (int).
  - Le plan de migration du CLI confirme que cet appel reste sur le tunnel même en mode API publique. `docs/public_api_migration_plan.md:38` : « Calls `/tun/m/ccu-info` in both modes. »
- **Statut contractuel** : cet endpoint ne figure dans aucune référence publique. **[Hypothèse]** C'est une interface interne non contractuelle, susceptible de changer sans préavis. Les conditions de l'API Google imposent d'accéder aux API « by the means described in the documentation of that API » (https://developers.google.com/terms, section c « Permitted Access »).
- **FAQ Colab** : elle ne dit pas où consulter le solde. Elle indique seulement « Paid users whose compute unit balance is exhausted will revert to the free-of-charge tier policies ». Source : https://research.google.com/colaboratory/faq.html.
- **Conclusion** : il n'existe pas de source officielle et documentée du solde de CU dans l'API publique. La seule source technique trouvée est l'endpoint non documenté utilisé par le CLI.

---

## EXF-VAL-011 : politique d'arrêt des runtimes

Source : https://research.google.com/colaboratory/faq.html

- Inactivité : « Runtimes will time out if you are idle. » et « Idle timeouts only apply if code execution terminates. »
- Durées non publiées : « overall usage limits as well as idle timeout periods, maximum VM lifetime, GPU types available, and other factors vary over time. Colab does not publish these limits ».
- Version gratuite : « notebooks can run for at most 12 hours, depending on availability and your usage patterns ».
- Pro, Pro+ et Pay As You Go : « increased compute availability based on your compute unit balance. In general, notebooks can run for at most 12 hours ».
- Pro+ : « supports continuous code execution for up to 24 hours if you have sufficient compute units ».
- Solde épuisé : « You can expect to experience backend termination if you exhaust your available compute units on a Pro, Pro+, or Pay As You Go plan ».
- Machine virtuelle : « Virtual machines are deleted when idle for a while, and have a maximum lifetime enforced by the Colab service. »
- Sans solde positif, sont interdits et peuvent être arrêtés « at any time without warning » : « remote control such as SSH shells », « bypassing the notebook UI to interact primarily via a web UI », etc.
- Pour lever toutes les limites : « You can fully relax any runtime limits and idle timeouts by purchasing a dedicated VM at GCP Marketplace. »
- Forfaits Google AI : la FAQ mentionne, « on higher plans, additional capabilities such as background execution », sans préciser les plans concernés.

Ce qui est dit pour les runtimes créés par l'API :

- **Aucune durée d'inactivité ni durée de vie spécifique n'est publiée** dans la référence REST ou MCP : non trouvé.
- Le jeton du proxy du runtime expire. Il faut rappeler `runtimes.get` « when approaching `expire_time` » (document de découverte, schéma `ConnectionInfo`).
- `delete_runtime` : « Deletes a runtime ... and everything on it: files, sessions and their state. This can't be undone. » Source : https://developers.google.com/colab/api/reference/mcp/tools_list/delete_runtime.
- `create_runtime` : « FAILED_PRECONDITION means the user can't get this runtime now, for example because there's no capacity for the accelerator, their usage quota is used up, or they have too many active runtimes ». Source : https://developers.google.com/colab/api/reference/mcp/tools_list/create_runtime.
- `execute_code` : un appel MCP est coupé à 600 s (« DEADLINE_EXCEEDED »), mais « the code keeps running ».
- CLI, `docs/01_session_management.md:141` : « VM liveness is automatically maintained by the Colab backend based on active kernel executions and interactions. ... A session persists until explicitly terminated ... or until the backend reclaims it due to inactivity. »
- CLI, `docs/01_session_management.md:20` (2026-09-25) : le CLI a supprimé son démon de maintien en vie.
- **[Hypothèse]** Les runtimes de l'API suivent les mêmes règles d'inactivité et de durée maximale que l'interface web, mais aucune source officielle ne le dit explicitement.

---

## EXF-VAL-012 : conditions d'utilisation applicables

Textes applicables :

1. **Google Colab Additional Terms of Service** : https://research.google.com/colaboratory/tos_v6.html (« Last Modified: August 13, 2026 »). Il faut accepter ces conditions et les Google Terms of Service (https://policies.google.com/terms).
   - Le texte intègre la FAQ par renvoi : « Our FAQ contains general information about Colab, including restricted activities, resource limits ... You agree to those policies and usage limitations. »
   - Interdits explicites :
     - « share access to your account or use someone else's account to access Colab » ;
     - « access Colab other than as authorized by Google » ;
     - « sell, rent, or otherwise provide direct or indirect access to Colab to any third party ».
   - Paiements : les conditions Google One s'appliquent si l'abonnement est pris via Google One.
2. **Activités interdites (FAQ, intégrée par renvoi)** : https://research.google.com/colaboratory/faq.html. Interdits sur tous les runtimes gérés :
   - « file hosting, media serving, or other web service offerings not related to interactive compute with Colab » ;
   - torrents et pair-à-pair ;
   - « connecting to remote proxies » ;
   - **« mining cryptocurrency »** ;
   - attaques par déni de service ;
   - « password cracking » ;
   - **« using multiple accounts to work around access or resource usage restrictions »** ;
   - « creating deepfakes » ;
   - « employing techniques such as containerization to circumvent anti-abuse policies ».

   En plus, sans solde de CU positif : SSH et bureaux à distance, contournement de l'interface notebook, entraînement d'échecs, « running distributed computing workers ».
3. **Google APIs Terms of Service** : https://developers.google.com/terms (« Last modified: November 9, 2021 »). **[Hypothèse]** Ces conditions s'appliquent à `colaboratory.googleapis.com`. Aucune page Colab ne cite de conditions propres à l'API : non trouvé.
   - « You will only access (or attempt to access) an API by the means described in the documentation of that API. »
   - « Google sets and enforces limits on your use of the APIs ... If you would like to use any API beyond these limits, you must obtain Google's express consent. »
   - Interdits : sous-licencier l'API (« create an API Client that functions substantially the same as the APIs and offer it for use by third parties ») et « Interfere with or disrupt the APIs ».
   - Identifiants : « Developer credentials (such as passwords, keys, and client IDs) ... You will keep your credentials confidential ... Developer credentials may not be embedded in open source projects. » **Point d'attention** si l'application de bureau est distribuée en open source avec son `client_id`.
   - Obligation de publier une politique de confidentialité pour le client API : « You will provide and adhere to a privacy policy for your API Client ».
4. **CLI officiel** : son `README.md:210` renvoie à ces conditions : « See Colab's Terms of Service (tos_v6) and the Google Privacy Policy, which apply to usage of this CLI. »

Automatisation :

- La FAQ dit que Colab « prioritizes users who are actively programming in a notebook ».
- Aucune clause n'interdit explicitement l'usage programmatique via l'API officielle, qui est justement conçue pour « programmatically manage Colab runtimes » (référence REST).
- Interdiction explicite d'automatiser l'interface web : non trouvée.

---

## Bonus : forfaits Google AI (ex-Google One AI Premium) et Colab

- Source : FAQ Colab, section « Colab and Google AI plans », https://research.google.com/colaboratory/faq.html.
  - Ce que donne un forfait éligible : « Subscribing to an eligible Google AI plan now also unlocks premium Colab benefits, similar to those offered by Colab's own paid plans: a monthly allotment of Colab compute units, access to more powerful GPUs and TPUs, and, on higher plans, additional capabilities such as background execution. »
  - Exclusions : ces avantages ne sont pas inclus « with storage-only Google One plans » ni « during a free trial of a Google One plan ». Ils sont « only honored in countries where Colab offers its paid option ».
  - Cumul avec un abonnement Colab : il est possible, « the compute units from each are added to the same balance », avec des dates de versement différentes.
  - Activation : automatique. Vérification dans Colab sous « Settings > Subscription ».
- Volumes de CU par forfait : page https://one.google.com/about/google-ai-plans/ (servie en français ; tableau, ligne « Google Colab », note 14).

  | Forfait | Compute units |
  |---|---|
  | Plus | 50/mois |
  | Pro | 200/mois |
  | Ultra 5x | 1 000/mois |
  | Ultra 20x | 2 000/mois |

  - Google AI Pro : « Get expanded access to powerful accelerators and longer runtimes with 200 compute units per month ».
  - Google AI Ultra : « ... with 2,000 compute units per month ».
  - Même formulation sur https://gemini.google/subscriptions/.
  - « Google Colab is available in select countries ».
- **« Colab Pro inclus » : non trouvé.** Les sources parlent d'avantages « similar to » les offres payantes Colab, sans dire qu'un abonnement Colab Pro est attribué.
- Valeur de `tier` renvoyée par `getSubscription` pour un abonné Google AI Pro sans abonnement Colab : non trouvé (l'enum ne contient que FREE, PRO et PRO_PLUS). À vérifier en pratique.
- Durée de validité des CU ainsi versées : non trouvé.
