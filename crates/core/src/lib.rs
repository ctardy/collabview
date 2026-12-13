//! Domaine de collabview : entités, invariants et **ports** (traits).
//!
//! Spécification : `colab-dashboard/specs/02-architecture.md` §2 (ports) et
//! `03-domaine-donnees.md` (entités, invariants).
//!
//! Cette crate est synchrone et sans I/O (ENF-ARC-002) ; seules les
//! signatures `async fn` des ports sont asynchrones (`async-trait`).
//!
//! État au lot 1a : identifiants de runtime (EXF-DAT-001) et ports avec les
//! types minimaux nécessaires à leur compilation.
//!
//! Lot 1d : machines à états du runtime et de l'exécution ([`state`],
//! EXF-DAT-005) ; durées en cours sur l'horloge monotone
//! ([`clock::Countdown`], [`clock::Stopwatch`], [`clock::WallElapsed`],
//! EXF-DAT-007). Décision du 2026-12-11 : pas de `tracing` dans core ; une
//! transition illégale est renvoyée sous la forme
//! `DomainError::IllegalTransition`, et c'est `collabview-engine` qui la
//! journalise en `ERROR`.
//!
//! Lot 2b : estimation de coût pure ([`cost`], EXF-CST-003) et échéances
//! des jetons ([`expiry`], EXF-AUTH-017, EXF-COL-002, ENF-RES-009).
//!
//! Jalon 3 (pilotage) : entité `RuntimeSession` ([`runtime::RuntimeRecord`]),
//! règles pures des garde-fous et de la création ([`guard`], 06 §2 et §4),
//! décisions de la réconciliation ([`reconcile`], 06 §5).
//!
//! Jalon 4 (projets et prompts) : rendu des prompts paramétrables
//! ([`prompt`], EXF-PRM-002, EXF-PRM-003), raisons de non-lancement
//! (EXF-PRJ-003, EXF-PRM-004) et comparaison de versions ([`diff`],
//! EXF-PRM-001).

#![forbid(unsafe_code)]

pub mod artifact_path;
pub mod auth;
pub mod clock;
pub mod colab;
pub mod confirm;
pub mod cost;
pub mod diff;
pub mod error;
pub mod expiry;
pub mod gateway;
pub mod guard;
pub mod ids;
pub mod output;
pub mod ports;
pub mod prompt;
pub mod reconcile;
pub mod repo;
pub mod runtime;
pub mod secret;
pub mod state;

pub use error::ErrorKind;
pub use ids::{DomainError, InstallationId, RuntimeId, RuntimeName, Ulid};
pub use secret::SecretString;
