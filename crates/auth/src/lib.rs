//! OAuth PKCE (connexion par la CLI au jalon 1), rafraîchissement,
//! révocation et coffre du système : implémente `TokenProvider` et
//! `SecretVault` de `collabview-core` (spécification :
//! `colab-dashboard/specs/05-authentification-secrets.md`, ADR-007 ;
//! constats réels : `colab-dashboard/CONNAISSANCES.md`).
//!
//! - [`AuthService`] : état de connexion, connexion par le navigateur du
//!   système et l'écoute de bouclage, repli manuel, jeton d'accès en
//!   mémoire, rafraîchissement unique, déconnexion (EXF-AUTH-001 à 004,
//!   006, 007, 010, 011, 013, 014 ; ENF-RES-002).
//! - [`transition`] : point unique de journalisation des changements d'état
//!   de connexion, par la machine de 03 §3.1 (EXF-DAT-005).
//! - [`KeyringVault`] : coffre réel de l'OS ; [`VaultService`] : appels
//!   bornés à 30 s par `spawn_blocking` (ENF-AUTH-001 à 006, ENF-RES-008).
//! - Garde réseau : sous `test-fakes`, seul `127.0.0.1` est admis ; sans,
//!   seuls les points d'accès de Google (ENF-PRIV-001, ENF-TST-004).
//! - TLS : rustls et magasin de certificats du système, sans option de
//!   désactivation (ENF-SEC-002).
//!
//! Aucun secret (jeton, code, `state`, `code_verifier`, secret client)
//! n'apparaît dans un journal, un `Debug` ou un message d'erreur
//! (ENF-SEC-001, ENF-AUTH-003).

#![forbid(unsafe_code)]

mod callback;
mod client;
mod endpoints;
mod error;
mod http;
mod pkce;
mod service;
/// Coffre de test sur fichier, partagé par les tests de bout en bout de la
/// CLI et de l'application (fonctionnalité `test-fakes` seulement).
#[cfg(feature = "test-fakes")]
pub mod test_vault;
pub mod transition;
mod vault;

pub use client::{ClientCredentials, SCOPE_COLAB, SCOPE_COLAB_READONLY, ScopeChoice};
pub use endpoints::{
    BuildKind, GOOGLE_AUTHORIZE, GOOGLE_REVOKE, GOOGLE_TOKEN, OAuthEndpoints, check_endpoints,
};
pub use error::LoginError;
pub use pkce::{Pasted, Pkce, challenge_s256, generate_state, parse_pasted, state_matches};
pub use service::{
    AuthService, AuthSettings, LOGIN_TIMEOUT, LoginOutcome, LoginWarning, LogoutReport,
    OAUTH_HTTP_TIMEOUT, PERMISSIONS_URL, PasteHandle, PendingLogin, REFRESH_MARGIN,
};
pub use vault::{
    APP_VAULT_KEYS, CLIENT_SECRET_KEY, KeyringVault, PROBE_KEY, REFRESH_TOKEN_KEY, SERVICE,
    VAULT_TIMEOUT, VaultService, store_component, vault_key,
};
