//! Réglages du client : délais (ENF-COL-004), relances (ENF-COL-001),
//! limiteur (ENF-COL-005). Les valeurs par défaut sont celles de la
//! spécification ; les tests les réduisent pour ne pas dépendre de l'heure
//! réelle (ENF-TST-003).

use std::time::Duration;

/// Délais (ENF-COL-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Établissement de la connexion : 10 s.
    pub connect: Duration,
    /// Requête REST Colab : 30 s.
    pub rest: Duration,
    /// Attente demandée à chaque appel `:wait` : 30 s. Le délai HTTP de
    /// cet appel est `wait_call + rest` (choix signalé : la réponse doit
    /// pouvoir arriver après l'attente côté serveur).
    pub wait_call: Duration,
    /// Création au total (opération longue) : 15 min, configurable
    /// (`runtimes.creation_timeout_min`, 02 §5).
    pub creation_total: Duration,
    /// Requête de transfert (envoi en une fois, morceau, lecture de plage) : 120 s.
    pub transfer: Duration,
    /// Autres requêtes Jupyter (status, liste, suppression, dossier) :
    /// non fixé par la spécification ; 30 s comme une requête REST (choix signalé).
    pub runtime: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            rest: Duration::from_secs(30),
            wait_call: Duration::from_secs(30),
            creation_total: Duration::from_secs(15 * 60),
            transfer: Duration::from_secs(120),
            runtime: Duration::from_secs(30),
        }
    }
}

/// Relances (ENF-COL-001) : attente = aléa uniforme dans
/// [0, min(`cap`, `base` × 2^n)], au plus `max_attempts` tentatives,
/// échéance globale `deadline` ; `Retry-After` sert de minimum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// 1 s.
    pub base: Duration,
    /// 60 s.
    pub cap: Duration,
    /// 6 tentatives au plus (la première comprise).
    pub max_attempts: u32,
    /// 5 min depuis la première tentative.
    pub deadline: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            cap: Duration::from_secs(60),
            max_attempts: 6,
            deadline: Duration::from_secs(5 * 60),
        }
    }
}

/// Limiteur des requêtes REST Colab (ENF-COL-005).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestLimits {
    /// Requêtes REST simultanées : 4.
    pub max_in_flight: usize,
    /// Débit local hors création : 30 requêtes par minute (seau à jetons).
    pub per_minute: u32,
}

impl Default for RestLimits {
    fn default() -> Self {
        Self {
            max_in_flight: 4,
            per_minute: 30,
        }
    }
}

/// Réglages complets du client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientConfig {
    /// Délais.
    pub timeouts: Timeouts,
    /// Relances.
    pub retry: RetryPolicy,
    /// Limiteur REST.
    pub limits: RestLimits,
    /// Pause entre deux appels `:wait` qui rendent la main avant la fin
    /// (`:wait` est « au mieux », 04 §2) : 5 s, comme la sonde du jalon 0
    /// (choix signalé ; évite une boucle serrée sur le quota).
    pub wait_poll_interval: Duration,
    /// Taille d'un morceau d'envoi : 8 Mio de données brutes (EXF-COL-010).
    pub upload_chunk: usize,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            timeouts: Timeouts::default(),
            retry: RetryPolicy::default(),
            limits: RestLimits::default(),
            wait_poll_interval: Duration::from_secs(5),
            upload_chunk: usize::try_from(collabview_core::gateway::TRANSFER_CHUNK_BYTES)
                .unwrap_or(usize::MAX),
        }
    }
}
