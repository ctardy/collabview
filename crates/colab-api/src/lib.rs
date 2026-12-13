//! Client typé de l'API REST Colab et du serveur Jupyter d'un runtime
//! (spécification : `colab-dashboard/specs/04-integration-colab.md`).
//!
//! - [`rest::ColabClient`] implémente le port `ColabControl` : les 7
//!   opérations REST du §2, typées d'après la copie épinglée du contrat
//!   (`contract/`, révision [`contract::CONTRACT_REVISION`], EXF-COL-001).
//! - [`jupyter::JupyterClient`] : port `RuntimeSession` sur le serveur
//!   Jupyter d'un runtime (status, contents, envoi en flux par morceaux,
//!   files avec `Range` et téléchargement en flux, liste, suppression,
//!   noyau et exécution de contrôle par la WebSocket du noyau, jalon 5).
//! - Relances (ENF-COL-001 à 003), délais (ENF-COL-004), limiteur
//!   (ENF-COL-005), garde réseau (ENF-COL-011), journal de chaque appel
//!   sortant (ENF-OBS-001), réponse non conforme → `COLAB_CONTRACT_VIOLATION`
//!   (ENF-RES-010), client HTTP unique reqwest + rustls (ENF-ARC-005).

#![forbid(unsafe_code)]

pub mod config;
pub mod contract;
pub mod endpoint;
pub mod jupyter;
pub mod limiter;
pub mod rest;
pub mod retry;

mod http;
mod jupyter_ws;
mod transfer;
mod wire;

pub use config::{ClientConfig, RestLimits, RetryPolicy, Timeouts};
pub use endpoint::{BuildKind, ClientBuildError, ColabEndpoint};
pub use http::HttpFactory;
pub use jupyter::{JupyterClient, JupyterSessionFactory};
pub use rest::ColabClient;
