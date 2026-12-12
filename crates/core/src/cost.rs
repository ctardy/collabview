//! Estimation de consommation (06 §3), pure et sans I/O (EXF-CST-003).
//!
//! - `CU estimés = taux_CU_h × durée` en heures ; la durée d'un runtime
//!   `discovered` est comptée depuis sa première observation : c'est un
//!   **minimum** (« ≥ »).
//! - Un runtime sans taux connu n'entre pas dans la somme : elle devient
//!   « partielle » et le nombre de runtimes au coût inconnu est gardé
//!   (06 §3, plafonds sur la somme partielle).
//! - Solde estimé = dernière saisie manuelle − CU estimés depuis sa date
//!   (06 §3, EXF-CST-005) ; sans saisie, le solde est inconnu.
//! - Une durée négative (heure murale reculée entre deux heures
//!   persistées) compte pour zéro ; c'est `collabview-engine` qui journalise
//!   le `WARN` (EXF-DAT-007, `timing::persisted_elapsed`).

use std::collections::BTreeMap;
use std::time::Duration;

use time::UtcDateTime;

/// Taux estimé en CU par heure : nombre fini, positif ou nul.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct CuRate(f64);

/// Taux refusé : non fini ou négatif.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error("taux de CU invalide : {0} (nombre fini, positif ou nul attendu)")]
pub struct InvalidRate(pub f64);

impl CuRate {
    /// Taux validé.
    ///
    /// # Errors
    /// [`InvalidRate`] si la valeur est non finie ou négative.
    pub fn new(cu_per_hour: f64) -> Result<Self, InvalidRate> {
        if cu_per_hour.is_finite() && cu_per_hour >= 0.0 {
            Ok(Self(cu_per_hour))
        } else {
            Err(InvalidRate(cu_per_hour))
        }
    }

    /// Valeur en CU par heure.
    #[must_use]
    pub fn cu_per_hour(self) -> f64 {
        self.0
    }
}

/// Provenance d'un taux (EXF-CST-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RateSource {
    /// Valeur par défaut documentée, recopiée d'une source tierce et **non
    /// vérifiée** (06 §3).
    UnverifiedDefault,
    /// Valeur différente du défaut, donc saisie par l'utilisateur. La date
    /// de saisie n'est enregistrée nulle part au jalon 2 (la configuration
    /// n'a pas de clé pour elle, EXF-CFG-002) : elle est inconnue.
    UserEntered,
}

/// Taux applicable à un accélérateur et sa provenance.
///
/// `rates` : table effective `[rates]` de la configuration ; `defaults` :
/// table par défaut documentée. Un taux égal au défaut est un « défaut non
/// vérifié » ; un taux différent, ou absent des défauts, est « saisi ».
/// Accélérateur absent de `rates` : `None` (coût inconnu, 06 §3).
///
/// # Errors
/// [`InvalidRate`] si la valeur configurée est invalide (la configuration
/// est pourtant validée au chargement : erreur explicite, jamais ignorée).
pub fn rate_for(
    rates: &BTreeMap<String, f64>,
    defaults: &BTreeMap<String, f64>,
    accelerator: &str,
) -> Result<Option<(CuRate, RateSource)>, InvalidRate> {
    let Some(&value) = rates.get(accelerator) else {
        return Ok(None);
    };
    let rate = CuRate::new(value)?;
    // Égalité exacte voulue : le défaut est recopié tel quel du même texte.
    #[allow(clippy::float_cmp)]
    let source = if defaults.get(accelerator) == Some(&value) {
        RateSource::UnverifiedDefault
    } else {
        RateSource::UserEntered
    };
    Ok(Some((rate, source)))
}

/// CU estimés pour `elapsed` au taux `rate` (06 §3).
#[must_use]
pub fn estimated_cu(rate: CuRate, elapsed: Duration) -> f64 {
    rate.0 * elapsed.as_secs_f64() / 3600.0
}

/// Période d'activité d'un runtime, au taux figé (ou inconnu).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RuntimeUsage {
    /// Taux, `None` si inconnu (06 §3).
    pub rate: Option<CuRate>,
    /// Début compté : `requested_at` (runtime de l'application) ou
    /// `first_seen_at` (runtime `discovered`).
    pub start: UtcDateTime,
    /// Fin : `stopped_at`, ou maintenant.
    pub end: UtcDateTime,
    /// Vrai si `start` est une première observation (`discovered`) : le
    /// coût réel est au moins celui-ci.
    pub minimum: bool,
}

/// Somme estimée.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Estimate {
    /// CU estimés des runtimes au taux connu.
    pub known_cu: f64,
    /// Runtimes actifs sur la fenêtre dont le taux est inconnu : somme
    /// partielle s'il y en a au moins un.
    pub unknown_rate_runtimes: u32,
    /// Vrai si au moins un terme est un minimum (« ≥ »).
    pub minimum: bool,
}

impl Estimate {
    /// Somme de deux estimations (additivité par runtime, EXF-CST-003).
    #[must_use]
    pub fn combine(self, other: Self) -> Self {
        Self {
            known_cu: self.known_cu + other.known_cu,
            unknown_rate_runtimes: self
                .unknown_rate_runtimes
                .saturating_add(other.unknown_rate_runtimes),
            minimum: self.minimum || other.minimum,
        }
    }

    /// Vrai si une partie du coût est inconnue.
    #[must_use]
    pub fn is_partial(&self) -> bool {
        self.unknown_rate_runtimes > 0
    }
}

/// Durée de `[start, end]` ∩ `[from, to]` ; zéro si l'intersection est vide
/// ou si un intervalle est inversé.
#[must_use]
pub fn overlap(
    start: UtcDateTime,
    end: UtcDateTime,
    from: UtcDateTime,
    to: UtcDateTime,
) -> Duration {
    let lo = start.max(from);
    let hi = end.min(to);
    if hi <= lo {
        return Duration::ZERO;
    }
    (hi - lo).unsigned_abs()
}

/// Estimation d'un runtime sur la fenêtre `[from, to]`.
#[must_use]
pub fn usage_in_window(u: &RuntimeUsage, from: UtcDateTime, to: UtcDateTime) -> Estimate {
    let elapsed = overlap(u.start, u.end, from, to);
    let active = u.start.max(from) < u.end.min(to);
    match u.rate {
        Some(rate) => Estimate {
            known_cu: estimated_cu(rate, elapsed),
            unknown_rate_runtimes: 0,
            minimum: u.minimum && active,
        },
        None => Estimate {
            known_cu: 0.0,
            unknown_rate_runtimes: u32::from(active),
            minimum: u.minimum && active,
        },
    }
}

/// Estimation de plusieurs runtimes sur `[from, to]` : somme des termes.
#[must_use]
pub fn estimate(usages: &[RuntimeUsage], from: UtcDateTime, to: UtcDateTime) -> Estimate {
    usages
        .iter()
        .map(|u| usage_in_window(u, from, to))
        .fold(Estimate::default(), Estimate::combine)
}

/// Solde estimé depuis la dernière saisie manuelle (06 §3, EXF-CST-005).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BalanceEstimate {
    /// Solde saisi.
    pub entered_cu: f64,
    /// Date de la saisie.
    pub entered_at: UtcDateTime,
    /// CU estimés consommés depuis la saisie.
    pub consumed: Estimate,
    /// Solde estimé = saisie − consommation estimée. Si la consommation est
    /// un minimum ou partielle, le solde réel est au plus cette valeur.
    pub remaining_cu: f64,
}

/// Solde estimé à `now` à partir de la dernière saisie manuelle.
#[must_use]
pub fn estimated_balance(
    entered_cu: f64,
    entered_at: UtcDateTime,
    usages: &[RuntimeUsage],
    now: UtcDateTime,
) -> BalanceEstimate {
    let consumed = estimate(usages, entered_at, now);
    BalanceEstimate {
        entered_cu,
        entered_at,
        consumed,
        remaining_cu: entered_cu - consumed.known_cu,
    }
}
