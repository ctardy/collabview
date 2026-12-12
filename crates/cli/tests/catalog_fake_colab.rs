//! Catalogue en lecture seule (`collabview-engine::catalog`) avec le vrai
//! `ColabClient` contre le faux Colab. EXF-RTM-001 côté moteur seulement :
//! son critère complet est un test e2e de l'écran (lot 2b-2), d'où le
//! préfixe `partial_`.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// ENF-CNC-005 : les API bloquantes préparent et inspectent les fichiers du
// test (hors du code livré).
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::sync::Arc;

use collabview_colab::{ClientConfig, ColabClient, ColabEndpoint, HttpFactory};
use collabview_core::colab::{SubscriptionTier, Variant};
use collabview_core::cost::RateSource;
use collabview_core::ports::TokenProvider;
use collabview_engine::catalog::{fetch_catalog, list_runtime_views};
use collabview_engine::config::default_config;
use collabview_testkit::clock::SimClock;
use collabview_testkit::fake::{DEFAULT_ACCESS_TOKEN, FakeColab, Route, test_epoch};
use collabview_testkit::tokens::FakeTokens;
use serde_json::json;

/// (accélérateur, éligible, taux et provenance).
type Row = (String, bool, Option<(f64, RateSource)>);

async fn client(fake: &FakeColab, clock: &SimClock) -> ColabClient {
    let config = ClientConfig::default();
    let tokens: Arc<dyn TokenProvider> = Arc::new(FakeTokens::constant(DEFAULT_ACCESS_TOKEN));
    ColabClient::new(
        &HttpFactory::new(&config.timeouts).unwrap(),
        ColabEndpoint::loopback(&fake.base_url()).unwrap(),
        tokens,
        Arc::new(clock.clone()),
        config,
    )
    .unwrap()
}

#[tokio::test]
async fn partial_rtm_001_three_types_one_not_eligible_with_rate_and_its_source() {
    let clock = SimClock::new(test_epoch());
    let fake = FakeColab::start(clock.clone()).await;
    fake.set_tier("SUBSCRIPTION_TIER_PRO_PLUS");
    fake.set_specs(vec![
        json!({"key": {"variant": "VARIANT_GPU", "accelerator": "T4", "shape": "SHAPE_STANDARD"}, "eligible": true}),
        json!({"key": {"variant": "VARIANT_GPU", "accelerator": "A100", "shape": "SHAPE_HIGHMEM"}, "eligible": true}),
        // `eligible` absent : non éligible (CONNAISSANCES).
        json!({"key": {"variant": "VARIANT_QPU", "accelerator": "Q1", "shape": "SHAPE_STANDARD"}}),
    ]);
    let c = client(&fake, &clock).await;
    let defaults = default_config().unwrap().rates;
    let mut rates = defaults.clone();
    rates.insert("A100".to_owned(), 9.5);
    let cat = fetch_catalog(&c, &rates, &defaults, &clock).await.unwrap();
    assert_eq!(cat.tier, SubscriptionTier::ProPlus);
    assert_eq!(cat.fetched_at, test_epoch());
    let summary: Vec<Row> = cat
        .specs
        .iter()
        .map(|s| {
            (
                s.key.accelerator.clone(),
                s.eligible,
                s.rate.map(|(r, src)| (r.cu_per_hour(), src)),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "T4".to_owned(),
                true,
                Some((1.24, RateSource::UnverifiedDefault))
            ),
            (
                "A100".to_owned(),
                true,
                Some((9.5, RateSource::UserEntered))
            ),
            ("Q1".to_owned(), false, None),
        ]
    );
    assert_eq!(
        cat.specs[2].key.variant,
        Variant::Unknown("VARIANT_QPU".to_owned())
    );
    // Lecture seule : ni création ni suppression (jalon 2).
    assert!(fake.requests_for(Route::CreateRuntime).is_empty());
    assert!(fake.requests_for(Route::DeleteRuntime).is_empty());
}

#[tokio::test]
async fn partial_rtm_001_runtime_views_carry_no_connection_info() {
    let clock = SimClock::new(test_epoch());
    let fake = FakeColab::start(clock.clone()).await;
    fake.add_runtime("rt1");
    let c = client(&fake, &clock).await;
    let views = list_runtime_views(&c).await.unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, "rt1");
    assert!(!format!("{views:?}").contains("jeton-proxy-factice"));
}

#[test]
fn partial_cst_001_default_rates_are_the_documented_table() {
    let d = default_config().unwrap().rates;
    let expected: BTreeMap<String, f64> = [
        ("NONE", 0.08),
        ("T4", 1.24),
        ("L4", 2.33),
        ("A100", 8.16),
        ("G4", 10.05),
        ("H100", 18.05),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    assert_eq!(d, expected);
}
