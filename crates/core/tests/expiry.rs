//! EXF-AUTH-017, EXF-AUTH-012 : échéance du jeton de rafraîchissement ;
//! EXF-COL-002 et ENF-RES-009 : seuil du jeton court et écart d'horloge.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use collabview_core::expiry::{
    ClockSkew, ExpirySource, RefreshExpiry, SkewError, expiry_banner_due, refresh_expiry,
    short_token_refresh_due, short_token_threshold,
};
use time::UtcDateTime;

fn at(secs: i64) -> UtcDateTime {
    UtcDateTime::from_unix_timestamp(1_800_000_000 + secs).unwrap()
}
const H: i64 = 3600;

#[test]
fn partial_auth_017_response_expiry_wins_then_testing_then_unknown() {
    let r = refresh_expiry(Some(at(10)), true, Some(at(0)));
    assert_eq!(
        r,
        RefreshExpiry::Known {
            at: at(10),
            source: ExpirySource::TokenResponse
        }
    );
    let t = refresh_expiry(None, true, Some(at(0)));
    assert_eq!(
        t,
        RefreshExpiry::Known {
            at: at(7 * 24 * H),
            source: ExpirySource::TestingDeclared
        }
    );
    assert_eq!(
        refresh_expiry(None, false, Some(at(0))),
        RefreshExpiry::Unknown
    );
    assert_eq!(refresh_expiry(None, true, None), RefreshExpiry::Unknown);
}

#[test]
fn partial_auth_012_banner_appears_24_hours_before_expiry() {
    let e = refresh_expiry(None, true, Some(at(0)));
    assert!(!expiry_banner_due(e, at(6 * 24 * H - 1)));
    assert!(expiry_banner_due(e, at(6 * 24 * H)));
    assert!(expiry_banner_due(e, at(8 * 24 * H)));
    assert!(!expiry_banner_due(RefreshExpiry::Unknown, at(100 * 24 * H)));
}

#[test]
fn partial_col_002_threshold_is_ten_minutes_or_twenty_percent() {
    assert_eq!(
        short_token_threshold(Duration::from_secs(H as u64)),
        Duration::from_secs(600)
    );
    assert_eq!(
        short_token_threshold(Duration::from_secs(1000)),
        Duration::from_secs(200)
    );
}

#[test]
fn partial_col_002_refresh_is_due_inside_the_threshold_or_after_expiry() {
    let skew = ClockSkew::default();
    // Jeton d'une heure : rafraîchi à 10 min de l'échéance.
    assert!(!short_token_refresh_due(at(0), at(H), at(H - 601), skew).unwrap());
    assert!(short_token_refresh_due(at(0), at(H), at(H - 600), skew).unwrap());
    assert!(short_token_refresh_due(at(0), at(H), at(H + 5), skew).unwrap());
    // Jeton de 1000 s : 20 % = 200 s.
    assert!(!short_token_refresh_due(at(0), at(1000), at(799), skew).unwrap());
    assert!(short_token_refresh_due(at(0), at(1000), at(800), skew).unwrap());
}

#[test]
fn partial_res_009_skew_shifts_the_refresh_decision_and_warns_past_two_minutes() {
    // L'horloge locale retarde de 5 min : Google est déjà à 10 min de l'échéance.
    let skew = ClockSkew::measure(at(300), at(0)).unwrap();
    assert!(skew.exceeds_threshold());
    assert!(short_token_refresh_due(at(0), at(H), at(H - 600 - 300), skew).unwrap());
    assert!(
        !short_token_refresh_due(at(0), at(H), at(H - 600 - 300), ClockSkew::default()).unwrap()
    );
    assert!(
        !ClockSkew::measure(at(120), at(0))
            .unwrap()
            .exceeds_threshold()
    );
    assert!(
        ClockSkew::measure(at(0), at(121))
            .unwrap()
            .exceeds_threshold()
    );
}

#[test]
fn partial_res_009_skew_beyond_24_hours_is_refused_and_server_now_never_panics() {
    assert!(ClockSkew::measure(at(24 * H), at(0)).is_ok());
    assert!(matches!(
        ClockSkew::measure(at(24 * H + 1), at(0)),
        Err(SkewError::OutOfBounds { seconds }) if seconds == 24 * H + 1
    ));
    assert!(ClockSkew::measure(at(0), at(24 * H + 1)).is_err());
    let max = UtcDateTime::from_unix_timestamp(253_402_300_799).unwrap();
    let min = UtcDateTime::from_unix_timestamp(-377_705_116_800).unwrap();
    assert_eq!(
        ClockSkew(time::Duration::hours(1)).server_now(max),
        Err(SkewError::Overflow)
    );
    assert_eq!(
        ClockSkew(time::Duration::hours(-1)).server_now(min),
        Err(SkewError::Overflow)
    );
    assert_eq!(
        ClockSkew(time::Duration::MIN).server_now(at(0)),
        Err(SkewError::Overflow)
    );
    assert_eq!(
        short_token_refresh_due(at(0), at(H), max, ClockSkew(time::Duration::hours(1))),
        Err(SkewError::Overflow)
    );
}
