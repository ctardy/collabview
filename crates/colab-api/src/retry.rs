//! Attente exponentielle avec gigue complète (ENF-COL-001) :
//! attente = aléa uniforme dans [0, min(`cap`, `base` × 2^n)] ; l'en-tête
//! `Retry-After`, s'il est présent, sert de minimum.

use std::time::{Duration, SystemTime};

use crate::config::RetryPolicy;

/// Plafond de l'attente avant la relance d'indice `n` (0 pour la première
/// relance) : min(`cap`, `base` × 2^n), sans débordement.
#[must_use]
pub fn backoff_ceiling(policy: &RetryPolicy, n: u32) -> Duration {
    let factor = 1u32.checked_shl(n).unwrap_or(u32::MAX);
    policy
        .base
        .checked_mul(factor)
        .unwrap_or(Duration::MAX)
        .min(policy.cap)
}

/// Attente avant la relance d'indice `n`, pour un tirage `unit` dans
/// [0, 1) (gigue complète), au moins `retry_after` s'il est donné.
#[must_use]
pub fn backoff_delay(
    policy: &RetryPolicy,
    n: u32,
    unit: f64,
    retry_after: Option<Duration>,
) -> Duration {
    let jitter = backoff_ceiling(policy, n).mul_f64(unit.clamp(0.0, 1.0));
    jitter.max(retry_after.unwrap_or(Duration::ZERO))
}

/// `Retry-After` (RFC 9110 §10.2.3) : secondes, ou date HTTP (attente
/// jusqu'à cette date, nulle si elle est passée). `None` si illisible.
#[must_use]
pub fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let v = value.trim();
    if let Ok(secs) = v.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    httpdate::parse_http_date(v)
        .ok()
        .map(|at| at.duration_since(now).unwrap_or(Duration::ZERO))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        /// ENF-COL-001 (ENF-TST-006) : attente dans [0, min(60 s, 1 s × 2^n)]
        /// sans `Retry-After` ; jamais sous `Retry-After` quand il est présent.
        #[test]
        fn enf_col_001_backoff_bounds(n in 0u32..64, unit in 0.0f64..1.0, ra in proptest::option::of(0u64..600)) {
            let p = RetryPolicy::default();
            let ceiling = Duration::from_secs(60).min(Duration::from_secs(1u64.checked_shl(n).unwrap_or(u64::MAX)));
            prop_assert_eq!(backoff_ceiling(&p, n), ceiling);
            let d = backoff_delay(&p, n, unit, None);
            prop_assert!(d <= ceiling);
            if let Some(s) = ra {
                let ra = Duration::from_secs(s);
                let d = backoff_delay(&p, n, unit, Some(ra));
                prop_assert!(d >= ra);
                prop_assert!(d <= ceiling.max(ra));
            }
        }
    }

    #[test]
    fn enf_col_001_backoff_full_jitter_uses_whole_range() {
        let p = RetryPolicy::default();
        assert_eq!(backoff_delay(&p, 3, 0.0, None), Duration::ZERO);
        assert_eq!(backoff_delay(&p, 3, 0.5, None), Duration::from_secs(4));
        assert_eq!(backoff_ceiling(&p, 0), Duration::from_secs(1));
        assert_eq!(backoff_ceiling(&p, 6), Duration::from_secs(60));
    }

    #[test]
    fn enf_col_001_retry_after_seconds_and_http_date() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_777);
        assert_eq!(
            parse_retry_after("120", now),
            Some(Duration::from_secs(120))
        );
        // 784111777 = Sun, 06 Nov 1994 08:49:37 GMT (RFC 9110).
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:49:47 GMT", now),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:49:27 GMT", now),
            Some(Duration::ZERO)
        );
        assert_eq!(parse_retry_after("bientôt", now), None);
    }
}
