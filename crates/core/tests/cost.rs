//! EXF-CST-003 : calcul de coût pur, tests de propriétés (ENF-TST-006) ;
//! EXF-CST-001 : provenance du taux.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::time::Duration;

use collabview_core::cost::{
    CuRate, RateSource, RuntimeUsage, estimate, estimated_balance, estimated_cu, rate_for,
};
use proptest::prelude::*;
use time::UtcDateTime;

fn at(secs: i64) -> UtcDateTime {
    UtcDateTime::from_unix_timestamp(1_800_000_000 + secs).unwrap()
}

proptest! {
    #[test]
    fn exf_cst_003_zero_duration_costs_zero(rate in 0.0f64..100.0) {
        prop_assert_eq!(estimated_cu(CuRate::new(rate).unwrap(), Duration::ZERO), 0.0);
    }

    #[test]
    fn exf_cst_003_cost_is_monotone_in_duration(rate in 0.0f64..100.0, a in 0u64..1_000_000, b in 0u64..1_000_000) {
        let r = CuRate::new(rate).unwrap();
        let (lo, hi) = (a.min(b), a.max(b));
        prop_assert!(estimated_cu(r, Duration::from_secs(lo)) <= estimated_cu(r, Duration::from_secs(hi)));
    }

    #[test]
    fn exf_cst_003_cost_is_additive_over_split_periods(rate in 0.0f64..100.0, a in 0i64..500_000, b in 0i64..500_000) {
        let r = Some(CuRate::new(rate).unwrap());
        let whole = RuntimeUsage { rate: r, start: at(0), end: at(a + b), minimum: false };
        let first = RuntimeUsage { rate: r, start: at(0), end: at(a), minimum: false };
        let second = RuntimeUsage { rate: r, start: at(a), end: at(a + b), minimum: false };
        let w = estimate(&[whole], at(0), at(a + b)).known_cu;
        let s = estimate(&[first, second], at(0), at(a + b)).known_cu;
        prop_assert!((w - s).abs() <= 1e-9 * w.max(1.0));
    }

    #[test]
    fn exf_cst_003_invalid_rates_are_refused(rate in prop_oneof![Just(f64::NAN), Just(f64::INFINITY), -1e6f64..-1e-9]) {
        prop_assert!(CuRate::new(rate).is_err());
    }
}

#[test]
fn exf_cst_003_one_hour_of_t4_costs_its_rate() {
    let r = CuRate::new(1.24).unwrap();
    assert!((estimated_cu(r, Duration::from_secs(3600)) - 1.24).abs() < 1e-12);
}

#[test]
fn exf_cst_003_unknown_rate_makes_the_sum_partial_and_discovered_a_minimum() {
    let known = RuntimeUsage {
        rate: Some(CuRate::new(2.0).unwrap()),
        start: at(0),
        end: at(1800),
        minimum: true,
    };
    let unknown = RuntimeUsage {
        rate: None,
        start: at(0),
        end: at(3600),
        minimum: false,
    };
    let e = estimate(&[known, unknown], at(0), at(3600));
    assert!((e.known_cu - 1.0).abs() < 1e-12);
    assert_eq!(e.unknown_rate_runtimes, 1);
    assert!(e.is_partial());
    assert!(e.minimum);
}

#[test]
fn exf_cst_003_window_clips_periods_and_ignores_inverted_ones() {
    let r = Some(CuRate::new(3.6).unwrap());
    let u = RuntimeUsage {
        rate: r,
        start: at(-3600),
        end: at(3600),
        minimum: false,
    };
    assert!((estimate(&[u], at(0), at(1000)).known_cu - 1.0).abs() < 1e-12);
    let inverted = RuntimeUsage {
        rate: r,
        start: at(100),
        end: at(0),
        minimum: true,
    };
    let e = estimate(&[inverted], at(0), at(1000));
    assert_eq!(e.known_cu, 0.0);
    assert!(!e.minimum);
}

#[test]
fn partial_cst_005_balance_is_last_entry_minus_estimated_use_since() {
    let u = RuntimeUsage {
        rate: Some(CuRate::new(10.0).unwrap()),
        start: at(-7200),
        end: at(3600),
        minimum: false,
    };
    let b = estimated_balance(100.0, at(0), &[u], at(3600));
    assert!((b.consumed.known_cu - 10.0).abs() < 1e-12);
    assert!((b.remaining_cu - 90.0).abs() < 1e-12);
}

#[test]
fn partial_cst_001_rate_source_is_unverified_default_or_user_entered() {
    let defaults: BTreeMap<String, f64> =
        [("T4".to_owned(), 1.24), ("A100".to_owned(), 8.16)].into();
    let mut rates = defaults.clone();
    rates.insert("A100".to_owned(), 9.0);
    rates.insert("Z9".to_owned(), 1.0);
    let src = |a: &str| rate_for(&rates, &defaults, a).unwrap().map(|(_, s)| s);
    assert_eq!(src("T4"), Some(RateSource::UnverifiedDefault));
    assert_eq!(src("A100"), Some(RateSource::UserEntered));
    assert_eq!(src("Z9"), Some(RateSource::UserEntered));
    assert_eq!(src("L4"), None);
    rates.insert("BAD".to_owned(), -1.0);
    assert!(rate_for(&rates, &defaults, "BAD").is_err());
}
