# ADR-011 — Aucun budget de taille pour le binaire ni l'installateur

Statut : **décidé** le 2026-12-13 par le porteur du projet. Exigence : ENF-PERF-003 (DOIT, [11](../11-performance.md) §2), **retirée**. Jalon : 5.

## Contexte
ENF-PERF-003 fixait deux budgets : 20 Mio pour le binaire principal et 25 Mio pour l'installateur. La spec ([11](../11-performance.md) §1) impose une ADR pour toute modification de budget.

Au jalon 5, le lot A a avancé au jalon 5 le contrôle `[ci]`, prévu au jalon 7 : l'étape « Taille des binaires release » du job `release-features` échouait au-delà de 20 971 520 o. Une fois les lots A, C et D fusionnés, `collabview-app.exe` mesurait 21 457 408 o (20,46 Mio), avec le profil release de 11 §3. Le contrôle aurait donc échoué.

## Décision
Le porteur du projet ne fixe aucun budget de taille : « je m'en fous de la taille ». ENF-PERF-003 est retirée, sans remplaçante, et l'étape de contrôle de la CI est supprimée. La taille n'est plus un critère pour choisir une dépendance.

## Conséquences
- Aucune passe de réduction de taille n'est menée.
- Le profil release de 11 §3 est conservé, car il vise la latence. `panic` reste `"unwind"`.
- Les budgets de latence, de mémoire et de débit sont inchangés : ENF-PERF-001, 002, 004, 005, 007 et 008.
- Le WebSocket du noyau reste écrit à la main dans `jupyter_ws.rs`. Ce choix a été fait sous l'ancien budget. Il pourra être revu s'il pose un problème de maintenance, mais pas pour une raison de taille.
