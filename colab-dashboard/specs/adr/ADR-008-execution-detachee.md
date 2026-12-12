# ADR-008 — Exécution des runs en processus détaché sur le runtime

Statut : **décidé (conditionnel)** le 2026-12-11 par le porteur du projet (Q12) : la décision vaut si l'essai EXF-VAL-008 du jalon 0 réussit. Jalon : 5.

**Point au 2026-12-12 (jalon 5, lot A0)** : **non encore validée**, l'essai EXF-VAL-008 reste à faire. Le lot B (lanceur et exécution) n'est pas fusionné avant cet essai ([07](../07-projets-prompts-execution.md) §4.2). Annulation par fichier `cancel.request` et `status.json` étendu (`outcome`, `signal`, `launcher_version`) : décisions du même jour, même section.

## Contexte
Le runtime est un serveur Jupyter. Les exécutions peuvent durer des heures (image → 3D) alors que le jeton court expire en ~1 h (référence MCP ; constaté le 2026-12-11 : `expireTime` ≈ création + 1 h, nouveau jeton à chaque `get` ou `list`, CONNAISSANCES) et que l'application peut être fermée ou planter. Le suivi par WebSocket du noyau perd la sortie émise pendant une déconnexion.

**Amendement v0.6 (constaté le 2026-12-11, CONNAISSANCES ; [04](../04-integration-colab.md) §3.1)** : la WebSocket du noyau n'est pas fiable, même pour une commande courte. Pendant un `execute_request`, la connexion est coupée de façon intermittente (2 coupures sur 4 au diagnostic n°5, 4 sur 4 à l'essai CPU n°9, la plupart des essais des diagnostics 1 à 4), juste après un `kernel_info` réussi, quel que soit le jeton, le mode de création du noyau (`/api/kernels` ou `/api/sessions`) ou le délai depuis le démarrage. Cause inconnue. Si le code a tourné malgré la coupure n'est pas établi : **À CONFIRMER (diagnostic n°6)**. La version initiale de cet ADR supposait implicitement qu'une courte exécution de contrôle aboutissait ; ce n'est pas le cas.

## Décision
Chaque run lance, par une courte exécution de contrôle, un lanceur Python qui exécute le code dans un processus détaché et écrit sortie, statut et manifeste dans des fichiers du runtime ([07](../07-projets-prompts-execution.md) §3–4). L'application suit ces fichiers par lectures `Range`.

Règles ajoutées en v0.6 pour que le lancement reste sûr, que le code tourne ou non malgré une coupure (EXF-COL-007, EXF-RUN-015) :
- **aucune WebSocket unique** : une connexion neuve par commande, `kernel_info` avant `execute_request`, fermée ensuite ; reconnexion bornée (ENF-COL-001) seulement **avant** l'envoi ;
- **lancement idempotent** : la commande, paramétrée par le `run_id`, crée `runs/<run_id>/launch.lock` en mode exclusif avant de démarrer le lanceur, et ne fait rien si ce témoin existe ;
- **vérification par fichiers** via l'API `contents` (`launch.lock`, `status.json`), jamais par la réponse de la WebSocket ;
- **jamais de renvoi à l'aveugle** : après une coupure qui suit l'envoi, l'application lit `launch.lock` ; elle ne renvoie la même commande que s'il est absent, dans la borne d'ENF-COL-001, puis déclare `launch_error`.

## Conséquences
- Reprise exacte après coupure, expiration du jeton ou redémarrage de l'application.
- Le lanceur applique lui-même la durée maximale et vérifie les empreintes des entrées (EXF-RUN-006, EXF-RUN-011) : un run reste borné même application fermée.
- Une seule connexion longue n'est jamais nécessaire ; la WebSocket ne sert qu'au lancement et à l'annulation, et son issue n'est jamais tenue pour certaine (amendement v0.6).
- Une coupure de la WebSocket ne peut ni lancer un run deux fois (témoin exclusif) ni le perdre (vérification par fichiers, puis `launch_error` explicite).
- Sortie texte seulement ; latence d'affichage 0,5–5 s ; pas d'état Python conservé entre runs (le prompt `setup` et le disque du runtime servent de cache).
- Dépend de la présence de `python` et de la possibilité de lancer des processus sur le runtime : **À VÉRIFIER (jalon 0)** ; EXF-VAL-008 n'est pas encore essayé au 2026-12-11 (il attend une exécution par WebSocket réussie dans la sonde complète). Constaté : le noyau par défaut est `python3`.

## Si l'essai EXF-VAL-008 échoue
L'essai échoue si le noyau ne peut pas lancer de processus détaché, si `python` est absent, ou si le processus ne survit pas à la fermeture de la session du noyau. Les coupures de WebSocket (amendement v0.6) ne font pas échouer l'essai à elles seules, puisque le lancement est rejouable ; si elles empêchent tout lancement dans la borne de réessais, le plan B MCP `execute_code` pour le seul lancement (ci-dessous) est réexaminé (EXF-VAL-007, Q11).
- La décision tombe : ADR-008 repasse à « proposé » et Q12 est rouverte.
- Le résultat brut de l'essai est consigné (EXF-VAL-008), puis le choix du mode d'exécution est repris par le porteur du projet, parmi les alternatives ci-dessous ou une nouvelle option.
- Aucune exigence du jalon 5 qui dépend de ce mode (07 §3 et §4) n'est implémentée avant la nouvelle décision.

## Alternatives écartées
- Exécution dans le noyau avec sortie par WebSocket : perte de sortie à la déconnexion, reprise impossible après plantage. Conservée pour la v2 (« noyau persistant »).
- Outil MCP `execute_code` pour tout le run : coupure à 600 s, sortie tronquée (référence MCP). Gardé comme plan B pour le seul lancement.
