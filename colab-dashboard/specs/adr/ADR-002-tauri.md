# ADR-002 — Tauri 2 et interface TypeScript sans framework

Statut : accepté (2026-12-11, cahier §4.1 et §9). Jalon : 1.

## Contexte
Il faut une vraie application de bureau multiplateforme, avec de vrais installateurs, sans serveur HTTP local permanent, et une surface de dépendances npm minimale.

## Décision
Tauri 2 (webview du système) ; interface en TypeScript sans framework, construite avec Vite et embarquée dans le binaire ; communication par commandes IPC et événements Tauri ; connexion Google dans le navigateur du système (plugin `opener`).

## Conséquences
- Webview différente par OS : WebView2 (Windows), WKWebView (macOS), WebKitGTK 4.1 (Linux, Ubuntu 22.04 minimum) ; comportements à tester sur les trois.
- Sécurité : CSP stricte, capabilities minimales (ENF-UIS-001/002) ; la sortie de code est affichée comme texte.
- Sans framework : composants écrits à la main, discipline nécessaire (lint ENF-UIS-003, quatre états par zone).
- e2e par WebDriver limité à Windows et Linux (12 §1).

## Alternatives écartées
- Page web servie par un serveur local : port permanent (contraire à ADR-003).
- Interface native par OS : trois interfaces à maintenir.
- egui/iced : accessibilité (lecteurs d'écran) moins mature que le web, risque pour WCAG 2.1 AA.
- Framework front (React, Svelte…) : dépendances npm et chaîne plus lourdes pour un gain limité à cette échelle.
