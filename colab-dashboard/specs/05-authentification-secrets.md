# 05 — Authentification et secrets

Sources : cahier §5 ; Google, « OAuth 2.0 for iOS & Desktop Apps » (https://developers.google.com/identity/protocols/oauth2/native-app) et « Using OAuth 2.0 to Access Google APIs » (https://developers.google.com/identity/protocols/oauth2), consultées le 2026-12-11.

## 1. Faits sourcés

- Les applications de bureau sont des **clients publics** : « Desktop apps are public clients and cannot keep secrets confidential ». Le secret client éventuel n'est « obviously not treated as a secret ».
- Redirection par **adresse de bouclage** `http://127.0.0.1:<port>` avec un port libre aléatoire ; les modes OOB (copier le code affiché) et schéma d'URI personnalisé ne sont plus acceptés.
- **PKCE obligatoire** ; méthode `S256` recommandée (défaut `plain` si omis : on ne l'omet jamais).
- `state` recommandé contre le CSRF.
- Points d'accès : autorisation `https://accounts.google.com/o/oauth2/v2/auth`, jeton `https://oauth2.googleapis.com/token`, révocation `https://oauth2.googleapis.com/revoke`.
- L'autorisation incrémentale **n'est pas prise en charge** pour les applications installées : tous les scopes sont demandés en une fois.
- Consentement granulaire : l'utilisateur peut refuser certains scopes ; il faut lire le champ `scope` de la réponse.
- Projet en statut « Testing » avec type d'utilisateur externe : jeton de rafraîchissement **valable 7 jours** (sauf scopes de profil de base).
- Limite de **100 jetons de rafraîchissement** par compte et par client ; au-delà, le plus ancien est invalidé sans avertissement.
- Scopes Colab : `https://www.googleapis.com/auth/colaboratory` et `…/colaboratory.readonly` (document de découverte).

## 2. Client OAuth (application open source)

Une application de bureau publiée en open source **ne peut pas garder de secret client**. Deux modèles possibles :

| Modèle | Description | Conséquences |
|---|---|---|
| **A. Client fourni par l'utilisateur** (jalons 0 à 6 ; **décidé le 2026-12-11**, ADR-009) | Chaque utilisateur crée un projet Google Cloud, active l'API Colab, crée un client OAuth de type « Desktop » et saisit son `client_id` (et le secret client si Google en délivre un) dans l'assistant. | Aucun identifiant du projet n'est distribué. Quotas « par projet » propres à chaque utilisateur. Le projet reste en « Testing » : reconnexion tous les 7 jours (fait sourcé), sauf si l'utilisateur publie son application en interne ou la fait vérifier. Installation plus difficile pour un non-technicien : guide pas à pas obligatoire. |
| B. Client distribué par le projet (**décidé le 2026-12-11** : obligatoire avant la 1.0 publique, ADR-009) | Un `client_id` (et secret non confidentiel) embarqué dans le binaire. | Vérification de l'application par Google probablement requise selon la classification du scope `colaboratory` (sensible ou restreint : **À VÉRIFIER (jalon 0)**) ; plafond d'utilisateurs pour une application non vérifiée ; quota « par projet » **partagé** par tous les utilisateurs ; le projet du mainteneur porte la responsabilité et la conformité. |

**Conflit avec le cahier des charges (objection B-01).** Le cahier vise « n'importe qui » et une « installation facile pour un utilisateur non technique » (§1, §6). Il demande aussi un « Client OAuth à nous (projet Google Cloud, type Desktop) » (§5), ce qui se lit naturellement comme un client **du projet**. Le modèle A demande au contraire à chaque utilisateur une dizaine d'étapes dans la console Google Cloud, puis une reconnexion tous les 7 jours. Il n'est donc pas compatible avec le public grand public de la 1.0.

**DÉCIDÉ le 2026-12-11 par le porteur du projet** :
- Jalons 0 à 6 (usage privé) : modèle A, client propre à l'utilisateur.
- Avant toute publication 1.0 grand public : modèle B obligatoire, c'est-à-dire un client fourni par le projet **et vérifié par Google**. Le modèle A reste alors disponible en mode avancé.

Aucune release 1.0 publique n'est faite tant que la vérification Google n'est pas obtenue, ou qu'une option de repli ci-dessous n'est pas décidée par écrit (EXF-AUTH-016).

**Si Google refuse la vérification ou la rend trop coûteuse** (seul point encore ouvert de Q7 ; options à trancher par le porteur du projet, aucune n'est choisie ici) :
1. Publier la 1.0 pour un public **technique** avec le modèle A seul, et réviser le cahier §1 et §6 (public visé).
2. Distribuer le client du projet **non vérifié** : écran d'avertissement « application non validée » de Google, plafond d'utilisateurs d'une application non vérifiée (valeur à confirmer, EXF-VAL-004) et quota par projet partagé. Cela reste incompatible avec « n'importe qui ».
3. **Reporter** la 1.0 publique, et garder une diffusion privée (modèle A) en attendant.
4. Renoncer à la publication grand public. Le besoin d'un projet Google Cloud et d'activer l'API pour l'utilisateur final est **À VÉRIFIER (jalon 0)** (la référence évoque l'activation de l'API dans un projet pour voir les quotas).

Le `client_id` est stocké dans la configuration (non secret). Le secret client éventuel est stocké dans le coffre, pour éviter qu'il soit copié par mégarde avec la configuration ; il n'est pas traité comme confidentiel au sens de la sécurité.

## 3. Scopes demandés

**Choix de conception** :
- `scopes = "full"` (défaut) : `https://www.googleapis.com/auth/colaboratory` + `openid` + `email` (pour afficher quel compte est connecté).
- `scopes = "readonly"` : `…/colaboratory.readonly` + `openid` + `email` ; les actions d'écriture sont désactivées dans l'UI avec la raison affichée.

`openid email` : décidé le 2026-12-11 (00-index Q8), malgré la ligne ajoutée au consentement. L'adresse du compte n'est jamais journalisée ni écrite sur disque (ENF-PRIV-007, [09](09-securite.md)). Elle se lira dans l'`id_token` de la réponse à l'échange du code (charge utile JWT, réclamation `email`) ; le lot 1c ne la lit pas encore : affichage au jalon 2. Décisions du 2026-12-11 (lot 2b) :
- la signature de l'`id_token` n'est pas vérifiée : il vient directement du point de jeton de Google, sur TLS, en réponse à l'échange authentifié du code (OpenID Connect Core 1.0 §3.1.3.7), et ne sert qu'à afficher le compte, jamais à une décision d'accès. Un `id_token` présent mais illisible est une erreur `OAUTH_CONTRACT_VIOLATION`, sans reprise de son contenu ;
- l'adresse n'est gardée qu'en mémoire. La réponse de rafraîchissement n'a pas d'`id_token` (CONNAISSANCES) : après un redémarrage, le compte s'affiche « inconnu » jusqu'à la prochaine connexion ;
- de même, l'heure de connexion n'est connue qu'en mémoire : après un redémarrage, l'échéance « Testing » + 7 jours (EXF-AUTH-012) est « inconnue » si la réponse du point de jeton n'a pas donné `refresh_token_expires_in`.

## 4. Flux de connexion

```mermaid
sequenceDiagram
  participant UI
  participant A as collabview-auth
  participant L as Écoute 127.0.0.1:port éphémère
  participant B as Navigateur du système
  participant G as Google
  UI->>A: start_login()
  A->>A: verifier (32 octets aléatoires, base64url), challenge S256, state (32 octets)
  A->>L: ouvre l'écoute (port 0 → port attribué)
  opt reconnexion : jeton de rafraîchissement au coffre (EXF-AUTH-014)
    A->>G: POST /revoke (ancien jeton) ; échec → avertissement REVOKE_FAILED, la connexion continue
    A->>A: supprime l'entrée du coffre ; AuthState = disconnected
  end
  A->>B: ouvre l'URL d'autorisation (plugin opener)
  A-->>UI: URL affichée + bouton copier + champ « coller l'URL »
  B->>G: consentement
  G->>B: 302 vers http://127.0.0.1:port/callback?code&state
  B->>L: GET /callback?code&state
  L->>A: (code, state)
  A->>A: compare state (temps constant), usage unique
  L-->>B: page statique « vous pouvez fermer cet onglet »
  A->>L: ferme l'écoute
  A->>G: POST /token (code, verifier, redirect_uri, client_id[, secret])
  G-->>A: access_token, expires_in, refresh_token, scope, id_token
  A->>A: vérifie les scopes accordés ; refresh_token → coffre ; access_token → mémoire
  A-->>UI: AuthState = connected
```

Paramètres de l'URL d'autorisation : `response_type=code`, `client_id`, `redirect_uri=http://127.0.0.1:<port>/callback`, `scope`, `state`, `code_challenge`, `code_challenge_method=S256`, `access_type=offline`, `prompt=consent` (pour obtenir un jeton de rafraîchissement à chaque nouvelle connexion).

**Vérifié en réel le 2026-12-11** (premier `collabview login` puis `logout` du porteur, binaire release, client « Desktop » en mode test) :
- le chemin `/callback` de `redirect_uri` (`http://127.0.0.1:<port éphémère>/callback`) est accepté par Google ; la redirection aboutit à l'écoute de bouclage ;
- la révocation avec le jeton dans le **corps** `application/x-www-form-urlencoded` (RFC 7009 §2.1) réussit ; le coffre est vide ensuite ;
- Google rend le scope `email` sous sa forme longue `https://www.googleapis.com/auth/userinfo.email` ;
- en mode test, le jeton de rafraîchissement expire 7 jours après la connexion ;
- le journal de la session (11 lignes) ne contient aucun jeton, code, secret client ni adresse e-mail.

### Repli manuel (copier-coller)

Si le navigateur est sur une autre machine, la redirection échoue. L'utilisateur colle dans l'application **l'URL complète** de la barre d'adresse. L'application en extrait `code` et `state` et vérifie `state`. Coller le code seul est accepté **avec un avertissement** : `state` ne peut alors pas être vérifié, la protection repose sur PKCE (le code est inutilisable sans le `verifier` détenu par l'application).

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-AUTH-001 | DOIT | Flux code + PKCE `S256` ; `verifier` de 43 à 128 caractères issus d'un générateur cryptographique. | [test] Test : URL générée contient `code_challenge_method=S256` ; challenge = base64url(SHA-256(verifier)). | 1 |
| EXF-AUTH-002 | DOIT | `state` aléatoire de 256 bits, comparé en temps constant, à usage unique. | [test] Test : callback avec `state` faux → refus, écoute toujours ouverte pour le bon ; rejeu du bon `state` → refus. | 1 |
| EXF-AUTH-003 | DOIT | L'écoute n'existe que pendant la connexion, sur `127.0.0.1` seulement, port attribué par l'OS, fermée au premier callback valide, à l'annulation ou après 5 min. | [test] Test : après succès, connexion au port refusée ; après 5 min (horloge simulée), état `disconnected` et erreur `LOGIN_TIMEOUT`. | 1 |
| EXF-AUTH-004 | DOIT | L'écoute ne répond qu'à `GET /callback` ; tout autre chemin ou méthode reçoit 404 sans effet ; la page de réponse est statique, sans ressource externe ni script. | [test] Test HTTP direct. | 1 |
| EXF-AUTH-005 | DOIT | La connexion s'ouvre dans le navigateur du système, jamais dans une webview de l'application. | [test] **Jalon 1 (CLI, seule interface)** : aucune crate de webview dans le graphe de `collabview-cli`, toutes plateformes (`cargo xtask check-arch`) ; aucun lancement de programme ni ouverture d'URL dans le code livré hors liste justifiée (`check-arch`) ; test e2e : `login` affiche l'URL d'autorisation, à ouvrir dans le navigateur du système. **Jalon 2 (application Tauri, amendement du 2026-12-11)** : capabilities sans URL Google pour la webview (ENF-UIS-002) ; test : aucune fenêtre Tauri n'est créée vers `accounts.google.com` pendant la connexion. La colonne J n'admet qu'un jalon : la part du jalon 2 est exigée avec `crates/app`. | 1 |
| EXF-AUTH-006 | DOIT | Repli manuel : champ de collage qui accepte l'URL complète (state vérifié) ou le code seul (avertissement affiché). | [test] Tests : URL valide → connecté ; URL au `state` faux → refus ; code seul → connecté + avertissement visible. | 1 |
| EXF-AUTH-007 | DOIT | Les scopes accordés sont vérifiés ; s'il manque le scope Colab demandé, la connexion échoue avec un message qui l'explique, et le jeton obtenu est révoqué. | [test] Test : réponse sans `colaboratory` → `SCOPE_DENIED`, appel de révocation fait. | 1 |
| EXF-AUTH-008 | DOIT | Sans client OAuth configuré, l'état est `not_configured` et l'assistant affiche le guide de création du client (modèle A). Étapes du guide : 1) créer un projet Google Cloud ; 2) activer l'API Colab ; 3) configurer l'écran de consentement (type externe) ; 4) **s'ajouter comme utilisateur test** (sans quoi la connexion d'un projet en « Testing » est refusée) ; 5) créer un client OAuth « Desktop » ; 6) importer le fichier JSON du client dans l'assistant, par le sélecteur de fichier natif (commande `auth_import_client_file` : Rust range le secret au coffre et écrit le `client_id` ; le secret ne traverse jamais l'IPC ; décision du 2026-12-11) ; 7) indiquer si le projet est en « Testing ». Les liens vers la console s'ouvrent par la commande `open_external` (EXF-IPC-005). Liste exacte à confirmer par EXF-VAL-003. | [test] Test e2e premier lancement : les 7 étapes sont affichées dans l'ordre ; le champ `client_id` refuse une valeur vide ou ne finissant pas par `.apps.googleusercontent.com`. | 2 |
| EXF-AUTH-015 | DOIT | Critère d'installation pour la 1.0 publique : 3 personnes non techniques terminent l'installation et la première connexion sans aide, en 20 min ou moins chacune, sur au moins deux OS différents. | [consigné] Compte rendu de test utilisateur consigné (durée, blocages). | 7 |
| EXF-AUTH-016 | DOIT | Aucune release publique 1.0 tant que le client du projet n'a pas obtenu la vérification Google, ou que l'option de repli en cas de refus (Q7, §2) n'est pas décidée par écrit. | [revue] Revue de `docs/releasing.md` : une case « vérification Google obtenue ou option de repli décidée (Q7), avec sa référence » figure dans la liste de contrôle (13 §6, étape 7). | 7 |

## 5. Rafraîchissement, expiration, révocation

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| EXF-AUTH-010 | DOIT | Le jeton d'accès est gardé en mémoire et rafraîchi quand il lui reste moins de 5 min, ou immédiatement après un 401. Un seul rafraîchissement à la fois (les appelants concurrents attendent le même résultat). | [test] Test : 10 appels concurrents avec jeton expiré → 1 seul appel au point de jeton. | 1 |
| EXF-AUTH-011 | DOIT | `invalid_grant` au rafraîchissement → `reauth_required` et bandeau « Reconnexion nécessaire ». L'entrée du coffre n'est supprimée **que si elle contient encore le jeton qui a échoué** (`delete_if_equals`, objection A-04). Les garde-fous continuent d'afficher l'état connu et signalent qu'ils ne peuvent plus arrêter les runtimes. | [test] Tests : (a) `invalid_grant` → état, bandeau, `GuardEvent` `guards_blind`, entrée supprimée ; (b) le coffre contient un autre jeton, plus récent → entrée conservée, nouvel essai de rafraîchissement avec ce jeton. | 1 |
| EXF-AUTH-012 | DOIT | Le statut « Testing » du projet Google Cloud n'est pas lisible par l'API : l'assistant le demande à l'utilisateur. S'il est déclaré, Paramètres affiche la date d'expiration estimée (connexion + 7 jours) et un bandeau apparaît 24 h avant. | [test] Test avec horloge simulée : bandeau à J+6, pas avant. | 2 |
| EXF-AUTH-013 | DOIT | « Se déconnecter » : appel de révocation du jeton de rafraîchissement, puis suppression de l'entrée du coffre. Si la révocation échoue, la suppression locale est faite quand même et l'échec est affiché avec le lien vers la page des autorisations du compte Google (`https://myaccount.google.com/permissions`, ouvert par `open_external`, EXF-IPC-005). | [test] Tests : succès → un appel de révocation, entrée absente ; échec réseau → entrée supprimée + message `REVOKE_FAILED` + lien. | 1 |
| EXF-AUTH-014 | DOIT | Une nouvelle connexion révoque l'ancien jeton de rafraîchissement, pour ne pas approcher la limite de 100 jetons, **avant** de lancer la nouvelle autorisation, jamais après avoir obtenu le nouveau jeton : chez Google, révoquer un jeton révoque toute l'autorisation du couple client et compte, y compris les jetons émis après lui (constaté le 2026-12-11, CONNAISSANCES). L'entrée du coffre est supprimée avec cette révocation préalable et l'état devient `disconnected` : une reconnexion annulée, expirée ou refusée laisse l'application déconnectée (03 §3.1). Si la révocation préalable échoue, avertissement `REVOKE_FAILED` et la connexion continue ; aucune révocation après coup. | [test] Tests : deux connexions → une seule entrée, une révocation (l'ancien jeton) ; ordre des appels révocation, autorisation, échange ; le nouveau jeton se rafraîchit ensuite ; révocation préalable en échec → `REVOKE_FAILED`, connecté, nouveau jeton valide ; reconnexion annulée → `disconnected`, coffre vide. | 1 |

## 6. Coffre du système

Identifiant du coffre : les entrées sont rangées sous le nom de service `collabview`, dérivé du nom de l'application (Q4, décidé le 2026-12-11). Les noms des entrées sont fixés au jalon 1.

Crate `keyring` (version 4.x au 2026-12-11). **Fait sourcé** (docs.rs, page des fonctionnalités de `keyring` 4.2.0) : la fonctionnalité par défaut `v1` active les magasins Apple, Windows et Secret Service (zbus) ; sans `v1`, la crate n'expose aucune API. **Choix (lot 1c)** : `keyring-core` 1.1.0 (interface commune des magasins, sans fonctionnalité) et le magasin natif. **Cible Windows seule** (décision du 2026-12-11, [00](00-index.md) §9) : un seul magasin lié, `windows-native-keyring-store` (Gestionnaire d'identification) ; sur tout autre OS, le code compile mais aucun magasin n'est lié et l'ouverture du coffre échoue explicitement avec `VaultError::Unavailable` (état `vault_unavailable`, aucun repli). Les magasins macOS (`apple-native-keyring-store`) et Linux (`zbus-secret-service-keyring-store`) reviendront avec ces OS. Service : `collabview` (comme ci-dessus et `crates/auth/src/vault.rs`) ; clés : `oauth.refresh_token`, `oauth.client_secret` ; sonde de démarrage : `vault.probe`. Le faux coffre des tests n'existe que sous la fonctionnalité Cargo `test-fakes`, absente des builds `release` (ENF-TST-004).

**Limite de l'effacement en mémoire (ENF-AUTH-003)** : les secrets sont des `SecretString` (`zeroize`) ; les corps de formulaire qui les contiennent (échange du code, rafraîchissement, révocation) sont construits dans un tampon `Zeroizing` réservé à sa taille maximale (aucune réallocation) et le corps des réponses du point de jeton est effacé après lecture. Mais reqwest exige un corps qui lui appartient : il reçoit une **copie**, que reqwest, hyper et rustls gardent puis libèrent **sans effacement** (tampons d'envoi et de chiffrement TLS) ; de même pour la réponse avant qu'elle nous soit rendue. Seuls les tampons de collabview sont effacés.

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-AUTH-001 | DOIT | Seul le jeton de rafraîchissement (et le secret client éventuel) est écrit dans le coffre ; aucun jeton n'est jamais écrit sur disque en clair, ni dans la base, ni dans la configuration, ni dans les journaux. | [test] Test : jetons factices reconnaissables → recherche binaire dans le dossier de données et les journaux → absents. | 1 |
| ENF-AUTH-002 | DOIT | Au démarrage, la disponibilité du coffre est testée (écriture/lecture/suppression d'une entrée sonde). Absent → `vault_unavailable`, connexion impossible, message qui nomme le composant manquant et renvoie au guide d'installation. **Aucun repli en clair**, ni variable d'environnement de contournement. | [test] Test Linux en CI sans Secret Service → état `vault_unavailable`, aucune connexion possible, aucun fichier de jeton créé. | 1 |
| ENF-AUTH-003 | DOIT | Les secrets en mémoire sont des types qui masquent leur valeur à l'affichage (`Debug` → `[REDACTED]`) et s'effacent à la libération (`secrecy`/`zeroize`), tampons de formulaire compris ; limite : les copies internes de reqwest, hyper et rustls ne sont pas effacées (§6). | [test] Test : `format!("{:?}")` d'un jeton → `[REDACTED]` ; corps de formulaire sans réallocation. | 1 |
| ENF-AUTH-004 | DEVRAIT | Le coffre est verrouillé (session Linux sans déverrouillage) → message distinct de « absent », proposition de réessayer. | [test] Test manuel documenté Linux. | 1 |
| ENF-AUTH-005 | DOIT | Persistance réelle vérifiée en CI : un processus écrit une entrée, un **second processus** la relit puis la supprime. **Cible actuelle : Windows seul** ([00](00-index.md) §9) : un seul magasin réel, Windows ; sur un autre OS, aucun magasin n'est lié et l'ouverture du coffre échoue explicitement (`VaultError::Unavailable`, état `vault_unavailable`), sans repli. | [ci] Job CI `windows-latest` sur le vrai Gestionnaire d'identification, service de test distinct (`collabview-test-enf-auth-005`) ; [test] hors Windows, ouverture → `VaultError::Unavailable`. | 1 |
| ENF-AUTH-006 | DOIT | Tout appel au coffre passe par `spawn_blocking`, avec un délai de 30 s (sonde de démarrage comprise). Délai dépassé → `VAULT_LOCKED` (état `vault_unavailable` avec la cause « verrouillé ou en attente de déverrouillage »), sans bloquer l'interface. | [test] Test avec un faux coffre qui bloque 60 s : erreur à 30 s, interface réactive (ENF-PERF-004). | 1 |
| EXF-AUTH-017 | DOIT | La date d'expiration du jeton de rafraîchissement est connue soit par la réponse du point de jeton, si elle en fournit une (champ à confirmer, EXF-VAL-013), soit par la déclaration « Testing » (connexion + 7 jours). Sinon, elle est « inconnue » et aucun arrêt préventif n'est programmé (EXF-CST-018), ce que Paramètres affiche. | [test] Tests : réponse avec durée → date affichée ; « Testing » déclaré → connexion + 7 j ; ni l'un ni l'autre → « inconnue ». | 2 |
