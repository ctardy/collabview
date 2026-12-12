# 15 — Préparation à la publication open source

Le dépôt est public depuis le 2026-12-12 (licence MIT OR Apache-2.0, historique neuf, ENF-OSS-004). Ce document regroupe ce qui doit rester vrai pour un projet publié. Un document dédié plutôt qu'une section de [13](13-livraison-mise-a-jour.md) : le sujet touche aussi la sécurité, l'authentification et la gouvernance, pas seulement la livraison.

## 1. Rien de personnel dans l'application

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-OSS-001 | DOIT | Le code, la configuration par défaut, les tests, la documentation et cette spécification ne contiennent ni chemin propre à une machine, ni adresse IP, ni identifiant de compte (hors références aux dépôts publics des auteurs), ni nom de personne autre que les auteurs crédités, ni donnée du cas figurine. Les documents de cadrage existants (`CAHIER_DES_CHARGES.md`, `ANALYSE.md`) contiennent aujourd'hui des éléments propres à l'auteur et à sa machine : ils sont nettoyés ou sortis du dossier avant publication (Q10). | [ci] Script de recherche, avec des motifs **ancrés** (passe 2, R-4 du challenger B) : chemin de lecteur `(?<![A-Za-z0-9\\?])[A-Za-z]:[\\/][A-Za-z0-9_.-]` (une lettre précédée d'une autre lettre, comme dans `https:/`, ne correspond pas) ; `/home/[a-z]` et `/Users/[A-Za-z]` en début de mot ; adresses IPv4 privées ; adresses e-mail hors liste autorisée. Les faux positifs légitimes (par exemple les jeux de test de EXF-ART-003) sont listés dans `oss-scan-exceptions.txt`, versionné, **une ligne par exception** (fichier, motif exact, justification) ; une exception sans justification fait échouer le script. Tests du script : `https://x`, `C:x` et une exception listée → aucune alerte ; un chemin de lecteur réel ou un dossier personnel Linux (construits par le test) dans un fichier publiable → échec. sur les **seuls chemins publiables** listés dans `publishable-paths.txt` : `crates/`, `ui/`, `specs/` (sauf `specs/revues/`, notes internes de relecture), `docs/`, `tests/`, `.github/`, `README*`, `CONTRIBUTING.md`, `SECURITY.md`. Les documents de cadrage (`CAHIER_DES_CHARGES.md`, `ANALYSE.md`) sont **explicitement hors de cette liste** tant que Q10 n'est pas traitée, et les specs n'en tirent aucune valeur normative. Échec si un motif est trouvé. | 7 |
| ENF-OSS-002 | DOIT | Les données personnelles et les documents propres à un usage (photos, modèles, relevés de matériel) restent hors du dossier de l'application. Le dossier de l'application est publiable seul. | [revue] Revue de l'arborescence avant publication ; le script ENF-OSS-001 couvre le dossier. | 7 |
| ENF-OSS-003 | DOIT | Aucun identifiant de client OAuth, projet Google Cloud ou compte n'est embarqué (modèle A, [05](05-authentification-secrets.md) §2). | [test] Test : constantes du binaire sans motif `*.apps.googleusercontent.com`. | 7 |
| ENF-OSS-004 | DOIT | L'historique Git est vérifié avant publication (secrets, données personnelles) avec un outil de recherche de secrets ; en cas de doute, publication à partir d'un historique neuf. | [test] Rapport de l'outil joint à la décision de publication. | 7 |

## 2. Licence

Licence **décidée le 2026-12-12** (Q5) : double licence **MIT OR Apache-2.0**, au choix de l'utilisateur, avec les textes dans `LICENSE-MIT` et `LICENSE-APACHE` à la racine et `license = "MIT OR Apache-2.0"` dans le `[workspace.package]` et dans `ui/package.json`. Les contributions sont acceptées sous **DCO** (ligne `Signed-off-by`, `git commit -s`), sans CLA ; procédure dans `CONTRIBUTING.md`. La liste blanche de licences des dépendances ci-dessous (licences permissives) est compatible avec ce choix. Pour ENF-OSS-012, les deux fichiers `LICENSE-MIT` et `LICENSE-APACHE` tiennent lieu de `LICENSE`.

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-OSS-010 | DOIT | `cargo deny check licenses` en CI dès le jalon 1, avec une liste blanche provisoire de licences permissives (MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, Unicode-3.0, MPL-2.0 à confirmer) ; toute autre licence fait échouer la CI jusqu'à décision. | [ci] Job CI ; ajout d'une crate GPL → échec. | 7 |
| ENF-OSS-011 | DOIT | Les licences des dépendances npm sont contrôlées de la même façon (script sur `package-lock.json`). | [ci] Job CI. | 7 |
| ENF-OSS-012 | DOIT | Le fichier `LICENSE` et les avis de tiers (`THIRD_PARTY_NOTICES`, généré par `cargo about` ou équivalent) sont livrés dans chaque paquet dès la licence choisie. | [ci] Contenu des paquets vérifié. | 7 |
| ENF-OSS-013 | DOIT | Aucun code repris d'un projet tiers sans vérification de compatibilité de licence (rappel : un projet étudié est en GPL-3.0, voir `ANALYSE.md`). | [revue] Revue ; en-tête d'origine conservé pour tout code repris. | 7 |

## 3. Fichiers du projet open source

| Fichier | Contenu minimal |
|---|---|
| `README.md` (en) et `README.fr.md` | But, captures, installation par OS, configuration du client OAuth, limites (garde-fous application ouverte seulement, estimations), avertissement « non affilié à Google » |
| `CONTRIBUTING.md` | Prérequis, build, tests (dont redirection des dossiers), conventions (fmt, clippy, identifiants d'exigences dans les noms de tests), règle du test rouge, processus de revue, signature du DCO (`git commit -s`, décision du 2026-12-12) |
| `SECURITY.md` | Versions maintenues, signalement privé (avis de sécurité privés GitHub), délai de première réponse visé, périmètre (dont la chaîne de mise à jour) |
| `CODE_OF_CONDUCT.md` | Contributor Covenant 2.1, contact de modération |
| `.github/ISSUE_TEMPLATE/` | `bug.yml` (version, OS, sortie de `doctor --json` à coller, étapes), `feature.yml`, `config.yml` (renvoi des failles vers SECURITY.md) |
| `.github/pull_request_template.md` | Exigences concernées, tests, documentation |
| `CHANGELOG.md` | Keep a Changelog |
| `docs/` | Architecture (cette spécification), ADR, guides d'installation fr/en, `releasing.md`, `release-signing-setup.md`, `manual-test.md` |

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-OSS-020 | DOIT | Les fichiers du tableau existent avant la publication ; `README`, `CONTRIBUTING`, `SECURITY` existent dès le jalon 1 (même dépôt privé). | [revue] Revue ; test CI de présence. | 7 |
| ENF-OSS-021 | DOIT | Le modèle de rapport de bug demande la sortie de `doctor --json`, qui ne contient aucun secret (EXF-DIAG-002). | [revue] Le modèle `bug.yml` contient un champ obligatoire pour la sortie de `doctor --json`. | 7 |
| ENF-OSS-022 | DOIT | Le README rappelle que l'application utilise uniquement l'API officielle, ne contourne aucune limite et n'est pas affiliée à Google. | [revue] Les deux README contiennent les trois mentions. | 7 |

## 4. Gouvernance de la publication et de la signature

- Une fois le dépôt public, le workflow de release (qui lit les secrets de signature) ne doit pouvoir être déclenché que par les mainteneurs : environnement GitHub protégé avec approbation requise, tags protégés.
- Les workflows sur les contributions externes n'ont accès à aucun secret (jamais `pull_request_target`, ENF-SUP-005).

| ID | Niv. | Exigence | Critère d'acceptation | J |
|---|---|---|---|---|
| ENF-OSS-030 | DOIT | Les secrets de release sont dans un environnement GitHub protégé (approbation d'un mainteneur), et les tags `v*` sont protégés. | [revue] Réglages de l'environnement et des tags vérifiés avant la première release publique, capture consignée. | 7 |
| ENF-OSS-031 | DOIT | La signature Windows utilise le compte Azure Artifact Signing individuel du mainteneur **tant que la question Q9 n'est pas tranchée** ; aucune autre personne n'a accès aux identifiants. | [revue] Liste des personnes ayant accès aux secrets de l'environnement de release. | 7 |

Points à examiner pour Q9 (signature Windows d'un projet communautaire avec un compte personnel) :
- Le certificat Authenticode porte l'identité validée du titulaire du compte : les utilisateurs verront ce nom comme éditeur. **À VÉRIFIER** selon le type de validation du compte (individu ou organisation).
- Coût et responsabilité portés personnellement ; continuité si le mainteneur s'en va (clé de signature et compte non transférables tels quels).
- Conditions d'utilisation d'Azure Artifact Signing pour signer du code incluant des contributions de tiers : **À VÉRIFIER**.
- Alternative : le programme gratuit de SignPath Foundation pour les projets open source (https://signpath.org), à examiner au moment de la publication.
