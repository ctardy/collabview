//! Faux Colab (REST + Jupyter), horloge simulée, faux fournisseur de jeton
//! et capture des journaux ; **dépendance de test uniquement**
//! (spécification : `colab-dashboard/specs/04-integration-colab.md` §8,
//! `12-tests-qualite.md`).
//!
//! État au lot 1b :
//! - [`fake::FakeColab`] : serveur HTTP local (`127.0.0.1`, port éphémère)
//!   qui sert les 7 opérations REST du contrat épinglé et le serveur
//!   Jupyter d'un runtime (status, contents avec `chunk`, files avec
//!   `Range`, liste, suppression). Chaque requête reçue est validée contre
//!   le contrat épinglé (ENF-COL-010) ou le contrat Jupyter observé
//!   (ENF-COL-012) ; un écart est consigné et fait échouer le test.
//!   Les formes de réponse reproduisent les constats réels de
//!   `colab-dashboard/CONNAISSANCES.md`.
//! - [`clock::SimClock`] : horloge simulée (port `Clock`, ENF-TST-003).
//! - [`tokens::FakeTokens`] : faux `TokenProvider` (le faux OAuth complet
//!   arrive au lot 1c).
//! - [`logs::LogCapture`] : capture des journaux `tracing` d'un test.
//!
//! Lot 1c, sous la fonctionnalité `test-fakes` (ENF-TST-004) :
//! - [`oauth::FakeOAuth`] : faux serveur d'autorisation, de jeton et de
//!   révocation de Google (`client_secret` exigé, PKCE S256 vérifié,
//!   `access_denied`, `invalid_grant`, 5xx, lenteur, scopes partiels) ;
//! - [`vault::FakeVault`] : faux coffre en mémoire (absent, verrouillé,
//!   bloquant).
//!
//! Jalon 3, sous `test-fakes` : [`pilot`] (faux `ColabControl` en
//! mémoire pour `collabview-engine`, sonde Jupyter et confirmation
//! simulées).
//!
//! Jalon 5, lot A0 : point d'accroche [`exec::ExecHandler`] de
//! l'exécution simulée, branché sur [`fake::FakeColab`] et sur
//! `pilot::MemSessions`. Noyau Jupyter et WebSocket (lot A), table de
//! processus du faux runtime (lots B et C) : à venir.

#![forbid(unsafe_code)]

pub mod clock;
pub mod exec;
pub mod fake;
pub mod logs;
#[cfg(feature = "test-fakes")]
pub mod oauth;
#[cfg(feature = "test-fakes")]
pub mod pilot;
pub mod tokens;
#[cfg(feature = "test-fakes")]
pub mod vault;

mod contract;
mod jupyter_contract;
mod ws;
