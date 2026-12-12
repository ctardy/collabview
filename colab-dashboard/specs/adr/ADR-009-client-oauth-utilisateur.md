# ADR-009 — Client OAuth fourni par chaque utilisateur (v1)

Statut : **décidé le 2026-12-11** par le porteur du projet. Reste ouvert (Q7) : la conduite si Google refuse la vérification. Jalon : 1.

## Contexte
L'application sera publiée en open source. Une application de bureau est un client public qui ne peut pas garder de secret (documentation Google). Distribuer un client du projet implique probablement une vérification de l'application par Google selon la classification du scope `colaboratory` (inconnue), un plafond d'utilisateurs tant qu'elle n'est pas vérifiée, et un quota « par projet » partagé par tous.

**Conflit avec le cahier des charges** : le cahier vise « n'importe qui » et une installation facile pour un utilisateur non technique (§1, §6), et parle d'un « Client OAuth à nous » (§5), qui se lit comme un client du projet. Le modèle A seul ne respecte pas ces trois points pour un public grand public.

## Décision (échelonnée)
- Jalons 0 à 6, usage privé : chaque utilisateur crée son projet Google Cloud, **s'ajoute comme utilisateur test**, crée son client OAuth « Desktop » et saisit son `client_id` dans l'assistant ([05](../05-authentification-secrets.md) §2). Aucun identifiant n'est embarqué (ENF-OSS-003).
- Avant toute publication 1.0 grand public : client fourni par le projet **et vérifié par Google** (modèle B), le modèle A restant disponible en mode avancé. Aucune 1.0 publique tant que la vérification n'est pas obtenue ou qu'une option de repli n'est pas décidée (EXF-AUTH-016), et critère d'installation mesuré (EXF-AUTH-015).
- Si Google refuse la vérification ou la rend trop coûteuse : quatre options de repli en [05](../05-authentification-secrets.md) §2, dont un public technique avec le modèle A seul. Le choix reste ouvert (Q7).

## Conséquences
- Pas de dépendance au projet Google Cloud du mainteneur ; quotas propres à chaque utilisateur.
- Installation plus difficile pour un non-technicien : guide pas à pas avec captures, fr/en.
- Projet en « Testing » : reconnexion tous les 7 jours (fait sourcé), signalée par l'interface (EXF-AUTH-012).

## Alternatives écartées
- Client distribué par le projet **dès les jalons 0 à 6** : écarté pour l'usage privé, car la vérification Google demande du temps et a un coût inconnu (EXF-VAL-004). Il n'est **pas** écarté pour la 1.0 publique, où la décision le rend obligatoire.
- Modèle A seul pour la 1.0 grand public : écarté par la décision, sauf comme option de repli si Google refuse la vérification (Q7).
- Flux « appareil » : liste de scopes restreinte, compatibilité du scope Colab non confirmée (cahier §5).
