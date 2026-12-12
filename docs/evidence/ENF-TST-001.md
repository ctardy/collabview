# ENF-TST-001 : preuve de revue

Exigence (12 §2) : tout correctif de bug commence par un test qui échoue
(rouge) et le fait passer. Critère : `[revue]` le commit du test précède ou
accompagne le correctif ; le test échoue sur le commit parent.

## 1. Revue de l'historique (2026-12-11, fin du jalon 1)

Commits du code produit depuis le premier lot (`8df7f5f`) jusqu'à `1c2c259`.
Les commits « Jalon 1, lot 1a/1b/1c » livrent des fonctions neuves (pas des
correctifs) ; les commits « Étape 0 » et « Spec » ne touchent pas le code
produit ; `83bc3c7` modifie seulement le faux OAuth de `collabview-testkit`
(forme longue du scope `email`) et la spec, pas le code livré.

Un seul correctif de bug du code livré : `226b76b`.

### `226b76b` : contrôle des ACL indépendant du `PSModulePath` hérité

- Défaut : lancé depuis PowerShell 7, le processus héritait d'un
  `PSModulePath` qui faisait échouer `Get-Acl` dans Windows PowerShell 5.1 ;
  le dossier de données était refusé et toute commande sortait en erreur
  (ENF-SEC-005).
- Test et correctif dans le même commit (`git show --stat 226b76b`) : le test
  `enf_sec_005_acl_check_ignores_a_foreign_psmodulepath`
  (`crates/cli/tests/cli_e2e.rs`) accompagne le correctif
  (`crates/engine/src/fs.rs`, `.env_remove("PSModulePath")`).
- Le test échoue sur le commit parent, vérifié le 2026-12-11 : arbre de
  `226b76b^` extrait (`git archive`), **seul** le diff du test appliqué
  (`git diff 226b76b^ 226b76b -- crates/cli/tests/cli_e2e.rs`), puis
  `cargo test --locked -p collabview-cli --test cli_e2e -- --exact enf_sec_005_acl_check_ignores_a_foreign_psmodulepath`.
  Résultat brut (extrait) :

  ```
  test enf_sec_005_acl_check_ignores_a_foreign_psmodulepath ... FAILED
  collabview-cli : dossier de données …\data : ACL de …\data : PowerShell a échoué (exit code: 1) :
  Get-Acl : La commande « Get-Acl » a été trouvée dans le module « Microsoft.PowerShell.Security »,
  mais ce dernier n'a pas pu être chargé.
  test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 8 filtered out
  ```

- Le même test passe sur `226b76b` et après (suite complète du lot 1d).

## 2. Correctif du lot 1d (même règle appliquée)

- Défaut trouvé en préparant EXF-DAT-007 : l'échéance du jeton d'accès en
  mémoire (`crates/auth/src/service.rs`, `Cached`) était calculée sur l'heure
  murale ; un recul de l'horloge du système prolongeait un jeton près
  d'expirer, une avance l'expirait trop tôt.
- Tests écrits d'abord, rouges sur le code d'avant :
  `exf_dat_007_access_token_expiry_ignores_a_wall_clock_jump_back` (« rafraîchissement
  attendu » : 0 appel au lieu de 1) et
  `exf_dat_007_access_token_survives_a_wall_clock_jump_forward` (jeton
  rafraîchi à tort) ; verts après passage à un compte à rebours monotone
  (`collabview_core::clock::Countdown`). Test et correctif dans le même
  commit (lot 1d).

## 3. Correctif de la passe 2 du lot 1d

- Défaut : `logout` sans client OAuth configuré faisait passer l'état de
  `not_configured` à `disconnected`, état réservé à un client configuré
  (arc absent de 03 §3.1 amendé).
- Test écrit d'abord, rouge sur le code d'avant :
  `exf_dat_005_logout_while_not_configured_keeps_not_configured`
  (`left: Disconnected`, `right: NotConfigured`) ; vert après correction
  (`crates/auth/src/service.rs`, `logout`). Même commit que le correctif.

## 4. Limite

Les échanges entre agents (passes de relecture et de correction) ne sont pas
versionnés : seule l'histoire Git est vérifiable, et c'est elle que couvre
cette revue. Règle à suivre au jalon suivant : un correctif = un commit qui
contient son test, et le message nomme le test (comme `226b76b`).
