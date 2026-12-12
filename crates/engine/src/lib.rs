//! Services d'application de collabview (02 §2) : orchestration
//! asynchrone, tâches de fond et garde-fous, à travers les seuls ports de
//! `collabview-core` (ENF-ARC-003).
//!
//! État au lot 1a :
//! - [`config`] : configuration TOML validée (EXF-CFG-001 à 004) ;
//! - [`telemetry`] : journaux JSON structurés, masquage des secrets, niveau
//!   modifiable sans redémarrage, hook de panique (ENF-OBS-003, ENF-OBS-004,
//!   ENF-ERR-004).
//!
//! Placement (choix signalé) : la configuration et les journaux sont
//! partagés par les deux racines de composition (`collabview-app`,
//! `collabview-cli`) ; `collabview-engine` est la seule crate commune aux
//! deux qui a le droit de faire des I/O.
//!
//! Ajouts du lot 1c :
//! - [`clock::SystemClock`] : horloge réelle (port `Clock`) ;
//! - [`fs::create_private_dir_all`] : dossiers réservés à l'utilisateur
//!   (ENF-SEC-005) ;
//! - [`instance`] : verrou d'instance unique (ENF-CNC-006).
//!
//! Ajouts du lot 1d :
//! - [`supervisor`] : jeton d'annulation racine, `JoinSet` racine, arrêt en
//!   moins de 5 s (ENF-CNC-001) ; canaux bornés entre acteurs, canal plein →
//!   `Busy` (ENF-CNC-004) ;
//! - [`transition`] : point unique de journalisation des transitions d'état
//!   (EXF-DAT-005) ;
//! - [`timing`] : durées recalculées depuis des heures murales persistées,
//!   jamais négatives (EXF-DAT-007).
//!
//! Jalon 3 :
//! - [`pilot`] : acteur de pilotage des runtimes (`RuntimeManager`,
//!   `CostGuard`, `Reconciler`, 02 §3, 06 §2, §4, §5) ;
//! - [`metrics`] : métriques locales en mémoire (ENF-OBS-010, 10 §4).
//!
//! Jalon 4 :
//! - [`wipe`] : suppression complète des données locales (EXF-DAT-024).

#![forbid(unsafe_code)]

pub mod catalog;
pub mod clock;
pub mod collect;
pub mod config;
pub mod doctor;
pub mod fs;
pub mod inputs;
pub mod installation;
pub mod instance;
pub mod metrics;
pub mod pilot;
pub mod privacy;
pub mod runtime;
pub mod supervisor;
pub mod telemetry;
pub mod timing;
pub mod transition;
pub mod wipe;
